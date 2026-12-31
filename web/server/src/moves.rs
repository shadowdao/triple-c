//! Copies of a project from the desktop app into a system, which the page calls "Copy to
//! Triple-C Web". One begins with a code that the owner of the system gets on the page, goes
//! on with the pass that the app gets for it, and ends when either of them says so, or by
//! itself: see [`crate::auth::move_pass`].
//!
//! Whoever changes a move locks first its owner, then its system, and then the move. What
//! ends all moves of a system or a user has the lock of that one. **Nobody holds a lock while
//! a system is asked**, which can take as long as it likes.
//!
//! In the system a program does the work: see [`program`]. What the app sends at once, and
//! what it asks for, is in [`sending`]. What takes longer is written into the database and
//! done by [`work`], which also removes what is left of a move that has ended.

use std::net::IpAddr;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, SubsecRound, TimeDelta, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::move_pass::{self, CurrentMove, MoveCode, MovePass, Started};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::ports;
use crate::systems::{self, System, SystemId};

mod program;
pub mod sending;
mod work;

pub use program::{Digest, Items, Work};
pub use work::run;

/// How long a code is good for.
const CODE_LASTS: TimeDelta = TimeDelta::minutes(10);
/// How long an ended move is kept for its owner to see.
const KEPT: TimeDelta = TimeDelta::days(30);
/// How many of a system are listed at most.
const MOST_LISTED: i64 = 20;

/// How long what is done for moves takes and waits.
#[derive(Debug, Clone, Copy)]
pub struct MoveTiming {
    /// How often a system that works is asked how far it is, at first.
    pub look: Duration,
    /// The same once it has worked for long: then nobody waits for the second.
    pub look_later: Duration,
    /// How long after its start something may not be seen to work yet.
    pub grace: Duration,
    /// How long a system may take to say how far it is.
    pub answer: Duration,
    /// When a system that did not answer is asked again, at first.
    pub again: Duration,
}

impl Default for MoveTiming {
    fn default() -> MoveTiming {
        MoveTiming {
            look: Duration::from_secs(1),
            look_later: Duration::from_secs(20),
            grace: Duration::from_secs(5),
            answer: Duration::from_secs(20),
            again: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, sqlx::Type)]
#[serde(transparent)]
#[sqlx(transparent)]
pub struct MoveId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum State {
    /// The code was not used yet.
    Waiting,
    /// The app has its pass.
    Open,
    /// The app says that all is done.
    Finished,
    /// Its owner or the app gave it up.
    Cancelled,
    /// The pass was not used in time, or the user or the system was shut out.
    Ended,
}

/// What becomes of a move in the database that ends, whoever ends it: its pass is good for
/// nothing, and a bundle that has not come whole is given up. What has begun to be placed is
/// brought to its end all the same, as the program can do nothing else with it then.
/// Everything else of it is removed from the system: see [`work`].
const ENDS: &str = "pass_hash = NULL, bundle_sha256 = NULL, bundle_size = NULL, received = 0,
    ahead_from = NULL, ahead_to = NULL, look_at = NULL, tries = 0,
    work = CASE WHEN is_placing AND placed IS NULL THEN 'place'
                WHEN work = 'take-back' THEN work END";
/// The state of one that ends by itself. All that the app had left to do then was to say so.
const ENDED: &str = "CASE WHEN placed IS NULL THEN 'ended' ELSE 'finished' END";

fn sql(text: String) -> sqlx::AssertSqlSafe<String> {
    // Made of the texts above only.
    sqlx::AssertSqlSafe(text)
}

/// What the page shows once.
pub struct NewCode {
    pub id: MoveId,
    pub code: MoveCode,
    pub until: DateTime<Utc>,
}

/// Makes a code for a system of `user`, who was authorized in `tx`. An earlier one that was
/// not used is good for nothing from then on.
pub async fn new_code(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    system: SystemId,
    now: DateTime<Utc>,
) -> Result<NewCode, ApiError> {
    systems::lock(tx, system).await?;
    // It may have gone before it was locked.
    systems::find(&mut **tx, user, system).await?;
    if ports::is_being_deleted(tx, system).await? {
        return Err(ApiError::Conflict("this system is being deleted".into()));
    }
    end_old(&mut **tx, Some(system), now).await?;
    let is_open: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM moves WHERE system_id = $1 AND state = 'open')",
    )
    .bind(system)
    .fetch_one(&mut **tx)
    .await
    .context("cannot look up the moves of a system")?;
    if is_open {
        return Err(ApiError::Conflict(
            "a copy into this system is not finished; finish or cancel it first, or take it \
             back if it cannot be finished"
                .into(),
        ));
    }
    sqlx::query("DELETE FROM moves WHERE system_id = $1 AND state = 'waiting'")
        .bind(system)
        .execute(&mut **tx)
        .await
        .context("cannot withdraw the code of a move")?;
    let (id, code) = (MoveId(Uuid::new_v4()), MoveCode::random()?);
    sqlx::query(
        "INSERT INTO moves (id, system_id, owner_id, state, code_hash, created_at)
         VALUES ($1, $2, $3, 'waiting', $4, $5)",
    )
    .bind(id)
    .bind(system)
    .bind(user.id)
    .bind(code.hash())
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot save the code of a move")?;
    // As the database keeps the time.
    let until = (now + CODE_LASTS).trunc_subsecs(6);
    Ok(NewCode { id, code, until })
}

