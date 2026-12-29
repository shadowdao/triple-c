//! What the app of a move sends, and what it asks for. The app is somebody's program: how
//! much comes, and where it goes, is checked here, and the program in the system checks the
//! content.

use std::time::Duration;

use anyhow::Context;
use axum::http::StatusCode;
use bytes::Bytes;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::program::{self, Answer, By, Digest, Fault, Stage, Work};
use super::{Items, MoveId, Progress};
use crate::activity::{self, Entry, Outcome};
use crate::agent::{AgentClient, AgentError};
use crate::auth::move_pass::CurrentMove;
use crate::error::{ApiError, Refusal};
use crate::memory::{NoPlace, Taken, MOVE_PIECE};
use crate::routes::REQUESTS_OF_MOVE;
use crate::systems::SystemId;
use crate::AppState;

/// As the program has them.
const MOST_FILES: u64 = 200_000;
const MOST_BUNDLES: u32 = 4096;
/// The most bytes of one move, before they are packed.
const MOST_BYTES: u64 = 64 << 30;
/// How long something that is asked for waits until the one before is done. A piece does not
/// wait: it is in memory.
const WAITS: Duration = Duration::from_secs(10);
/// A disk with less than this has no room for a piece.
const LITTLE: u64 = 4 << 20;
/// So many milliseconds are to be between two requests of the app. One that does not know
/// this leaves 105 between them, for the limit that there was before.
const PACE: u32 = 26;
const _: () = assert!(60_000 / PACE < REQUESTS_OF_MOVE);

/// What the app is about to send, as it says before it does.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    format: u32,
    /// The name of the project, which is in no answer, no log and not in the database.
    project: String,
    files: u64,
    bytes: u64,
    memory: Choice,
}

/// What becomes of the project's memory if the system has one in the same place.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Choice {
    Beside,
    Leave,
}

impl Plan {
    fn check(&self) -> Result<(), ApiError> {
        let count = self.project.chars().count();
        let is_good = (1..=200).contains(&count)
            && !self.project.chars().any(char::is_control)
            && (1..=MOST_FILES).contains(&self.files)
            && self.bytes <= MOST_BYTES;
        if !is_good {
            let limits = json!({ "most_files": MOST_FILES, "most_bytes": MOST_BYTES });
            let message = "this is more than one copy can have, or it has no name";
            return Err(refusal(
                StatusCode::BAD_REQUEST,
                "wrong_plan",
                message,
                None,
                limits,
            ));
        }
        Ok(())
    }

    /// As the program takes it. Of the project's name it uses small letters and digits only.
    fn text(&self) -> String {
        let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
        let memory = match self.memory {
            Choice::Beside => "beside",
            Choice::Leave => "leave",
        };
        json!({
            "format": self.format,
            "from": "desktop",
            "project": self.project.chars().map(plain).collect::<String>(),
            "files": self.files,
            "bytes": self.bytes,
            "memory": memory,
        })
        .to_string()
    }
}

/// How large all bundles of such a plan can be, packed: for each file the head and the end in
/// the archive and its line in the list, what packing adds where nothing gets smaller, and
/// what is around it.
fn most_packed(files: i64, bytes: i64) -> i64 {
    bytes + bytes / 1000 + files * 6 * 1024 + (4 << 20)
}

/// How much room the system made for the files of such a plan: see `begin` in the program. No
/// bundle needs more, and a larger one would take what has to stay free.
fn room_for(files: i64, bytes: i64) -> i64 {
    bytes + bytes / 10 + files * 4096
}

fn refusal(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    wait: Option<u64>,
    more: Value,
) -> ApiError {
    let more = match more {
        Value::Object(more) => more,
        _ => Map::new(),
    };
    ApiError::Copy(Box::new(Refusal {
        status,
        code,
        message,
        wait: wait.map(Duration::from_secs),
        more,
    }))
}

fn conflict(code: &'static str, message: &'static str, more: Value) -> ApiError {
    refusal(StatusCode::CONFLICT, code, message, None, more)
}

pub(super) fn not_placed() -> ApiError {
    let message = "not everything of this copy is in its place";
    conflict("not_placed", message, json!({}))
}

