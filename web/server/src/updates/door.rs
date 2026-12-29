//! The door of a system: whether people get in, which waits for its updates.
//!
//! **What the database says decides.** A connection is registered with its door closed, and
//! before the machine is told that it is there, the database is asked. After that [`run`]
//! compares all doors with it every few seconds, and at once when it is told that something
//! has changed. Whoever closes one does so themselves too, right after that is saved, so
//! that nobody slips in meanwhile.
//!
//! The door is closed while an update runs in the system, while the system waits to be
//! looked at after a start, and while it has an emergency that has begun and is not done.
//!
//! It is no wall inside the VM: it keeps people from coming in through this service.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::TimeDelta;
use serde::Serialize;
use sqlx::{PgExecutor, Postgres, Transaction};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{due, emergency, rules, save_failure, windows_stopped_for, Failure, Why};
use crate::jobs::{self, Job, JobKind};
use crate::machines::update;
use crate::platforms;
use crate::systems::{Caller, State, SystemId};
use crate::AppState;

/// Whoever was updated so short a time ago is not looked at again at a start.
const LATELY: TimeDelta = TimeDelta::hours(24);
/// How many systems of a platform are looked at together because they have started. Those
/// that get no place in time are let in as they are.
const AT_ONCE: i64 = 5;
/// After a failure at a start, only the download is tried again, so often.
pub(super) const TRY_AGAIN: TimeDelta = TimeDelta::hours(1);

/// Why nobody gets in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shut {
    /// The database has not said yet that they do.
    Unknown,
    /// It has just started, and may have updates to install first.
    Start,
    /// Updates are being installed.
    Update,
    /// An admin has declared all updates urgent, and they are not all there.
    Emergency,
}

impl Shut {
    pub fn sentence(self) -> &'static str {
        match self {
            Shut::Unknown => "the system has just connected; try again in a moment",
            Shut::Start => {
                "the system has just started, and is looked at for updates before anybody gets \
                 in; try again in a few minutes"
            }
            Shut::Update => {
                "updates are being installed in the system, and nobody gets in until that is \
                 finished; try again in a few minutes"
            }
            Shut::Emergency => {
                "an administrator has declared updates urgent, and nobody gets into the system \
                 before they are installed"
            }
        }
    }
}

/// How a door can stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaf {
    Open,
    /// Nobody gets in any more. Whoever is in stays.
    Barred(Shut),
    /// Whoever is in is out.
    Closed(Shut),
}

#[derive(sqlx::FromRow)]
struct Row {
    system: SystemId,
    waits: bool,
    is_locked: bool,
}

/// How the doors of these systems have to stand.
async fn leaves(state: &AppState, systems: &[SystemId]) -> Result<HashMap<SystemId, Leaf>> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.id AS system, u.waits_since IS NOT NULL AS waits,
                EXISTS (SELECT FROM open_emergencies e WHERE e.system_id = s.id AND e.is_to_do
                            AND e.starts_at <= clock_timestamp()) AS is_locked
         FROM systems s LEFT JOIN system_updates u ON u.system_id = s.id WHERE s.id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(&state.pool)
    .await
    .context("cannot look up whether people get into systems")?;
    // After that: an update that has ended meanwhile has then left nothing behind.
    let jobs = jobs::unfinished_of(&state.pool, systems).await?;
    let leaf = |row: &Row| {
        let job = jobs.get(&row.system);
        match job.filter(|job| job.kind == JobKind::Update && update::is_in_the_way(job)) {
            // It may still find that somebody works, and leave them alone.
            Some(job) if update::may_leave_alone(job) && !row.is_locked && !row.waits => {
                Leaf::Barred(Shut::Update)
            }
            Some(_) => Leaf::Closed(Shut::Update),
            None if row.is_locked => Leaf::Closed(Shut::Emergency),
            None if row.waits => Leaf::Closed(Shut::Start),
            None => Leaf::Open,
        }
    };
    Ok(rows.iter().map(|row| (row.system, leaf(row))).collect())
}

/// How the door of a new connection has to stand. If the system was off, this decides
/// whether it has to be looked at first, and that time begins.
pub(crate) async fn at_connection(state: &AppState, caller: Caller) -> Result<Leaf> {
    // Nobody can ask for a machine that is not the system's yet.
    if caller.state == State::Pending {
        return Ok(Leaf::Open);
    }
    let system = caller.system;
    if is_new_start(&state.pool, system).await? {
        match is_first_looked_at(state, system).await? {
            true => waits(&state.pool, system).await?,
            false => looked(&state.pool, system).await?,
        }
    }
    let leaves = leaves(state, &[system]).await?;
    Ok(leaves.get(&system).copied().unwrap_or(Leaf::Open))
}