/// Locks what a move belongs to until `tx` ends, in the order that everybody keeps to.
pub(crate) async fn hold(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    system: SystemId,
) -> Result<()> {
    sqlx::query("SELECT FROM users WHERE id = $1 FOR SHARE")
        .bind(owner)
        .execute(&mut **tx)
        .await
        .context("cannot hold the owner of a move")?;
    systems::lock(tx, system).await
}

/// Uses up a code, and makes the pass for it. `None` if the code is not good: whatever the
/// reason is, nothing has changed then.
pub(crate) async fn start(
    pool: &PgPool,
    code: &MoveCode,
    address: Option<IpAddr>,
    now: DateTime<Utc>,
) -> Result<Option<Started>> {
    let context = "cannot start a move";
    let mut tx = pool.begin().await.context(context)?;
    // Only to know what to lock. A made-up code locks nothing.
    let of: Option<(Uuid, SystemId)> =
        sqlx::query_as("SELECT owner_id, system_id FROM moves WHERE code_hash = $1")
            .bind(code.hash())
            .fetch_optional(&mut *tx)
            .await
            .context("cannot look up the code of a move")?;
    let Some((owner, system)) = of else {
        return Ok(None);
    };
    hold(&mut tx, owner, system).await?;
    let pass = MovePass::random()?;
    // Of two at once, the second finds no such code any more.
    sqlx::query(
        "UPDATE moves SET state = 'open', code_hash = NULL, pass_hash = $2, started_at = $3,
             used_at = $3
         WHERE code_hash = $1 AND created_at > $4",
    )
    .bind(code.hash())
    .bind(pass.hash())
    .bind(now)
    .bind(now - CODE_LASTS)
    .execute(&mut *tx)
    .await
    .context(context)?;
    // Whoever may not use the pass gets none.
    let found = CurrentMove::find(&mut tx, &pass.hash(), address, now).await?;
    let Some(current) = found else {
        return Ok(None);
    };
    activity::record(&mut tx, by_app(&current, "start_move")).await?;
    tx.commit().await.context(context)?;
    Ok(Some(Started { pass, current }))
}

/// How the app can end its move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Only once everything is in its place.
    Finish,
    /// Only before that begins.
    Cancel,
}

/// Ends the move of a pass, which is good for nothing once `tx` is committed.
pub async fn end(
    tx: &mut Transaction<'_, Postgres>,
    current: &CurrentMove,
    how: End,
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    let current = current.again(tx, now).await?;
    let (is_placing, is_placed): (bool, bool) =
        sqlx::query_as("SELECT is_placing, placed IS NOT NULL FROM moves WHERE id = $1 FOR UPDATE")
            .bind(current.id)
            .fetch_one(&mut **tx)
            .await
            .context("cannot look how far a move is")?;
    let (state, action) = match how {
        End::Finish if !is_placed => return Err(sending::not_placed()),
        End::Cancel if is_placing => return Err(sending::is_placing(is_placed)),
        End::Finish => (State::Finished, "finish_move"),
        End::Cancel => (State::Cancelled, "cancel_move"),
    };
    let query = format!("UPDATE moves SET state = $2, ended_at = $3, {ENDS} WHERE id = $1");
    sqlx::query(sql(query))
        .bind(current.id)
        .bind(state)
        .bind(now)
        .execute(&mut **tx)
        .await
        .context("cannot end a move")?;
    activity::record(tx, by_app(&current, action)).await?;
    Ok(())
}