pub(super) fn is_placing(is_placed: bool) -> ApiError {
    let (code, message) = match is_placed {
        true => ("placed", "everything of this copy is in its place already; it can be taken back on the page"),
        false => ("placing", "this copy is being put into its place, which has to come to its end; it can be taken back on the page after that, also if it fails"),
    };
    conflict(code, message, json!({}))
}

fn begin_again() -> ApiError {
    let message = "the system knows nothing of this copy, or no longer; announce it again";
    conflict("begin_again", message, json!({}))
}

fn at_work(work: Work) -> ApiError {
    let message = "the system is at work on this copy; ask how far it is";
    refusal(
        StatusCode::CONFLICT,
        "at_work",
        message,
        Some(2),
        json!({ "work": work }),
    )
}

/// Why the system cannot be asked. Nothing is lost by that: whatever has come stays there.
fn out_of_reach(error: AgentError) -> ApiError {
    use StatusCode as Is;
    let (status, code, wait) = match error {
        AgentError::NotConnected => (Is::SERVICE_UNAVAILABLE, "not_connected", 10),
        AgentError::Starting => (Is::SERVICE_UNAVAILABLE, "starting", 5),
        AgentError::Absent => (Is::SERVICE_UNAVAILABLE, "absent", 30),
        AgentError::Shut(_) => (Is::SERVICE_UNAVAILABLE, "shut", 15),
        AgentError::Busy => (Is::SERVICE_UNAVAILABLE, "busy", 5),
        AgentError::Full => (Is::SERVICE_UNAVAILABLE, "full", 10),
        AgentError::TimedOut => (Is::GATEWAY_TIMEOUT, "no_answer", 10),
        _ => (Is::BAD_GATEWAY, "unexpected", 10),
    };
    refusal(status, code, error.message(), Some(wait), json!({}))
}

/// The way to a system for what the app or its owner asks: not while nobody gets in.
fn reach(state: &AppState, system: SystemId) -> Result<AgentClient, ApiError> {
    state.hub.agent(system).map_err(|_| {
        let shut = state.hub.shut(system);
        out_of_reach(shut.map_or(AgentError::NotConnected, AgentError::Shut))
    })
}

/// Why nothing can be done in the system now, if so.
pub fn trouble(state: &AppState, system: SystemId) -> Option<Value> {
    match reach(state, system) {
        Err(ApiError::Copy(refusal)) => {
            Some(json!({ "code": refusal.code, "error": refusal.message }))
        }
        _ => None,
    }
}

fn no_place(why: NoPlace) -> ApiError {
    let (code, message, wait) = match why {
        NoPlace::OfUser => (
            "one_at_a_time",
            "another request of a copy is not answered yet",
            1,
        ),
        NoPlace::AtAll => (
            "full",
            "too many copies are going on; try again in a moment",
            5,
        ),
    };
    refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        code,
        message,
        Some(wait),
        json!({}),
    )
}

/// Room to ask a system, and the way to it.
struct Talk {
    client: AgentClient,
    _room: Taken,
}

impl Talk {
    async fn soon(state: &AppState, owner: Uuid, system: SystemId) -> Result<Talk, ApiError> {
        // First, since whoever waits in vain would keep others waiting.
        reach(state, system)?;
        let room = state.move_room.of(owner).wait_for(WAITS).await;
        Ok(Talk {
            _room: room.map_err(no_place)?,
            client: reach(state, system)?,
        })
    }

    fn now(state: &AppState, owner: Uuid, system: SystemId) -> Result<Talk, ApiError> {
        Ok(Talk {
            _room: state.move_room.of(owner).take(1).map_err(no_place)?,
            client: reach(state, system)?,
        })
    }

    /// What the program says, if it does what it was asked for.
    async fn ask(&self, arguments: &[&str]) -> Result<Answer, ApiError> {
        let answer = program::ask(&self.client, By::People, arguments).await;
        let answer = answer.map_err(out_of_reach)?;
        match answer.error {
            Some(fault) => Err(not_done(fault, &answer)),
            None => Ok(answer),
        }
    }
}