async fn is_new_start(db: impl PgExecutor<'_>, system: SystemId) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM system_updates
                        WHERE system_id = $1 AND off_since IS NOT NULL AND waits_since IS NULL)",
    )
    .bind(system)
    .fetch_one(db)
    .await
    .context("cannot look up whether a system was off")
}

/// Whether a system that was off, or has another disk now, is updated before anybody gets in:
/// if the admins have switched that on, and its last update is not just over. One that this
/// service does not update is open at once.
async fn is_first_looked_at(state: &AppState, system: SystemId) -> Result<bool> {
    if !is_on(&state.pool).await? {
        return Ok(false);
    }
    let of: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT m.platform_id, s.owner_id
         FROM systems s JOIN machines m ON m.system_id = s.id JOIN users o ON o.id = s.owner_id
             JOIN platforms p ON p.id = m.platform_id AND p.kind = 'proxmox'
             LEFT JOIN system_updates u ON u.system_id = s.id
         WHERE s.id = $1 AND m.data_ready AND m.failure IS NULL AND NOT m.restore_unfinished
             AND NOT o.blocked
             AND (u.updated_at IS NULL OR u.updated_at < clock_timestamp() - make_interval(secs => $2))",
    )
    .bind(system)
    .bind(LATELY.num_seconds() as f64)
    .fetch_optional(&state.pool)
    .await
    .context("cannot look up whether a system is updated at its start")?;
    let Some((platform, owner)) = of else {
        return Ok(false);
    };
    let stopped = windows_stopped_for(&state.pool, platform, owner).await?;
    Ok(stopped.is_none())
}

/// From now on nobody gets in before it was looked at.
async fn waits(db: impl PgExecutor<'_>, system: SystemId) -> Result<()> {
    sqlx::query(
        "INSERT INTO system_updates (system_id, off_since, waits_since)
         VALUES ($1, clock_timestamp(), clock_timestamp())
         ON CONFLICT (system_id) DO UPDATE SET
             off_since = coalesce(system_updates.off_since, excluded.off_since),
             waits_since = coalesce(system_updates.waits_since, excluded.waits_since)",
    )
    .bind(system)
    .execute(db)
    .await
    .context("cannot save that a system waits for its updates")?;
    Ok(())
}

/// The system was off. At its next connection it is a new start.
pub(crate) async fn was_off(db: impl PgExecutor<'_>, system: SystemId) -> Result<()> {
    sqlx::query(
        "INSERT INTO system_updates (system_id, off_since)
         SELECT system_id, clock_timestamp() FROM machines WHERE system_id = $1 AND data_ready
         ON CONFLICT (system_id) DO UPDATE SET waits_since = NULL,
             off_since = coalesce(system_updates.off_since, excluded.off_since)",
    )
    .bind(system)
    .execute(db)
    .await
    .context("cannot save that a system was off")?;
    Ok(())
}

/// That is over, whatever came of it. If it failed, all is downloaded later while people
/// work.
pub(crate) async fn looked(db: impl PgExecutor<'_>, system: SystemId) -> Result<()> {
    sqlx::query(
        "UPDATE system_updates SET off_since = NULL, waits_since = NULL,
             try_again_at = CASE WHEN failed_at >= waits_since
                 THEN clock_timestamp() + make_interval(secs => $2) ELSE try_again_at END
         WHERE system_id = $1 AND off_since IS NOT NULL",
    )
    .bind(system)
    .bind(TRY_AGAIN.num_seconds() as f64)
    .execute(db)
    .await
    .context("cannot save that a system was looked at")?;
    Ok(())
}

/// How long the system has waited. `None` if it does not.
pub(crate) async fn has_waited(
    db: impl PgExecutor<'_>,
    system: SystemId,
) -> Result<Option<Duration>> {
    let seconds: Option<Option<f64>> = sqlx::query_scalar(
        "SELECT extract(epoch FROM clock_timestamp() - waits_since)::float8
         FROM system_updates WHERE system_id = $1",
    )
    .bind(system)
    .fetch_optional(db)
    .await
    .context("cannot look up how long a system has waited")?;
    Ok(seconds
        .flatten()
        .map(|seconds| Duration::from_secs_f64(seconds.max(0.0))))
}