/// Never what is copied: admins read it.
fn by_app(current: &CurrentMove, action: &'static str) -> Entry {
    Entry {
        actor: current.actor(),
        action,
        target: Some(current.system.target()),
        result: Outcome::Ok,
        detail: json!({ "by": "desktop app" }),
    }
}

/// Withdraws the code of a move, or ends it, for `user`, whose system it is and who was
/// authorized in `tx`. Not found if it has ended.
pub async fn cancel(
    tx: &mut Transaction<'_, Postgres>,
    user: CurrentUser,
    system: &System,
    id: MoveId,
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    systems::lock(tx, system.id).await?;
    let withdrawn = sqlx::query(
        "DELETE FROM moves WHERE id = $1 AND system_id = $2 AND owner_id = $3
             AND state = 'waiting'",
    )
    .bind(id)
    .bind(system.id)
    .bind(user.id)
    .execute(&mut **tx)
    .await
    .context("cannot withdraw the code of a move")?;
    let query = format!(
        "UPDATE moves SET state = CASE WHEN placed IS NULL THEN 'cancelled' ELSE 'finished' END,
             ended_at = $4, {ENDS}
         WHERE id = $1 AND system_id = $2 AND owner_id = $3 AND state = 'open'
             AND (placed IS NOT NULL OR NOT is_placing)
         RETURNING state"
    );
    let ended: Option<State> = sqlx::query_scalar(sql(query))
        .bind(id)
        .bind(system.id)
        .bind(user.id)
        .bind(now)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot cancel a move")?;
    if withdrawn.rows_affected() == 0 && ended.is_none() {
        let is_open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM moves WHERE id = $1 AND system_id = $2 AND owner_id = $3
                                AND state = 'open')",
        )
        .bind(id)
        .bind(system.id)
        .bind(user.id)
        .fetch_one(&mut **tx)
        .await
        .context("cannot look up a move")?;
        return Err(match is_open {
            true => sending::is_placing(false),
            false => ApiError::NotFound,
        });
    }
    let (action, detail) = match ended {
        // Everything is in its place, and the app never said that it knows.
        Some(State::Finished) => ("finish_move", json!({})),
        _ => ("cancel_move", json!({ "had_started": ended.is_some() })),
    };
    let entry = Entry {
        actor: Actor::from(user),
        action,
        target: Some(system.target()),
        result: Outcome::Ok,
        detail,
    };
    activity::record(tx, entry).await?;
    Ok(())
}

/// How far one is that somebody wants to bring to an end from the page.
#[derive(sqlx::FromRow)]
struct Stuck {
    is_placing: bool,
    is_placed: bool,
    is_back: bool,
    /// Whether something with files stayed that could be looked at once more: a terminal in a
    /// folder may be closed by now.
    can_go_back: bool,
    work: Option<Work>,
    has_failed: bool,
}