/// Why the program did not do it.
fn not_done(fault: Fault, answer: &Answer) -> ApiError {
    match fault {
        Fault::NoMove => begin_again(),
        Fault::NoRoom => no_room(answer.needed, answer.free),
        Fault::Busy => {
            let message = "the system is at work on another copy; try again in a moment";
            refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "busy",
                message,
                Some(5),
                json!({}),
            )
        }
        Fault::OtherFormat => {
            let formats = answer.formats.iter().flatten().take(8);
            let formats: Vec<_> = formats.collect();
            let message =
                "the service does not know this form of a copy; use a newer Triple-C, or \
                           ask an administrator for a newer service";
            conflict("other_format", message, json!({ "formats": formats }))
        }
        Fault::WrongState | Fault::Cancelled => {
            let message = "the system has this copy in another state, or with another plan";
            conflict("other_plan", message, json!({}))
        }
        _ => {
            let message = "the system could not do this";
            let more = json!({ "reason": fault, "why": answer.why });
            refusal(StatusCode::BAD_GATEWAY, "failed", message, Some(10), more)
        }
    }
}

fn no_room(needed: Option<u64>, free: Option<u64>) -> ApiError {
    let message = "the disk of the system has no room for this; make some, and try again";
    let more = json!({ "needed": needed, "free": free });
    refusal(
        StatusCode::INSUFFICIENT_STORAGE,
        "no_room",
        message,
        None,
        more,
    )
}

/// A move as it is in the database, for what the app does with it.
#[derive(Debug, sqlx::FromRow)]
struct Row {
    plan_files: Option<i64>,
    plan_bytes: Option<i64>,
    unpacked: i32,
    sent: i64,
    bundle_sha256: Option<String>,
    bundle_size: Option<i64>,
    received: i64,
    work: Option<Work>,
    is_placing: bool,
    placed: bool,
}

impl Row {
    /// Of a move whose pass still counts. It is not locked, since a system is asked next: what
    /// is saved after that has to look again.
    async fn read(pool: &PgPool, current: &CurrentMove) -> Result<Row, ApiError> {
        let context = "cannot look how far a move is";
        let mut tx = pool.begin().await.context(context)?;
        if !current.is_good(&mut tx, Utc::now()).await? {
            return Err(ApiError::CopyPassEnded);
        }
        let row = Row::of(&mut tx, current.id).await?;
        tx.commit().await.context(context)?;
        Ok(row)
    }

