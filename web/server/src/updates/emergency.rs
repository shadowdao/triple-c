//! Emergencies: an admin declares all updates urgent, for everybody or for some systems.
//!
//! Until it begins, people read why and when, and all is downloaded. From then on nobody
//! gets into a system that is not done, whoever works, until its updates are there or an
//! admin lets people in. One that is off is updated when it starts.
//!
//! **Nothing of this begins by itself**, and nobody who uses a system can put it off.

use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::facts::Facts;
use super::{due, Why};
use crate::activity::{self, Actor, Entry, Outcome, Target};
use crate::reconcile;
use crate::systems::SystemId;
use crate::AppState;

/// How many systems of a platform are updated together because of one.
const AT_ONCE: i64 = 8;
/// How long after the first failure it is tried again, and after each other one.
const TRY_AGAIN: TimeDelta = TimeDelta::minutes(10);
const TRY_AGAIN_LATER: TimeDelta = TimeDelta::hours(1);
/// How much older than its declaration a list of packages may be: the kit asks for a new one
/// only after that.
const LISTS: TimeDelta = TimeDelta::minutes(5);
/// So many go on together.
pub const MOST: i64 = 10;

/// Whether nobody may get in before the system is done. The systems that this service did
/// not make are never concerned, nor are those of blocked people.
pub(crate) async fn is_locked(db: impl PgExecutor<'_>, system: SystemId) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM open_emergencies
                        WHERE system_id = $1 AND is_to_do AND starts_at <= clock_timestamp())",
    )
    .bind(system)
    .fetch_one(db)
    .await
    .context("cannot look up whether a system has an emergency")
}

/// When the last one was declared that is to do in each of these systems, whether it has
/// begun or not. What was downloaded before is not enough for it.
pub(crate) async fn declared(
    db: impl PgExecutor<'_>,
    systems: &[SystemId],
) -> Result<HashMap<SystemId, DateTime<Utc>>> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let found: Vec<(SystemId, DateTime<Utc>)> = sqlx::query_as(
        "SELECT system_id, max(created_at) FROM open_emergencies
         WHERE is_to_do AND system_id = ANY($1) GROUP BY system_id",
    )
    .bind(ids)
    .fetch_all(db)
    .await
    .context("cannot look for emergencies")?;
    Ok(found.into_iter().collect())
}

/// What the system says is enough for each one that was declared before it has asked for its
/// updates.
pub(super) async fn note_done(db: &PgPool, system: SystemId, facts: &Facts) -> Result<()> {
    let Some(since) = facts.has_all_since(Utc::now()) else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO emergency_systems (emergency_id, system_id, done_at)
         SELECT emergency_id, system_id, clock_timestamp() FROM open_emergencies
         WHERE system_id = $1 AND done_at IS NULL AND created_at <= $2
         ON CONFLICT (emergency_id, system_id) DO UPDATE SET done_at = excluded.done_at",
    )
    .bind(system)
    .bind(since + LISTS)
    .execute(db)
    .await
    .context("cannot save that a system is done with an emergency")?;
    Ok(())
}