/// Looks at a move that has started, for `user`, whose system it is, and holds it.
async fn hold_stuck(
    tx: &mut Transaction<'_, Postgres>,
    user: &CurrentUser,
    system: &System,
    id: MoveId,
) -> Result<Stuck, ApiError> {
    systems::lock(tx, system.id).await?;
    let query = format!(
        "SELECT is_placing, placed IS NOT NULL AS is_placed, back IS NOT NULL AS is_back,
             {CAN_GO_BACK} AS can_go_back, work, failure IS NOT NULL AS has_failed
         FROM moves WHERE id = $1 AND system_id = $2 AND owner_id = $3 AND state <> 'waiting'
         FOR UPDATE"
    );
    let found: Option<Stuck> = sqlx::query_as(sql(query))
        .bind(id)
        .bind(system.id)
        .bind(user.id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a move")?;
    found.ok_or(ApiError::NotFound)
}

/// Has the system try again to place a move that it could not, for `user`, who was authorized
/// in `tx`: the app may be gone, and only the owner sees that there is room now.
pub async fn place_again(
    tx: &mut Transaction<'_, Postgres>,
    user: CurrentUser,
    system: &System,
    id: MoveId,
) -> Result<(), ApiError> {
    let found = hold_stuck(tx, &user, system, id).await?;
    if found.is_placed {
        return Err(sending::is_placing(true));
    }
    match found.work {
        Some(Work::TakeBack) => {
            return Err(ApiError::Conflict("this is being taken back".into()));
        }
        _ if !found.is_placing => return Err(sending::not_placed()),
        // Twice is once.
        Some(_) if !found.has_failed => return Ok(()),
        _ => {}
    }
    sqlx::query(
        "UPDATE moves SET work = 'place', tries = 0, starts = 0, steps = NULL, steps_seen = NULL,
             begun_at = NULL, look_at = NULL, failure = NULL
         WHERE id = $1",
    )
    .bind(id)
    .execute(&mut **tx)
    .await
    .context("cannot have a move placed again")?;
    let entry = Entry {
        actor: Actor::from(user),
        action: "retry_move",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(tx, entry).await?;
    Ok(())
}

/// Has the system remove again what a move has placed and nobody has changed since, for
/// `user`, who was authorized in `tx`. Also what is only half in its place, once placing it
/// has failed. It ends the move if its app has not.
pub async fn take_back(
    tx: &mut Transaction<'_, Postgres>,
    user: CurrentUser,
    system: &System,
    id: MoveId,
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    let found = hold_stuck(tx, &user, system, id).await?;
    if found.is_back && !found.can_go_back {
        return Err(ApiError::Conflict("this was taken back already".into()));
    }
    match found.work {
        // Twice is once, but what has failed is begun again at once.
        Some(Work::TakeBack) if !found.has_failed => return Ok(()),
        // Once taken back, one that was only half in its place does not look different any more.
        _ if found.is_back => {}
        _ if !found.is_placed && !found.is_placing => return Err(sending::not_placed()),
        _ if !found.is_placed && !found.has_failed => return Err(sending::is_placing(false)),
        _ => {}
    }
    sqlx::query(
        "UPDATE moves SET work = 'take-back', tries = 0, starts = 0, steps = NULL,
             steps_seen = NULL, begun_at = NULL, look_at = NULL, failure = NULL,
             failure_noted = false, pass_hash = NULL,
             state = CASE WHEN state <> 'open' THEN state
                          WHEN placed IS NULL THEN 'cancelled' ELSE 'finished' END,
             ended_at = coalesce(ended_at, $2)
         WHERE id = $1",
    )
    .bind(id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot have a move taken back")?;
    let entry = Entry {
        actor: Actor::from(user),
        action: "take_back_move",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(tx, entry).await?;
    Ok(())
}

/// A move as the owner of its system sees it.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Listed {
    pub id: MoveId,
    pub state: State,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub used_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    /// When its code or its pass ends, if neither is used until then.
    #[sqlx(skip)]
    pub until: Option<DateTime<Utc>>,
    /// How many bytes of its bundles have come, as they are sent: packed.
    pub arrived: i64,
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub progress: Progress,
    /// Something of the project stayed when it was taken back, and that can be tried again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub can_take_back_again: bool,
}

/// How far a move is, for its app and for its owner. Whatever is a word in it is one that
/// the service knows, but for `why` in the failure, which is a text of the system.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Progress {
    /// The most files and bytes that come, once the system has made room for them.
    #[sqlx(rename = "plan_files")]
    pub files: Option<i64>,
    #[sqlx(rename = "plan_bytes")]
    pub bytes: Option<i64>,
    /// How many bundles the system has checked and unpacked.
    pub unpacked: i32,
    /// What it does, or is to do as soon as it can.
    pub work: Option<Work>,
    /// What went wrong last, until it is tried again.
    pub failure: Option<Value>,
    /// Whether it is too late to cancel.
    pub is_placing: bool,
    /// How much of what is where it belongs.
    pub placed: Option<Value>,
    /// What came of taking it back.
    pub back: Option<Value>,
    /// How much the system has done of what it is at work on, if it says so: of the files of a
    /// project. Nobody knows how much it will be, only that it goes on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<i64>,
}

/// The same in a query.
const STEPS: &str = "CASE WHEN work IN ('place', 'take-back') THEN steps_seen END AS steps";

/// Whether taking back can be asked for once more.
const CAN_GO_BACK: &str = "(format = 2 AND coalesce((back->>'stayed')::bigint > 0, false))";

/// The moves into a system of `user`, the newest first, without codes that were not used in
/// time.
pub async fn list(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
    system: SystemId,
    now: DateTime<Utc>,
) -> Result<Vec<Listed>> {
    let query = format!(
        "SELECT id, state, created_at, started_at, used_at, ended_at, plan_files, plan_bytes,
             unpacked, work, failure, is_placing, placed, back, sent + received AS arrived, {STEPS},
             {CAN_GO_BACK} AS can_take_back_again
         FROM moves
         WHERE system_id = $1 AND owner_id = $2 AND (state <> 'waiting' OR created_at > $3)
         ORDER BY created_at DESC, id LIMIT $4"
    );
    let mut found: Vec<Listed> = sqlx::query_as(sql(query))
        .bind(system)
        .bind(user.id)
        .bind(now - CODE_LASTS)
        .bind(MOST_LISTED)
        .fetch_all(db)
        .await
        .context("cannot list the moves of a system")?;
    for one in &mut found {
        one.until = match (one.state, one.started_at, one.used_at) {
            (State::Waiting, ..) => Some(one.created_at + CODE_LASTS),
            (State::Open, Some(started), Some(used)) => Some(move_pass::until(started, used)),
            _ => None,
        };
        // Nobody has written that down yet.
        if one.state == State::Open && one.until.is_some_and(|until| until <= now) {
            let is_placed = one.progress.placed.is_some();
            one.state = if is_placed {
                State::Finished
            } else {
                State::Ended
            };
            one.ended_at = one.until.take();
        }
    }
    Ok(found)
}

/// Whether it is a move into this system, asked for by its owner, that has started.
pub async fn is_of(db: impl PgExecutor<'_>, id: MoveId, system: &System) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM moves WHERE id = $1 AND system_id = $2 AND owner_id = $3
                            AND state <> 'waiting')",
    )
    .bind(id)
    .bind(system.id)
    .bind(system.owner_id)
    .fetch_one(db)
    .await
    .context("cannot look up a move")
}