    async fn of(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        id: MoveId,
    ) -> Result<Row, ApiError> {
        let row = sqlx::query_as(
            "SELECT plan_files, plan_bytes, unpacked, sent, bundle_sha256, bundle_size, received,
                 work, is_placing, placed IS NOT NULL AS placed
             FROM moves WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .context("cannot look how far a move is")?;
        Ok(row)
    }

    /// Whether more can come.
    fn still_sends(&self) -> Result<(), ApiError> {
        match self.work {
            _ if self.is_placing => Err(is_placing(self.placed)),
            Some(work) => Err(at_work(work)),
            None => Ok(()),
        }
    }

    fn plan(&self) -> Result<(i64, i64), ApiError> {
        self.plan_files.zip(self.plan_bytes).ok_or_else(begin_again)
    }

    fn next_bundle(&self) -> i32 {
        self.unpacked + 1
    }

    fn wrong_bundle(&self) -> ApiError {
        let message = "another bundle comes next, or this one was not announced";
        let more = json!({
            "unpacked": self.unpacked,
            "bundle": self.bundle_sha256.as_ref().map(|_| self.next_bundle()),
        });
        conflict("wrong_bundle", message, more)
    }
}

/// Of a change that found the move not as it was before the system was asked.
async fn was_changed(pool: &PgPool, current: &CurrentMove) -> ApiError {
    match Row::read(pool, current).await {
        Ok(_) => ApiError::changed(),
        Err(error) => error,
    }
}

/// What the system has already, and how much room.
pub async fn system(state: &AppState, current: &CurrentMove) -> Result<Value, ApiError> {
    let talk = Talk::soon(state, current.system.owner_id, current.system.id).await?;
    // It may have ended while others had their turn.
    Row::read(&state.pool, current).await?;
    let answer = talk.ask(&["state"]).await?;
    let has_memory = matches!(answer.memory, Some(program::Memory::IsThere(true)));
    let formats: Vec<u32> = answer.formats.into_iter().flatten().take(8).collect();
    Ok(json!({
        "free": answer.free,
        "conversations": answer.conversations,
        "memory": has_memory,
        "formats": formats,
    }))
}

/// Opens the move in the system. The same plan can come again and again.
pub async fn begin(state: &AppState, current: &CurrentMove, plan: Plan) -> Result<(), ApiError> {
    plan.check()?;
    Row::read(&state.pool, current).await?.still_sends()?;
    let talk = Talk::soon(state, current.system.owner_id, current.system.id).await?;
    // Before anything is there: it has to go again, also if the service ends now.
    note_left_over(&state.pool, current.id, true).await?;
    let id = current.id.0.to_string();
    let begin = ["begin", &id, &plan.text()];
    let first = program::ask(&talk.client, By::People, &begin).await;
    let first = first.map_err(out_of_reach)?;
    let answer = match (first.error, first.of) {
        (None, _) => first,
        (Some(Fault::OtherMove), Some(other)) => {
            clear_away(state, current, &talk, other).await?;
            talk.ask(&begin).await?
        }
        (Some(fault), _) => return Err(not_done(fault, &first)),
    };
    if answer.state != Some(Stage::Sending) {
        return Err(not_done(Fault::WrongState, &answer));
    }
    let unpacked = bundles_in(&answer)?;
    let done = sqlx::query(
        "UPDATE moves SET plan_files = $2, plan_bytes = $3, failure = NULL,
             sent = CASE WHEN $4 < unpacked THEN 0 ELSE sent END,
             received = CASE WHEN unpacked = $4 THEN received ELSE 0 END,
             bundle_sha256 = CASE WHEN unpacked = $4 THEN bundle_sha256 END,
             bundle_size = CASE WHEN unpacked = $4 THEN bundle_size END,
             unpacked = $4
         WHERE id = $1 AND state = 'open' AND work IS NULL AND NOT is_placing",
    )
    .bind(current.id)
    .bind(plan.files as i64)
    .bind(plan.bytes as i64)
    .bind(unpacked)
    .execute(&state.pool)
    .await
    .context("cannot save the plan of a move")?;
    if done.rows_affected() == 0 {
        // It ended meanwhile, and may have been cleaned up before this was there.
        note_left_over(&state.pool, current.id, false).await?;
        state.wake_moves.notify_one();
        return Err(was_changed(&state.pool, current).await);
    }
    Ok(())
}

async fn note_left_over(pool: &PgPool, id: MoveId, is_open: bool) -> Result<(), ApiError> {
    let done = sqlx::query(
        "UPDATE moves SET left_over = true, look_at = NULL, tries = tries + 1
         WHERE id = $1 AND $2 = (state = 'open')",
    )
    .bind(id)
    .bind(is_open)
    .execute(pool)
    .await
    .context("cannot note that a move is in a system")?;
    if is_open && done.rows_affected() == 0 {
        return Err(ApiError::CopyPassEnded);
    }
    Ok(())
}

/// How many bundles the system says that it has unpacked.
fn bundles_in(answer: &Answer) -> Result<i32, ApiError> {
    let bundles = answer.unpacked.map(|unpacked| unpacked.bundles);
    let bundles = bundles.filter(|bundles| *bundles <= MOST_BUNDLES);
    let bundles = bundles.ok_or_else(|| out_of_reach(AgentError::Broken))?;
    Ok(bundles as i32)
}

/// Brings to its end what an earlier move left in the system, which nobody goes on with: only
/// one can be open here, and that is another.
async fn clear_away(
    state: &AppState,
    current: &CurrentMove,
    talk: &Talk,
    other: Uuid,
) -> Result<(), ApiError> {
    let is_known: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM moves WHERE id = $1 AND system_id = $2 AND owner_id = $3
                            AND (work IS NOT NULL OR is_placing))",
    )
    .bind(other)
    .bind(current.system.id)
    .bind(current.system.owner_id)
    .fetch_one(&state.pool)
    .await
    .context("cannot look up an earlier move")?;
    let id = other;
    let other = other.to_string();
    let cancelled = program::ask(&talk.client, By::People, &["cancel", &other]).await;
    let cancelled = cancelled.map_err(out_of_reach)?;
    match cancelled.error {
        None | Some(Fault::NoMove) => return Ok(()),
        Some(Fault::WrongState) => {}
        Some(fault) => return Err(not_done(fault, &cancelled)),
    }
    let found = talk.ask(&["state", &other]).await?;
    let bundles = bundles_in(&found)?.to_string();
    let goes_on = match (found.state, found.failed) {
        _ if found.working => Ok(()),
        (Some(Stage::Placing | Stage::TakingBack), Some(failed)) if is_known => {
            let message = "an earlier copy into this system could not be brought to its end; its \
                           owner can try that again on the page, or take it back";
            return Err(other_failed(id, failed.error, failed.why, message));
        }
        (Some(Stage::Placing), None) => {
            program::begin(&talk.client, &["place", &other, &bundles]).await
        }
        (Some(Stage::TakingBack), _) if is_known => {
            program::begin(&talk.client, &["take-back", &other]).await
        }
        // Nobody here knows it to be under way, so nobody could ever ask for that. What nobody
        // has changed of it goes.
        (Some(Stage::Placing | Stage::TakingBack), failed) => {
            match give_to_owner(state, current, id).await? {
                Given::ToOwner => Ok(()),
                Given::ToNobody(since) => {
                    // What was in the way may be gone by now, and only this would find out.
                    let begun = program::begin(&talk.client, &["take-back", &other]).await;
                    begun.map_err(out_of_reach)?;
                    let has_failed =
                        matches!(&failed, Some(failed) if failed.verb == Work::TakeBack);
                    // If it cannot even begin, it cannot say so either.
                    if has_failed || since > state.move_timing.grace {
                        let (reason, why) = match failed {
                            Some(failed) => (failed.error, failed.why),
                            None => (Fault::CutOff, None),
                        };
                        let message = "an earlier copy into this system, which this service does \
                                       not know, could not be taken back; that is tried again \
                                       each time that a copy begins";
                        return Err(other_failed(id, reason, why, message));
                    }
                    Ok(())
                }
            }
        }
        _ => return Ok(()),
    };
    goes_on.map_err(out_of_reach)?;
    let message = "an earlier copy into this system is brought to its end first; try again in a \
                   moment";
    Err(refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "other_copy",
        message,
        Some(5),
        json!({}),
    ))
}