/// For a system that has a new disk, whose job goes on after this: why it has to be updated
/// before anybody gets in, if so. The caller has locked it, and saved that it is ready.
pub(crate) async fn before_its_set_up(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<Option<Why>> {
    if emergency::is_locked(&mut **tx, system).await? {
        return Ok(Some(Why::Emergency));
    }
    let kind = platforms::kind_of(&mut **tx, system).await?;
    if kind.is_some_and(|kind| !kind.can().updates) || !is_on(&mut **tx).await? {
        looked(&mut **tx, system).await?;
        return Ok(None);
    }
    let of: (Uuid, Uuid) = sqlx::query_as(
        "SELECT m.platform_id, s.owner_id FROM systems s JOIN machines m ON m.system_id = s.id
         WHERE s.id = $1",
    )
    .bind(system)
    .fetch_one(&mut **tx)
    .await
    .context("cannot look up whose system this is")?;
    if windows_stopped_for(&mut **tx, of.0, of.1).await?.is_some() {
        looked(&mut **tx, system).await?;
        return Ok(None);
    }
    waits(&mut **tx, system).await?;
    Ok(Some(Why::Start))
}

/// Whether an admin has switched on that systems are updated when they start.
pub(crate) async fn is_on(db: impl PgExecutor<'_>) -> Result<bool> {
    Ok(rules::everybody(db).await?.is_some_and(|all| all.at_start))
}

/// Compares the doors with the database, until `stopping`. It can be dropped at any time.
pub async fn run(state: AppState, stopping: CancellationToken) {
    loop {
        tokio::select! {
            () = stopping.cancelled() => return,
            done = once(&state) => if let Err(error) = done {
                tracing::error!("{error:#}");
            },
        }
        tokio::select! {
            () = stopping.cancelled() => return,
            () = state.wake_doors.notified() => {}
            () = sleep(state.update_timing.doors) => {}
        }
    }
}

/// Begins the updates that people wait for, and moves all doors to where they have to be.
pub async fn once(state: &AppState) -> Result<()> {
    let seen = state.hub.doors();
    let systems: Vec<SystemId> = seen.iter().map(|door| door.system).collect();
    // What cannot be begun is in no door's way.
    for done in [
        begin_starts(state, &systems).await,
        emergency::begin(state, &systems).await,
        emergency::end_those_done(&state.pool).await,
    ] {
        if let Err(error) = done {
            tracing::error!("{error:#}");
        }
    }
    let leaves = leaves(state, &systems).await?;
    for door in seen {
        if let Some(leaf) = leaves.get(&door.system) {
            state.hub.settle(door, *leaf);
        }
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Waiting {
    system: SystemId,
    owner: Uuid,
    platform: Uuid,
}

async fn begin_starts(state: &AppState, connected: &[SystemId]) -> Result<()> {
    let ids: Vec<Uuid> = connected.iter().map(|system| system.0).collect();
    let waiting: Vec<Waiting> = sqlx::query_as(
        "SELECT s.id AS system, s.owner_id AS owner, m.platform_id AS platform
         FROM system_updates u JOIN systems s ON s.id = u.system_id
             JOIN machines m ON m.system_id = s.id
         WHERE s.id = ANY($1) AND u.waits_since IS NOT NULL
             -- An emergency begins its own update, and nobody is let in after five minutes.
             AND NOT EXISTS (SELECT FROM open_emergencies e WHERE e.system_id = s.id
                                 AND e.is_to_do AND e.starts_at <= clock_timestamp())
         ORDER BY u.waits_since",
    )
    .bind(ids)
    .fetch_all(&state.pool)
    .await
    .context("cannot look for systems that wait for their updates")?;
    if waiting.is_empty() {
        return Ok(());
    }
    let systems: Vec<SystemId> = waiting.iter().map(|one| one.system).collect();
    let jobs = jobs::unfinished_of(&state.pool, &systems).await?;
    let mut places = due::taken(&state.pool, "start").await?;
    for one in waiting {
        let job = jobs.get(&one.system);
        // It sees to its time itself, and nothing ends what it has begun.
        if job.is_some_and(is_an_update) {
            continue;
        }
        if job.is_none() && !is_first_looked_at(state, one.system).await? {
            looked(&state.pool, one.system).await?;
            continue;
        }
        // Its update may have ended since it was looked for: that is not begun a second time.
        let Some(waited) = has_waited(&state.pool, one.system).await? else {
            continue;
        };
        if waited >= state.update_timing.start {
            // Another job was in the way, or there was no place.
            save_failure(&state.pool, one.system, Failure::NotBegun).await?;
            looked(&state.pool, one.system).await?;
            continue;
        }
        let taken = places.entry(one.platform).or_default();
        if job.is_some() || *taken >= AT_ONCE {
            continue;
        }
        if due::begin(state, one.system, one.owner, Why::Start).await? {
            *taken += 1;
        }
    }
    Ok(())
}

fn is_an_update(job: &Job) -> bool {
    job.kind == JobKind::Update || update::comes_before_set_up(job)
}