/// Ends all moves of a system that is shut out or deleted.
pub(crate) async fn end_all(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
    for query in [
        "DELETE FROM moves WHERE system_id = $1 AND state = 'waiting'".into(),
        format!(
            "UPDATE moves SET state = {ENDED}, ended_at = now(), {ENDS}
             WHERE system_id = $1 AND state = 'open'"
        ),
    ] {
        sqlx::query(sql(query))
            .bind(system)
            .execute(&mut **tx)
            .await
            .context("cannot end the moves of a system")?;
    }
    Ok(())
}

/// The same for a user who is blocked or refused at a sign-in, or whose sessions an admin
/// ends. Says how many had started.
pub(crate) async fn end_all_of(tx: &mut Transaction<'_, Postgres>, owner: Uuid) -> Result<u64> {
    let mut ended = 0;
    for query in [
        "DELETE FROM moves WHERE owner_id = $1 AND state = 'waiting'".into(),
        format!(
            "UPDATE moves SET state = {ENDED}, ended_at = now(), {ENDS}
             WHERE owner_id = $1 AND state = 'open'"
        ),
    ] {
        let done = sqlx::query(sql(query))
            .bind(owner)
            .execute(&mut **tx)
            .await
            .context("cannot end the moves of a user")?;
        ended = done.rows_affected();
    }
    Ok(ended)
}

/// Writes down that passes have ended which were not used in time.
async fn end_old(
    db: impl PgExecutor<'_>,
    only: Option<SystemId>,
    now: DateTime<Utc>,
) -> Result<()> {
    let query = format!(
        "UPDATE moves SET state = {ENDED}, ended_at = least(started_at + $3, used_at + $4), {ENDS}
         WHERE state = 'open' AND ($1::uuid IS NULL OR system_id = $1)
             AND least(started_at + $3, used_at + $4) <= $2"
    );
    sqlx::query(sql(query))
        .bind(only)
        .bind(now)
        .bind(move_pass::LASTS)
        .bind(move_pass::IDLE)
        .execute(db)
        .await
        .context("cannot end old moves")?;
    Ok(())
}

/// Ends what was not used in time, removes codes that were not, and what ended long ago.
/// Says how many were removed.
pub async fn prune(pool: &PgPool, now: DateTime<Utc>) -> Result<u64> {
    end_old(pool, None, now).await?;
    let done = sqlx::query(
        // Whatever a system still has of one, or has to do for it, waits for that system.
        "DELETE FROM moves
         WHERE ended_at <= $1 AND work IS NULL AND NOT left_over
             OR state = 'waiting' AND created_at <= $2",
    )
    .bind(now - KEPT)
    .bind(now - CODE_LASTS)
    .execute(pool)
    .await
    .context("cannot remove old moves")?;
    Ok(done.rows_affected())
}