fn other_failed(
    other: Uuid,
    reason: Fault,
    why: Option<String>,
    message: &'static str,
) -> ApiError {
    let more = json!({ "move": other, "reason": reason, "why": why });
    conflict("other_copy_failed", message, more)
}

enum Given {
    /// Its owner sees on the page what becomes of it.
    ToOwner,
    /// It is not in the database. How long ago it was taken back by itself for the first time.
    ToNobody(Duration),
}

/// Has a copy taken back that is in the database, but not as one under way, as the database is
/// older than the system. That it is taken back by itself is written down once for each copy.
async fn give_to_owner(
    state: &AppState,
    current: &CurrentMove,
    other: Uuid,
) -> Result<Given, ApiError> {
    let context = "cannot save that an earlier move is taken back";
    let mut tx = state.pool.begin().await.context(context)?;
    let current = current.again(&mut tx, Utc::now()).await?;
    let done = sqlx::query(
        "UPDATE moves SET work = 'take-back', is_placing = true, tries = 0, begun_at = NULL,
             look_at = NULL, failure = NULL, failure_noted = false
         WHERE id = $1 AND system_id = $2 AND owner_id = $3 AND state NOT IN ('waiting', 'open')
             AND work IS NULL AND NOT is_placing",
    )
    .bind(other)
    .bind(current.system.id)
    .bind(current.system.owner_id)
    .execute(&mut *tx)
    .await
    .context(context)?;
    let detail = json!({ "by": "service", "move": other });
    let since: Option<f64> = sqlx::query_scalar(
        "SELECT extract(epoch FROM now() - min(at))::float8 FROM activity
         WHERE action = 'take_back_move' AND target_id = $1 AND detail = $2",
    )
    .bind(current.system.id)
    .bind(&detail)
    .fetch_one(&mut *tx)
    .await
    .context(context)?;
    if since.is_none() {
        let entry = Entry {
            actor: current.actor(),
            action: "take_back_move",
            target: Some(current.system.target()),
            result: Outcome::Ok,
            detail,
        };
        activity::record(&mut tx, entry).await?;
    }
    tx.commit().await.context(context)?;
    if done.rows_affected() == 1 {
        state.wake_moves.notify_one();
        return Ok(Given::ToOwner);
    }
    let since = Duration::try_from_secs_f64(since.unwrap_or_default());
    Ok(Given::ToNobody(since.unwrap_or_default()))
}

