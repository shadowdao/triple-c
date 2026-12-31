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

use super::program::{self, Answer, By, Digest, Fault, Program, Stage, Work};
use super::program::{Disk, WITHOUT_FILES, WITH_FILES};
use super::{sql, Items, MoveId, Progress, STEPS};
use crate::activity::{self, Entry, Outcome};
use crate::agent::{AgentClient, AgentError};
use crate::auth::move_pass::CurrentMove;
use crate::error::{ApiError, Refusal};
use crate::memory::{NoPlace, Taken, MOVE_PIECE, PIECES_AT_ONCE};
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

/// How many names can be asked for at once, and how long they are together: as the program
/// has it.
const MOST_NAMES: usize = 200;
const MOST_OF_NAMES: usize = 4096;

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
    // Only with the files of the project: how much of it all they are, and the most that one
    // bundle has, packed.
    workspace_files: Option<u64>,
    workspace_bytes: Option<u64>,
    largest: Option<u64>,
}

/// What becomes of the project's memory if the system has one in the same place.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Choice {
    Beside,
    Leave,
}

impl Plan {
    /// Whether what it says of the files of the project fits to its format, and to the rest.
    fn has_what_it_needs(&self) -> bool {
        let of_files = (self.workspace_files, self.workspace_bytes, self.largest);
        match (self.format, of_files) {
            (2, (Some(files), Some(bytes), Some(largest))) => {
                files <= self.files && bytes <= self.bytes && (1..=MOST_BYTES).contains(&largest)
            }
            (2, _) => false,
            (_, of_files) => of_files == (None, None, None),
        }
    }

    fn check(&self) -> Result<(), ApiError> {
        if !self.has_what_it_needs() {
            let message = "the plan does not say what belongs to its format";
            return Err(ApiError::Invalid(message.into()));
        }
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
        let mut plan = json!({
            "format": self.format,
            "from": "desktop",
            "project": self.project.chars().map(plain).collect::<String>(),
            "files": self.files,
            "bytes": self.bytes,
            "memory": memory,
        });
        for (key, value) in [
            ("workspace_files", self.workspace_files),
            ("workspace_bytes", self.workspace_bytes),
            ("largest", self.largest),
        ] {
            if let Some(value) = value {
                plan[key] = value.into();
            }
        }
        plan.to_string()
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
    program: Program,
    _room: Taken,
}

/// The way to the program for a move of this format. Whether the service offers files or not,
/// one that brings some is always brought to its end.
fn program(state: &AppState, client: AgentClient, format: i32) -> Program {
    Program {
        client,
        has_files: state.copies_files || format == WITH_FILES,
    }
}

impl Talk {
    /// For a question. No piece of the same user is on its way meanwhile.
    async fn soon(
        state: &AppState,
        owner: Uuid,
        system: SystemId,
        format: i32,
    ) -> Result<Talk, ApiError> {
        // First, since whoever waits in vain would keep others waiting.
        reach(state, system)?;
        let room = state.move_room.alone(owner, WAITS).await;
        Ok(Talk {
            _room: room.map_err(no_place)?,
            program: program(state, reach(state, system)?, format),
        })
    }

    /// For a piece. Where only one is taken at a time, it is alone too.
    fn now(state: &AppState, owner: Uuid, system: SystemId) -> Result<Talk, ApiError> {
        let room = state.move_room.for_piece(owner, !state.copies_files);
        Ok(Talk {
            _room: room.map_err(no_place)?,
            program: program(state, reach(state, system)?, WITHOUT_FILES),
        })
    }