/// The system has another disk, so it is to be done again. Whoever was let in stays so.
pub(super) async fn forget_done(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<()> {
    sqlx::query(
        "UPDATE emergency_systems SET done_at = NULL WHERE system_id = $1 AND done_at IS NOT NULL
             AND emergency_id IN (SELECT id FROM emergencies WHERE ended_at IS NULL)",
    )
    .bind(system)
    .execute(&mut **tx)
    .await
    .context("cannot forget that a system was done with an emergency")?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Locked {
    system: SystemId,
    owner: Uuid,
    platform: Uuid,
    /// How often it was tried since the first of them began, and when that ended last. What
    /// has failed at a start is no try, but not repeated at once either.
    tries: i64,
    tried_at: Option<DateTime<Utc>>,
    /// Since when its machine is on.
    power_since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

impl Locked {
    fn is_due(&self) -> bool {
        let Some(tried_at) = self.tried_at else {
            return true;
        };
        // Somebody has started it anew, perhaps to help.
        let is_other = self.power_since.is_some_and(|since| since > tried_at);
        let wait = if self.tries < 2 {
            TRY_AGAIN
        } else {
            TRY_AGAIN_LATER
        };
        is_other || self.now - tried_at >= wait
    }
}

/// Begins the update of those that are connected, locked and at no job.
pub(super) async fn begin(state: &AppState, connected: &[SystemId]) -> Result<()> {
    let ids: Vec<Uuid> = connected.iter().map(|system| system.0).collect();
    let locked: Vec<Locked> = sqlx::query_as(
        "SELECT s.id AS system, s.owner_id AS owner, m.platform_id AS platform, m.power_since,
                t.tries, t.tried_at, clock_timestamp() AS now
         FROM (SELECT system_id, min(starts_at) AS starts_at FROM open_emergencies
               WHERE is_to_do AND starts_at <= clock_timestamp() AND system_id = ANY($1)
               GROUP BY system_id) e
             JOIN systems s ON s.id = e.system_id JOIN machines m ON m.system_id = s.id
             CROSS JOIN LATERAL (
                 SELECT count(*) FILTER (WHERE is_try) AS tries, max(ended_at) AS tried_at FROM (
                     SELECT j.finished_at AS ended_at, j.data -> 'why' ->> 'of' = 'emergency'
                                AND j.created_at >= e.starts_at AS is_try,
                            j.data -> 'why' ->> 'of' = 'start' AND j.state = 'failed' AS is_start
                     FROM jobs j WHERE j.system_id = s.id AND j.kind = 'update'
                     UNION ALL
                     -- The first updates are a part of the job that makes the system.
                     SELECT u.failed_at, false, true FROM system_updates u
                     WHERE u.system_id = s.id AND EXISTS (
                         SELECT FROM jobs j WHERE j.system_id = s.id
                             AND j.kind IN ('create', 'rebuild') AND j.data ? 'why'
                             AND u.failed_at BETWEEN j.created_at AND j.finished_at)) j
                 WHERE is_try OR is_start) t
         WHERE NOT EXISTS (SELECT FROM jobs j WHERE j.system_id = s.id AND j.state = 'waiting')
         ORDER BY t.tries, random()",
    )
    .bind(ids)
    .fetch_all(&state.pool)
    .await
    .context("cannot look for systems with an emergency")?;
    if locked.is_empty() {
        return Ok(());
    }
    let mut places = due::taken(&state.pool, "emergency").await?;
    for one in locked.iter().filter(|one| one.is_due()) {
        let taken = places.entry(one.platform).or_default();
        if *taken < AT_ONCE && due::begin(state, one.system, one.owner, Why::Emergency).await? {
            *taken += 1;
        }
    }
    Ok(())
}

/// One that is done in each system that it concerns is over. While one of them was only let
/// in, or one is being made or gets another disk, it goes on.
pub(super) async fn end_those_done(db: &PgPool) -> Result<()> {
    let context = "cannot end emergencies";
    let mut tx = db.begin().await.context(context)?;
    let ended: Vec<(Uuid, String)> = sqlx::query_as(
        "UPDATE emergencies e SET ended_at = clock_timestamp()
         WHERE ended_at IS NULL AND starts_at <= clock_timestamp()
             AND NOT EXISTS (SELECT FROM open_emergencies o
                             WHERE o.emergency_id = e.id AND o.done_at IS NULL)
         RETURNING id, reason",
    )
    .fetch_all(&mut *tx)
    .await
    .context(context)?;
    for (id, reason) in ended {
        let entry = Entry {
            actor: reconcile::service(),
            action: "end_emergency",
            target: Some(target(id, &reason)),
            result: Outcome::Ok,
            detail: json!({ "by_itself": true }),
        };
        activity::record(&mut tx, entry).await?;
    }
    tx.commit().await.context(context)
}

/// For the activity log.
pub fn target(id: Uuid, reason: &str) -> Target {
    Target {
        kind: "emergency",
        id: Some(id),
        label: reason.chars().take(80).collect(),
    }
}

/// For everybody if `systems` is none. The caller has seen that all of these exist.
pub async fn declare(
    tx: &mut Transaction<'_, Postgres>,
    reason: &str,
    systems: Option<&[SystemId]>,
    notice: TimeDelta,
    actor: &Actor,
) -> Result<Uuid> {
    let context = "cannot declare an emergency";
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO emergencies (id, reason, for_all, created_by, created_label, starts_at)
         VALUES ($1, $2, $3, $4, $5, clock_timestamp() + make_interval(secs => $6))",
    )
    .bind(id)
    .bind(reason)
    .bind(systems.is_none())
    .bind(actor.id)
    .bind(&actor.label)
    .bind(notice.num_seconds() as f64)
    .execute(&mut **tx)
    .await
    .context(context)?;
    let ids: Vec<Uuid> = systems
        .unwrap_or_default()
        .iter()
        .map(|one| one.0)
        .collect();
    sqlx::query(
        "INSERT INTO emergency_systems (emergency_id, system_id) SELECT $1, unnest($2::uuid[])",
    )
    .bind(id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .context(context)?;
    Ok(id)
}

/// Says whether it went on.
pub async fn end(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE emergencies SET ended_at = clock_timestamp() WHERE id = $1 AND ended_at IS NULL",
    )
    .bind(id)
    .execute(&mut **tx)
    .await
    .context("cannot end an emergency")?;
    Ok(done.rows_affected() > 0)
}

/// People get into this system for as long as this emergency goes on. Says whether it was
/// to do there.
pub async fn let_in(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    system: SystemId,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO emergency_systems (emergency_id, system_id, let_in_at)
         SELECT emergency_id, system_id, clock_timestamp() FROM open_emergencies
         WHERE emergency_id = $1 AND system_id = $2 AND is_to_do
         ON CONFLICT (emergency_id, system_id) DO UPDATE SET let_in_at = excluded.let_in_at",
    )
    .bind(id)
    .bind(system)
    .execute(&mut **tx)
    .await
    .context("cannot let people into a system")?;
    Ok(done.rows_affected() > 0)
}

/// How many go on.
pub async fn open_count(db: impl PgExecutor<'_>) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM emergencies WHERE ended_at IS NULL")
        .fetch_one(db)
        .await
        .context("cannot count the emergencies")
}

/// Whether each of these systems is there, and updated by this service.
pub async fn can_concern(db: impl PgExecutor<'_>, systems: &[SystemId]) -> Result<bool> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM machines m
             JOIN platforms p ON p.id = m.platform_id AND p.kind = 'proxmox'
         WHERE m.system_id = ANY($1)",
    )
    .bind(ids)
    .fetch_one(db)
    .await
    .context("cannot look up whether systems are there")?;
    Ok(count == systems.len() as i64)
}

/// How many systems no emergency reaches, since this service does not update them.
pub async fn left_out(db: impl PgExecutor<'_>) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM machines m
             JOIN platforms p ON p.id = m.platform_id AND p.kind <> 'proxmox'",
    )
    .fetch_one(db)
    .await
    .context("cannot count the systems that this service does not update")
}

/// What was said when it was declared. `None` if there is no such one.
pub async fn reason(db: impl PgExecutor<'_>, id: Uuid) -> Result<Option<String>> {
    sqlx::query_scalar("SELECT reason FROM emergencies WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await
        .context("cannot look up an emergency")
}