/// A bundle that comes next, and how much of it is there: the app goes on from there. It
/// asks this after each break, since only the system knows.
pub async fn announce(
    state: &AppState,
    current: &CurrentMove,
    number: u32,
    size: u64,
    sha256: &Digest,
) -> Result<Value, ApiError> {
    let row = Row::read(&state.pool, current).await?;
    row.still_sends()?;
    let (files, bytes) = row.plan()?;
    let is_next = i32::try_from(number).is_ok_and(|number| number == row.next_bundle());
    if !is_next || number > MOST_BUNDLES {
        return Err(row.wrong_bundle());
    }
    let most = (most_packed(files, bytes) - row.sent).min(room_for(files, bytes));
    let size = i64::try_from(size).unwrap_or(i64::MAX);
    if !(1..=most).contains(&size) {
        let message = "this is larger than all that was announced can be";
        let status = StatusCode::PAYLOAD_TOO_LARGE;
        let more = json!({ "most": most.max(0) });
        return Err(refusal(status, "too_much", message, None, more));
    }
    let talk = Talk::soon(state, current.system.owner_id, current.system.id).await?;
    let (id, bundle) = (current.id.0.to_string(), number.to_string());
    let look = ["state", &id, &bundle, sha256.as_str()];
    let answer = match talk.ask(&look).await {
        Err(error) if is_begin_again(&error) => {
            forget(&state.pool, current.id).await?;
            return Err(error);
        }
        answer => answer?,
    };
    if answer.state != Some(Stage::Sending) {
        return Err(not_done(Fault::WrongState, &answer));
    }
    let unpacked = bundles_in(&answer)?;
    if unpacked != row.unpacked {
        // Such as after going back to a snapshot. The system is right.
        let done = sqlx::query(
            "UPDATE moves SET sent = CASE WHEN $2 < unpacked THEN 0 ELSE sent END, unpacked = $2,
                 bundle_sha256 = NULL, bundle_size = NULL, received = 0
             WHERE id = $1 AND state = 'open' AND work IS NULL AND NOT is_placing",
        )
        .bind(current.id)
        .bind(unpacked)
        .execute(&state.pool)
        .await
        .context("cannot save how much of a move is unpacked")?;
        if done.rows_affected() == 0 {
            return Err(was_changed(&state.pool, current).await);
        }
        let row = Row::read(&state.pool, current).await?;
        return Err(row.wrong_bundle());
    }
    let received = answer.received.and_then(|there| i64::try_from(there).ok());
    let received = received.filter(|there| *there <= size);
    let received = received.ok_or_else(|| out_of_reach(AgentError::Broken))?;
    let done = sqlx::query(
        "UPDATE moves SET bundle_sha256 = $2, bundle_size = $3, received = $4, failure = NULL
         WHERE id = $1 AND state = 'open' AND work IS NULL AND NOT is_placing AND unpacked = $5",
    )
    .bind(current.id)
    .bind(sha256.as_str())
    .bind(size)
    .bind(received)
    .bind(unpacked)
    .execute(&state.pool)
    .await
    .context("cannot save the bundle of a move")?;
    if done.rows_affected() == 0 {
        return Err(was_changed(&state.pool, current).await);
    }
    Ok(there_is(received, &talk.client))
}

/// How much of a bundle is there, and how the app is to go on.
fn there_is(received: i64, client: &AgentClient) -> Value {
    json!({ "received": received, "pace": PACE, "typing": client.is_typed_in() })
}

fn is_begin_again(error: &ApiError) -> bool {
    error.code() == Some("begin_again")
}

/// The system has nothing of it any more, so the app has to begin from the start.
async fn forget(pool: &PgPool, id: MoveId) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE moves SET plan_files = NULL, plan_bytes = NULL, unpacked = 0, sent = 0,
             bundle_sha256 = NULL, bundle_size = NULL, received = 0
         WHERE id = $1 AND state = 'open' AND work IS NULL AND NOT is_placing",
    )
    .bind(id)
    .execute(pool)
    .await
    .context("cannot forget what a system had of a move")?;
    Ok(())
}

