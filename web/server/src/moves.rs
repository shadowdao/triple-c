//! Copies of a project from the desktop app into a system, which the page calls "Copy to
//! Triple-C Web". One begins with a code that the owner of the system gets on the page, goes
//! on with the pass that the app gets for it, and ends when either of them says so, or by
//! itself: see [`crate::auth::move_pass`].
//!
//! Whoever changes a move locks first its owner, then its system, and then the move. What
//! ends all moves of a system or a user has the lock of that one.

use std::net::IpAddr;

use anyhow::{Context, Result};
use chrono::{DateTime, SubsecRound, TimeDelta, Utc};
use serde::Serialize;
use serde_json::json;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::move_pass::{self, CurrentMove, MoveCode, MovePass, Started};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::ports;
use crate::systems::{self, System, SystemId};

/// How long a code is good for.
const CODE_LASTS: TimeDelta = TimeDelta::minutes(10);
/// How long an ended move is kept for its owner to see.
const KEPT: TimeDelta = TimeDelta::days(30);
/// How many of a system are listed at most.
const MOST_LISTED: i64 = 20;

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
            "a copy into this system is not finished; finish or cancel it first".into(),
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
    Finish,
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
    let (state, action) = match how {
        End::Finish => (State::Finished, "finish_move"),
        End::Cancel => (State::Cancelled, "cancel_move"),
    };
    sqlx::query("UPDATE moves SET state = $2, pass_hash = NULL, ended_at = $3 WHERE id = $1")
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
    let ended = sqlx::query(
        "UPDATE moves SET state = 'cancelled', pass_hash = NULL, ended_at = $4
         WHERE id = $1 AND system_id = $2 AND owner_id = $3 AND state = 'open'",
    )
    .bind(id)
    .bind(system.id)
    .bind(user.id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot cancel a move")?;
    if withdrawn.rows_affected() + ended.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    let entry = Entry {
        actor: Actor::from(user),
        action: "cancel_move",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "had_started": ended.rows_affected() > 0 }),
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
}

/// The moves into a system of `user`, the newest first, without codes that were not used in
/// time.
pub async fn list(
    db: impl PgExecutor<'_>,
    user: &CurrentUser,
    system: SystemId,
    now: DateTime<Utc>,
) -> Result<Vec<Listed>> {
    let mut found: Vec<Listed> = sqlx::query_as(
        "SELECT id, state, created_at, started_at, used_at, ended_at FROM moves
         WHERE system_id = $1 AND owner_id = $2 AND (state <> 'waiting' OR created_at > $3)
         ORDER BY created_at DESC, id LIMIT $4",
    )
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
            (one.state, one.ended_at) = (State::Ended, one.until.take());
        }
    }
    Ok(found)
}

/// Ends all moves of a system that is shut out or deleted.
pub(crate) async fn end_all(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
    for query in [
        "DELETE FROM moves WHERE system_id = $1 AND state = 'waiting'",
        "UPDATE moves SET state = 'ended', pass_hash = NULL, ended_at = now()
         WHERE system_id = $1 AND state = 'open'",
    ] {
        sqlx::query(query)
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
        "DELETE FROM moves WHERE owner_id = $1 AND state = 'waiting'",
        "UPDATE moves SET state = 'ended', pass_hash = NULL, ended_at = now()
         WHERE owner_id = $1 AND state = 'open'",
    ] {
        let done = sqlx::query(query)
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
    sqlx::query(
        "UPDATE moves SET state = 'ended', pass_hash = NULL,
             ended_at = least(started_at + $3, used_at + $4)
         WHERE state = 'open' AND ($1::uuid IS NULL OR system_id = $1)
             AND least(started_at + $3, used_at + $4) <= $2",
    )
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
        "DELETE FROM moves WHERE ended_at <= $1 OR state = 'waiting' AND created_at <= $2",
    )
    .bind(now - KEPT)
    .bind(now - CODE_LASTS)
    .execute(pool)
    .await
    .context("cannot remove old moves")?;
    Ok(done.rows_affected())
}