    /// What the program says, if it does what it was asked for.
    async fn ask(&self, arguments: &[&str]) -> Result<Answer, ApiError> {
        let answer = self.program.ask(By::People, arguments).await;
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
        Fault::NoRoom => no_room(answer.needed, answer.free, answer.disk),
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
            other_format(formats.copied().collect())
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

fn other_format(formats: Vec<u32>) -> ApiError {
    let message = "the service does not know this form of a copy; use a newer Triple-C, or \
                   ask an administrator for a newer service";
    conflict("other_format", message, json!({ "formats": formats }))
}

/// `disk` is only said where there can be two.
fn no_room(needed: Option<u64>, free: Option<u64>, disk: Option<Disk>) -> ApiError {
    let message = "the disk of the system has no room for this; make some, and try again";
    let mut more = json!({ "needed": needed, "free": free });
    if let Some(disk) = disk {
        more["disk"] = json!(disk);
    }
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
    format: i32,
    plan_files: Option<i64>,
    plan_bytes: Option<i64>,
    plan_largest: Option<i64>,
    unpacked: i32,
    sent: i64,
    bundle_sha256: Option<String>,
    bundle_size: Option<i64>,
    #[sqlx(flatten)]
    come: Come,
    work: Option<Work>,
    is_placing: bool,
    placed: bool,
}

/// How much of a bundle has come: from its beginning on, and one piece that is ahead of what is
/// missing. More than one is never there, so that nobody has to look for gaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
struct Come {
    received: i64,
    ahead_from: Option<i64>,
    ahead_to: Option<i64>,
}

impl Come {
    fn ahead(&self) -> Option<(i64, i64)> {
        self.ahead_from.zip(self.ahead_to)
    }

    fn has(&self, from: i64, to: i64) -> bool {
        let is_ahead = |(start, end)| start <= from && to <= end;
        to <= self.received || self.ahead().is_some_and(is_ahead)
    }

    /// Whether this can be kept in mind until what is missing before it has come. It is no
    /// further away than one piece can fill.
    fn can_be_ahead(&self, from: i64) -> bool {
        let gap = from - self.received;
        self.ahead().is_none() && (1..=MOVE_PIECE as i64).contains(&gap)
    }

    /// What there is once this has come too.
    fn with(self, from: i64, to: i64) -> Come {
        let ahead = self.ahead();
        if from > self.received {
            // Two of them can come at the same moment. The shorter one is in vain then, so that
            // no more than twice the bundle can ever lie there.
            let (from, to) = match ahead {
                Some((start, end)) if end - start >= to - from => (start, end),
                _ => (from, to),
            };
            return Come {
                ahead_from: Some(from),
                ahead_to: Some(to),
                ..self
            };
        }
        let received = self.received.max(to);
        match ahead {
            Some((from, to)) if from <= received => Come::until(received.max(to)),
            _ => Come { received, ..self },
        }
    }

    fn until(received: i64) -> Come {
        Come {
            received,
            ahead_from: None,
            ahead_to: None,
        }
    }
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
            "SELECT format, plan_files, plan_bytes, plan_largest, unpacked, sent, bundle_sha256,
                 bundle_size, received, ahead_from, ahead_to, work, is_placing,
                 placed IS NOT NULL AS placed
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

    /// The most bytes that the next bundle can have.
    fn most(&self) -> Result<i64, ApiError> {
        let (files, bytes) = self.plan()?;
        let most = (most_packed(files, bytes) - self.sent).min(room_for(files, bytes));
        Ok(self.plan_largest.map_or(most, |largest| most.min(largest)))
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
    let (owner, system) = (current.system.owner_id, current.system.id);
    let format = Row::read(&state.pool, current).await?.format;
    let talk = Talk::soon(state, owner, system, format).await?;
    // It may have ended while others had their turn.
    Row::read(&state.pool, current).await?;
    let answer = talk.ask(&["state"]).await?;
    let has_memory = matches!(answer.memory, Some(program::Memory::IsThere(true)));
    let formats: Vec<u32> = answer.formats.into_iter().flatten().take(8).collect();
    let mut said = json!({
        "free": answer.free,
        "conversations": answer.conversations,
        "memory": has_memory,
        "formats": formats,
    });
    if let Some(free) = answer.workspace_free {
        said["workspace_free"] = free.into();
    }
    Ok(said)
}

/// Names that folders and files of the project are to get in `/workspace`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Names {
    names: Vec<String>,
}

/// Which of these are taken there: for each name how many are in the way before one is free, or
/// null if none is. The app asks it before it sends anything, and again as often as it likes.
pub async fn look(
    state: &AppState,
    current: &CurrentMove,
    names: Names,
) -> Result<Value, ApiError> {
    offers_files(state, current).await?;
    let text = json!(names.names).to_string();
    let count = names.names.len();
    if !(1..=MOST_NAMES).contains(&count) || text.chars().count() > MOST_OF_NAMES {
        let message = "ask for 1 to 200 names at once, of no more than 4096 characters together";
        return Err(ApiError::Invalid(message.into()));
    }
    let (owner, system) = (current.system.owner_id, current.system.id);
    let talk = Talk::soon(state, owner, system, WITH_FILES).await?;
    Row::read(&state.pool, current).await?;
    let answer = talk.program.ask(By::People, &["look", &text]).await;
    let answer = answer.map_err(out_of_reach)?;
    match answer.error {
        Some(Fault::Usage) => {
            let message = "one of these is no name that anything in /workspace can get";
            return Err(ApiError::Invalid(message.into()));
        }
        Some(fault) => return Err(not_done(fault, &answer)),
        None => {}
    }
    let places = answer.places.filter(|places| places.len() == count);
    let places = places.ok_or_else(|| out_of_reach(AgentError::Broken))?;
    Ok(json!({ "places": places }))
}

/// Whether this move may bring files: also one that has begun with them before they were not
/// offered any more. It goes on to its end.
async fn offers_files(state: &AppState, current: &CurrentMove) -> Result<(), ApiError> {
    if state.copies_files || Row::read(&state.pool, current).await?.format == WITH_FILES {
        return Ok(());
    }
    Err(other_format(vec![WITHOUT_FILES as u32]))
}

/// Opens the move in the system. The same plan can come again and again.
pub async fn begin(state: &AppState, current: &CurrentMove, plan: Plan) -> Result<(), ApiError> {
    // One that is no such number, the program does not know either.
    let format = i32::try_from(plan.format).unwrap_or(i32::MAX);
    if format == WITH_FILES {
        offers_files(state, current).await?;
    }
    plan.check()?;
    let row = Row::read(&state.pool, current).await?;
    row.still_sends()?;
    let (owner, system) = (current.system.owner_id, current.system.id);
    let talk = Talk::soon(state, owner, system, format).await?;
    // Before anything is there: it has to go again, also if the service ends now.
    note_left_over(&state.pool, current.id, Some(format)).await?;
    let id = current.id.0.to_string();
    let begin = ["begin", &id, &plan.text()];
    let first = talk.program.ask(By::People, &begin).await;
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
        "UPDATE moves SET plan_files = $2, plan_bytes = $3, format = $5, plan_largest = $6,
             failure = NULL,
             sent = CASE WHEN $4 < unpacked THEN 0 ELSE sent END,
             received = CASE WHEN unpacked = $4 THEN received ELSE 0 END,
             bundle_sha256 = CASE WHEN unpacked = $4 THEN bundle_sha256 END,
             bundle_size = CASE WHEN unpacked = $4 THEN bundle_size END,
             ahead_from = CASE WHEN unpacked = $4 THEN ahead_from END,
             ahead_to = CASE WHEN unpacked = $4 THEN ahead_to END,
             unpacked = $4
         WHERE id = $1 AND state = 'open' AND work IS NULL AND NOT is_placing",
    )
    .bind(current.id)
    .bind(plan.files as i64)
    .bind(plan.bytes as i64)
    .bind(unpacked)
    .bind(format)
    .bind(plan.largest.map(|largest| largest as i64))
    .execute(&state.pool)
    .await
    .context("cannot save the plan of a move")?;
    if done.rows_affected() == 0 {
        // It ended meanwhile, and may have been cleaned up before this was there.
        note_left_over(&state.pool, current.id, None).await?;
        state.wake_moves.notify_one();
        return Err(was_changed(&state.pool, current).await);
    }
    Ok(())
}

/// `format` is that of a move that is open and begins, unless its plan is there already: then
/// it keeps the one that it has. `None` if it has ended.
async fn note_left_over(pool: &PgPool, id: MoveId, format: Option<i32>) -> Result<(), ApiError> {
    let is_open = format.is_some();
    let done = sqlx::query(
        "UPDATE moves SET left_over = true, look_at = NULL, tries = tries + 1,
             format = CASE WHEN plan_files IS NULL THEN coalesce($3, format) ELSE format END
         WHERE id = $1 AND $2 = (state = 'open')",
    )
    .bind(id)
    .bind(is_open)
    .bind(format)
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
    let known: Option<(i32, bool, bool)> = sqlx::query_as(
        "SELECT format, work IS NOT NULL OR is_placing, failure IS NOT NULL
         FROM moves WHERE id = $1 AND system_id = $2 AND owner_id = $3",
    )
    .bind(other)
    .bind(current.system.id)
    .bind(current.system.owner_id)
    .fetch_optional(&state.pool)
    .await
    .context("cannot look up an earlier move")?;
    // One that nobody knows may have files, whether they are offered now or not. This is right for
    // one without them too.
    let (format, is_known, has_failed) = known.unwrap_or((WITH_FILES, false, false));
    let id = other;
    let other = other.to_string();
    let program = program(state, talk.program.client.clone(), format);
    // With files, `cancel` also ends one that is being taken back, and what was not removed yet
    // would stay. That is the last way out, and not for whoever only wants to begin another.
    let is_going_back = program.has_files && {
        let before = program.ask(By::People, &["state", &other]).await;
        before.map_err(out_of_reach)?.state == Some(Stage::TakingBack)
    };
    if !is_going_back {
        let cancelled = program.ask(By::People, &["cancel", &other]).await;
        let cancelled = cancelled.map_err(out_of_reach)?;
        match cancelled.error {
            None | Some(Fault::NoMove) => return Ok(()),
            Some(Fault::WrongState) => {}
            Some(fault) => return Err(not_done(fault, &cancelled)),
        }
    }
    let found = program.ask(By::People, &["state", &other]).await;
    let found = found.map_err(out_of_reach)?;
    if let Some(fault) = found.error {
        return Err(not_done(fault, &found));
    }
    let bundles = bundles_in(&found)?.to_string();
    let by_itself = found.steps.is_some() && !has_failed;
    let failed = found.failed.filter(|failed| !failed.is_only_time());
    let goes_on = match (found.state, failed) {
        _ if found.working => Ok(()),
        // It is tried again without anybody asking for it.
        (Some(Stage::TakingBack), Some(_)) if is_known && by_itself => Ok(()),
        (Some(Stage::Placing | Stage::TakingBack), Some(failed)) if is_known => {
            let message = "an earlier copy into this system could not be brought to its end; its \
                           owner can try that again on the page, or take it back";
            return Err(other_failed(id, failed.error, failed.why, message));
        }
        (Some(Stage::Placing), None) => program.begin(&["place", &other, &bundles]).await,
        (Some(Stage::TakingBack), _) if is_known => program.begin(&["take-back", &other]).await,
        // Nobody here knows it to be under way, so nobody could ever ask for that. What nobody
        // has changed of it goes.
        (Some(Stage::Placing | Stage::TakingBack), failed) => {
            match give_to_owner(state, current, id).await? {
                Given::ToOwner => Ok(()),
                Given::ToNobody(since) => {
                    let has_failed =
                        matches!(&failed, Some(failed) if failed.verb == Work::TakeBack);
                    // What was in the way may be gone by now, and only this would find out. With
                    // files there is a way that does not fail: whatever is still there stays.
                    let is_stuck = has_failed && since > state.move_timing.grace;
                    let verb = match found.state {
                        Some(Stage::TakingBack) if found.steps.is_some() && is_stuck => "cancel",
                        _ => "take-back",
                    };
                    let begun = program.begin(&[verb, &other]).await;
                    begun.map_err(out_of_reach)?;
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
        "UPDATE moves SET work = 'take-back', is_placing = true, tries = 0, starts = 0,
             steps = NULL, steps_seen = NULL, begun_at = NULL, look_at = NULL, failure = NULL,
             failure_noted = false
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
    let most = row.most()?;
    let is_next = i32::try_from(number).is_ok_and(|number| number == row.next_bundle());
    if !is_next || number > MOST_BUNDLES {
        return Err(row.wrong_bundle());
    }
    let size = i64::try_from(size).unwrap_or(i64::MAX);
    if !(1..=most).contains(&size) {
        let message = "this is larger than all that was announced can be";
        let status = StatusCode::PAYLOAD_TOO_LARGE;
        let more = json!({ "most": most.max(0) });
        return Err(refusal(status, "too_much", message, None, more));
    }
    let (owner, system) = (current.system.owner_id, current.system.id);
    let talk = Talk::soon(state, owner, system, row.format).await?;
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
                 bundle_sha256 = NULL, bundle_size = NULL, received = 0, ahead_from = NULL,
                 ahead_to = NULL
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
        // The system does not say whether a piece that is ahead is still there. It is, unless
        // something else is gone too. Forgotten, another one would come beside it each time. If
        // it goes beyond the end, the bundle was announced with another size before.
        "UPDATE moves SET bundle_sha256 = $2, bundle_size = $3, received = $4, failure = NULL,
             ahead_from = CASE WHEN bundle_sha256 = $2 AND received <= $4 AND ahead_from > $4
                 AND ahead_to <= $3 THEN ahead_from END,
             ahead_to = CASE WHEN bundle_sha256 = $2 AND received <= $4 AND ahead_from > $4
                 AND ahead_to <= $3 THEN ahead_to END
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
    Ok(there_is(state, received, &talk))
}

/// How much of a bundle is there, and how the app is to go on.
fn there_is(state: &AppState, received: i64, talk: &Talk) -> Value {
    let is_talking = talk.program.client.is_talking();
    let mut there = json!({ "received": received, "pace": PACE, "typing": is_talking });
    if state.copies_files {
        // A second piece fills the line, and whoever types or has a call there would feel it.
        there["at_once"] = if is_talking { 1 } else { PIECES_AT_ONCE }.into();
    }
    there
}

fn is_begin_again(error: &ApiError) -> bool {
    error.code() == Some("begin_again")
}

/// The system has nothing of it any more, so the app has to begin from the start.
async fn forget(pool: &PgPool, id: MoveId) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE moves SET plan_files = NULL, plan_bytes = NULL, plan_largest = NULL,
             unpacked = 0, sent = 0, bundle_sha256 = NULL, bundle_size = NULL, received = 0,
             ahead_from = NULL, ahead_to = NULL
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
    /// Whether the app knows that the piece in front of it is still on its way. An app that does
    /// not say so sends them one after another, and hears it if one is missing.
    pub is_ahead: bool,
}

/// Passes on a piece, and says how much of the bundle is there then, from its beginning on. One
/// that has come before changes nothing.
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
    let there = json!({ "received": row.come.received });
    let start = i64::try_from(piece.offset).unwrap_or(i64::MAX);
    let end = start.saturating_add(bytes.len() as i64);
    if end > size {
        let message = "the bundle is not so large";
        let status = StatusCode::PAYLOAD_TOO_LARGE;
        return Err(refusal(status, "too_much", message, None, there));
    }
    if row.come.has(start, end) {
        return Ok(there_is(state, row.come.received, &talk));
    }
    let is_ahead = piece.is_ahead && state.copies_files && row.come.can_be_ahead(start);
    if start != row.come.received && !is_ahead {
        let message = "the pieces of a bundle come one after another; go on where it ends";
        return Err(conflict("wrong_offset", message, there));
    }
    let [folder, name] = program::place_of(
        row.format,
        current.id,
        piece.number,
        &piece.bundle,
        piece.offset,
        bytes.len(),
    );
    let put = talk
        .program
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
            let program = program(state, talk.program.client.clone(), row.format);
            let there = program.ask(By::People, &["state"]).await;
            let there = there.map_err(out_of_reach)?;
            let (free, disk) = match row.format {
                WITH_FILES => (there.workspace_free, Some(Disk::Workspace)),
                _ => (there.free, None),
            };
            return Err(match free.is_some_and(|free| free < LITTLE) {
                true => no_room(Some(end as u64 - piece.offset), free, disk),
                false => out_of_reach(AgentError::Refused(500)),
            });
        }
        Err(error) => return Err(out_of_reach(error)),
    }
    let context = "cannot save how much of a bundle has come";
    let mut tx = state.pool.begin().await.context(context)?;
    // The other piece may have come meanwhile.
    let come: Option<Come> = sqlx::query_as(
        "SELECT received, ahead_from, ahead_to FROM moves
         WHERE id = $1 AND state = 'open' AND work IS NULL AND NOT is_placing
             AND bundle_sha256 = $2 AND unpacked = $3
         FOR UPDATE",
    )
    .bind(current.id)
    .bind(piece.bundle.as_str())
    .bind(row.unpacked)
    .fetch_optional(&mut *tx)
    .await
    .context(context)?;
    let Some(come) = come else {
        drop(tx);
        return Err(was_changed(&state.pool, current).await);
    };
    let come = come.with(start, end);
    sqlx::query("UPDATE moves SET received = $2, ahead_from = $3, ahead_to = $4 WHERE id = $1")
        .bind(current.id)
        .bind(come.received)
        .bind(come.ahead_from)
        .bind(come.ahead_to)
        .execute(&mut *tx)
        .await
        .context(context)?;
    tx.commit().await.context(context)?;
    Ok(there_is(state, come.received, &talk))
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
        if row.come.received < size {
            let message = "not all of this bundle has come; announce it again and send the rest";
            let there = json!({ "received": row.come.received });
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
        "UPDATE moves SET work = $2, tries = 0, starts = 0, steps = NULL, steps_seen = NULL,
             begun_at = NULL, look_at = NULL, failure = NULL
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
    let query = format!(
        "SELECT plan_files, plan_bytes, unpacked, work, failure, is_placing, placed, back,
             bundle_sha256, bundle_size, received, {STEPS}
         FROM moves WHERE id = $1"
    );
    let shown: Shown = sqlx::query_as(sql(query))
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
    let format = Row::read(&state.pool, current).await?.format;
    let (owner, system) = (current.system.owner_id, current.system.id);
    let talk = Talk::soon(state, owner, system, format).await?;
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
    let format = sqlx::query_scalar("SELECT format FROM moves WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.pool)
        .await
        .context("cannot look up the format of a move")?;
    let talk = Talk::soon(state, owner, system, format.ok_or(ApiError::NotFound)?).await?;
    items_of(&talk, id, from).await
}

async fn items_of(talk: &Talk, id: MoveId, from: u32) -> Result<Items, ApiError> {
    let items = talk.program.items(id, from).await;
    items.map_err(out_of_reach)?.ok_or_else(begin_again)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn come(received: i64, ahead: Option<(i64, i64)>) -> Come {
        Come {
            received,
            ahead_from: ahead.map(|(from, _)| from),
            ahead_to: ahead.map(|(_, to)| to),
        }
    }

    #[test]
    fn what_has_come_grows_in_any_order() {
        let none = come(100, None);
        let gap = come(100, Some((300, 400)));
        for (before, (from, to), after) in [
            (none, (100, 200), come(200, None)),
            (none, (50, 200), come(200, None)),
            (none, (50, 80), none),
            (none, (300, 400), gap),
            // Smaller ones fill the gap, one after another.
            (gap, (100, 200), come(200, Some((300, 400)))),
            (gap, (100, 299), come(299, Some((300, 400)))),
            (gap, (100, 300), come(400, None)),
            (gap, (100, 350), come(400, None)),
            (gap, (100, 500), come(500, None)),
            // Of two that are ahead the longer one counts.
            (gap, (150, 200), gap),
            (gap, (150, 450), come(100, Some((150, 450)))),
            (gap, (300, 400), gap),
        ] {
            assert_eq!(before.with(from, to), after, "{before:?} {from}..{to}");
        }
    }

    #[test]
    fn only_one_piece_is_ahead_and_only_by_one_piece() {
        let most = MOVE_PIECE as i64;
        let none = come(100, None);
        assert!(none.can_be_ahead(101) && none.can_be_ahead(100 + most));
        for from in [0, 100, 101 + most, i64::MAX] {
            assert!(!none.can_be_ahead(from), "{from}");
        }
        assert!(!come(100, Some((300, 400))).can_be_ahead(200));
    }

    #[test]
    fn what_is_there_does_not_come_again() {
        let gap = come(100, Some((300, 400)));
        for (from, to) in [(0, 100), (20, 50), (300, 400), (310, 320)] {
            assert!(gap.has(from, to), "{from}..{to}");
        }
        for (from, to) in [(0, 101), (100, 200), (299, 400), (300, 401), (50, 350)] {
            assert!(!gap.has(from, to), "{from}..{to}");
        }
    }
}