/// Where a piece belongs, as the app says.
pub struct Piece {
    pub number: u32,
    pub bundle: Digest,
    pub offset: u64,
    pub sha256: Digest,
}

/// Passes on a piece, and says how much of the bundle is there then. One that has come
/// before changes nothing.
pub async fn piece(
    state: &AppState,
    current: &CurrentMove,
    piece: Piece,
    bytes: Bytes,
) -> Result<Value, ApiError> {
    if bytes.is_empty() || bytes.len() > MOVE_PIECE {
        return Err(ApiError::Invalid("a piece has 1 to 524288 bytes".into()));
    }
    if Digest::of(&bytes) != piece.sha256 {
        let message = "the piece did not arrive as it was sent; send it again";
        return Err(refusal(
            StatusCode::BAD_REQUEST,
            "wrong_checksum",
            message,
            Some(1),
            json!({}),
        ));
    }
    let talk = Talk::now(state, current.system.owner_id, current.system.id)?;
    // After the room was taken: whoever had it before has saved what came of it.
    let row = Row::read(&state.pool, current).await?;
    row.still_sends()?;
    row.plan()?;
    let is_this = i32::try_from(piece.number).is_ok_and(|number| number == row.next_bundle())
        && row.bundle_sha256.as_deref() == Some(piece.bundle.as_str());
    let Some(size) = row.bundle_size.filter(|_| is_this) else {
        return Err(row.wrong_bundle());
    };
    let there = json!({ "received": row.received });
    let start = i64::try_from(piece.offset).unwrap_or(i64::MAX);
    let end = start.saturating_add(bytes.len() as i64);
    if end > size {
        let message = "the bundle is not so large";
        let status = StatusCode::PAYLOAD_TOO_LARGE;
        return Err(refusal(status, "too_much", message, None, there));
    }
    if end <= row.received {
        return Ok(there_is(row.received, &talk.client));
    }
    if start != row.received {
        let message = "the pieces of a bundle come one after another; go on where it ends";
        return Err(conflict("wrong_offset", message, there));
    }
    let [folder, name] = program::place_of(
        current.id,
        piece.number,
        &piece.bundle,
        piece.offset,
        bytes.len(),
    );
    let put = talk
        .client
        .put_file(&folder, &name, 0o600, program::OWNER, bytes);
    match put.await {
        Ok(()) => {}
        // The folder is gone.
        Err(AgentError::Refused(404)) => {
            forget(&state.pool, current.id).await?;
            return Err(begin_again());
        }
        // It does not say why, but the usual reason can be asked for.
        Err(AgentError::Refused(500)) => {
            let free = talk.ask(&["state"]).await?.free;
            return Err(match free.is_some_and(|free| free < LITTLE) {
                true => no_room(Some(end as u64 - piece.offset), free),
                false => out_of_reach(AgentError::Refused(500)),
            });
        }
        Err(error) => return Err(out_of_reach(error)),
    }
    let done = sqlx::query(
        "UPDATE moves SET received = $4
         WHERE id = $1 AND state = 'open' AND work IS NULL AND NOT is_placing AND received = $3
             AND bundle_sha256 = $2 AND unpacked = $5",
    )
    .bind(current.id)
    .bind(piece.bundle.as_str())
    .bind(start)
    .bind(end)
    .bind(row.unpacked)
    .execute(&state.pool)
    .await
    .context("cannot save how much of a bundle has come")?;
    if done.rows_affected() == 0 {
        return Err(was_changed(&state.pool, current).await);
    }
    Ok(there_is(end, &talk.client))
}

/// Has the bundle unpacked that has come whole. Asked for again, it is the same.
pub async fn unpack(state: &AppState, current: &CurrentMove, number: u32) -> Result<(), ApiError> {
    let has_come = |row: &Row| {
        let number = i32::try_from(number).unwrap_or(i32::MAX);
        let is_done = number >= 1 && number <= row.unpacked;
        if is_done || row.work == Some(Work::Unpack) && number == row.next_bundle() {
            return Ok(false);
        }
        row.still_sends()?;
        row.plan()?;
        let Some(size) = row.bundle_size.filter(|_| number == row.next_bundle()) else {
            return Err(row.wrong_bundle());
        };
        if row.received < size {
            let message = "not all of this bundle has come; announce it again and send the rest";
            let there = json!({ "received": row.received });
            return Err(conflict("incomplete", message, there));
        }
        Ok(true)
    };
    want(state, current, Work::Unpack, has_come).await
}

/// Has everything put into its place, if so many bundles are unpacked.
pub async fn place(state: &AppState, current: &CurrentMove, bundles: u32) -> Result<(), ApiError> {
    let is_all = |row: &Row| {
        if row.placed || row.work == Some(Work::Place) {
            return Ok(false);
        }
        // It may have begun, and then failed.
        if !row.is_placing {
            row.still_sends()?;
            row.plan()?;
        }
        if bundles == 0 || i32::try_from(bundles) != Ok(row.unpacked) {
            let message = "another number of bundles is unpacked";
            let more = json!({ "unpacked": row.unpacked });
            return Err(conflict("wrong_bundle", message, more));
        }
        Ok(true)
    };
    want(state, current, Work::Place, is_all).await
}

/// Writes down what the system is to do, if `is_new` says that it was not asked for yet.
async fn want(
    state: &AppState,
    current: &CurrentMove,
    work: Work,
    is_new: impl FnOnce(&Row) -> Result<bool, ApiError>,
) -> Result<(), ApiError> {
    let context = "cannot save what a system is to do for a move";
    let mut tx = state.pool.begin().await.context(context)?;
    let current = current.again(&mut tx, Utc::now()).await?;
    let row = Row::of(&mut tx, current.id).await?;
    if !is_new(&row)? {
        return Ok(());
    }
    sqlx::query(
        "UPDATE moves SET work = $2, tries = 0, begun_at = NULL, look_at = NULL, failure = NULL
         WHERE id = $1",
    )
    .bind(current.id)
    .bind(work)
    .execute(&mut *tx)
    .await
    .context(context)?;
    tx.commit().await.context(context)?;
    state.wake_moves.notify_one();
    Ok(())
}

/// How far the move is, without asking the system.
pub async fn shown(state: &AppState, current: &CurrentMove) -> Result<Value, ApiError> {
    #[derive(sqlx::FromRow)]
    struct Shown {
        #[sqlx(flatten)]
        progress: Progress,
        bundle_sha256: Option<String>,
        bundle_size: Option<i64>,
        received: i64,
    }
    let shown: Shown = sqlx::query_as(
        "SELECT plan_files, plan_bytes, unpacked, work, failure, is_placing, placed, back,
             bundle_sha256, bundle_size, received
         FROM moves WHERE id = $1",
    )
    .bind(current.id)
    .fetch_optional(&state.pool)
    .await
    .context("cannot look how far a move is")?
    .ok_or(ApiError::CopyPassEnded)?;
    let bundle = shown.bundle_sha256.map(|sha256| {
        json!({
            "number": shown.progress.unpacked + 1,
            "size": shown.bundle_size,
            "sha256": sha256,
            "received": shown.received,
        })
    });
    let mut all = serde_json::to_value(&shown.progress).context("cannot show a move")?;
    all["bundle"] = json!(bundle);
    all["trouble"] = json!(trouble(state, current.system.id));
    Ok(all)
}

/// The same as [`items`] for the app, whose pass still counts once it has its turn.
pub async fn own_items(
    state: &AppState,
    current: &CurrentMove,
    from: u32,
) -> Result<Items, ApiError> {
    let talk = Talk::soon(state, current.system.owner_id, current.system.id).await?;
    Row::read(&state.pool, current).await?;
    items_of(&talk, current.id, from).await
}

/// What became of the things of a move in a system of `owner`, who may see it.
pub async fn items(
    state: &AppState,
    owner: Uuid,
    system: SystemId,
    id: MoveId,
    from: u32,
) -> Result<Items, ApiError> {
    let talk = Talk::soon(state, owner, system).await?;
    items_of(&talk, id, from).await
}

async fn items_of(talk: &Talk, id: MoveId, from: u32) -> Result<Items, ApiError> {
    let items = program::items(&talk.client, id, from).await;
    items.map_err(out_of_reach)?.ok_or_else(begin_again)
}
