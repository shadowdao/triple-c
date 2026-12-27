//! Begins the updates whose turn it is.
//!
//! Each system has one try in a turn. A turn that passed while the service was away is over.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use sqlx::types::Json;
use sqlx::PgPool;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::facts::Facts;
use super::window::{self, Rule, Turn};
use super::{ask_update, had_no_turn, rules, Failure, Why};
use crate::error::ApiError;
use crate::reconcile;
use crate::systems::{System, SystemId};
use crate::AppState;

/// None begins so short before the end of its turn.
const END: TimeDelta = TimeDelta::minutes(20);
/// How many systems of a platform are updated together because it is their turn.
const AT_ONCE: i64 = 2;
/// And how many if it is the last turn of the next one.
const LAST_AT_ONCE: i64 = AT_ONCE + 5;
/// Its owner is told of its last turn when it is so near.
pub const SOON: TimeDelta = TimeDelta::hours(24);
/// And no last turn is nearer that nobody was told of. A little less, since it is looked at
/// only every minute, or a turn that is each night would be missed each time.
const TOLD: TimeDelta = TimeDelta::hours(23);
/// Whoever was told of one that has passed is told anew only after this.
const TOLD_FOR: TimeDelta = TimeDelta::days(3);
/// What could not be installed is tried again only then, unless there is something new.
const SAME_AGAIN: TimeDelta = TimeDelta::days(7);

/// Whether it is too late to begin in a turn that ends then.
pub(crate) async fn is_too_late(db: &PgPool, ends_at: DateTime<Utc>) -> Result<bool> {
    Ok(super::now(db).await? > ends_at - END)
}

/// Begins what is due every minute, until `stopping`. It can be dropped at any time.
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
            () = sleep(state.update_timing.every) => {}
        }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    system: SystemId,
    owner: Uuid,
    platform: Uuid,
    facts: Option<Json<Facts>>,
    failure: Option<Failure>,
    failed_at: Option<DateTime<Utc>>,
    put_off_since: Option<DateTime<Utc>>,
    last_turn_from: Option<DateTime<Utc>>,
    last_turn_until: Option<DateTime<Utc>>,
    no_turn_at: Option<DateTime<Utc>>,
    /// When its last update was asked for, whoever did.
    tried_at: Option<DateTime<Utc>>,
    /// When the service has last started it, or made it anew.
    started_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

impl Row {
    fn has_something_to_do(&self) -> bool {
        // Nobody could ask it yet, or nobody can.
        let Some(facts) = &self.facts else {
            return false;
        };
        if self.failure == Some(Failure::NoDocker) || facts.is_up_to_date(self.now) == Some(true) {
            return false;
        }
        let facts = Some(&**facts);
        let pause = Pause::after(facts, self.failure, self.failed_at, self.now);
        pause.is_none()
    }
}

/// A system whose last update failed is left alone for some days: its terminals would end
/// each night, or it would be switched off, for the same that did not work the night before.
/// Only what happens by itself in a window asks for this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Pause {
    pub until: DateTime<Utc>,
    /// Something new to install ends it earlier.
    pub unless_new: bool,
}

impl Pause {
    /// `None` if there is none, or it is over.
    pub fn after(
        facts: Option<&Facts>,
        failure: Option<Failure>,
        failed_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Option<Pause> {
        let unless_new = match failure? {
            // What stayed old is known here, so it can be compared with what waits.
            Failure::Dpkg => {
                let facts = facts?;
                let waiting = facts.sum(|place| place.waiting)?;
                let is_the_same =
                    facts.old_runs == Some(false) && facts.stayed.map(u64::from) >= Some(waiting);
                is_the_same.then_some(true)?
            }
            // Here nobody can say whether something new would make a difference.
            Failure::Workspace | Failure::Failed | Failure::NoRestart | Failure::NotBack => false,
            _ => return None,
        };
        let until = failed_at? + SAME_AGAIN;
        (until > now).then_some(Pause { until, unless_new })
    }
}

/// When the next turn of these windows begins in which something can be installed.
pub async fn next_turn(
    db: &PgPool,
    rule: &Rule,
    pause: Option<Pause>,
    now: DateTime<Utc>,
) -> Result<Option<Turn>> {
    // The one that is open when the pause ends can be used, unless it is almost over.
    let from = pause.map_or(now, |pause| pause.until + END);
    // Each window has a turn in a week, and the present one may be over soon.
    let turns = window::turns(db, &rule.windows, from, from + TimeDelta::days(9)).await?;
    let is_next = |turn: &Turn| pause.is_some() || turn.starts_at > now;
    Ok(turns.into_iter().find(is_next))
}

struct Due {
    row: Row,
    turn: Turn,
    is_last: bool,
}

/// Begins all that is due now and has a place.
pub async fn once(state: &AppState) -> Result<()> {
    let rows = candidates(state).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let owners: HashSet<Uuid> = rows.iter().map(|row| row.owner).collect();
    let owners: Vec<Uuid> = owners.into_iter().collect();
    let rules = rules::of(&state.pool, &owners).await?;
    let mut open: HashMap<Uuid, Option<Turn>> = HashMap::new();
    let mut found = Vec::new();
    for row in rows {
        let Some(rule) = rules.get(&row.owner) else {
            continue;
        };
        // One window that cannot be used is in nobody else's way.
        match turn(&state.pool, rule, row, &mut open).await {
            Ok(due) => found.extend(due),
            Err(error) => tracing::error!("{error:#}"),
        }
    }
    // The rest stays in the order that chance gave it.
    found.sort_by_key(|due| (!due.is_last, due.row.no_turn_at.is_none()));
    let mut places = taken(&state.pool, "window").await?;
    for due in found {
        let Due { row, turn, is_last } = due;
        if row.now > turn.ends_at - END {
            // One that was off until now would not have had it in a longer window either.
            let was_there = row.started_at.is_none_or(|at| at <= turn.ends_at - END);
            if was_there && row.no_turn_at != Some(turn.starts_at) {
                had_no_turn(&state.pool, row.system, turn.starts_at).await?;
            }
            continue;
        }
        let taken = places.entry(row.platform).or_default();
        if *taken >= if is_last { LAST_AT_ONCE } else { AT_ONCE } {
            continue;
        }
        let why = Why::Window {
            last: is_last,
            starts_at: turn.starts_at,
            ends_at: turn.ends_at,
        };
        if begin(state, row.system, row.owner, why).await? {
            *taken += 1;
        }
    }
    Ok(())
}

/// The connected systems that can be updated and have something to do, as chance has it. One
/// that somebody enrolled by hand is not ours, and one with a job is busy.
async fn candidates(state: &AppState) -> Result<Vec<Row>> {
    let connected = state.hub.connected();
    let connected: Vec<Uuid> = connected.iter().map(|one| one.system.0).collect();
    if connected.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.id AS system, s.owner_id AS owner, m.platform_id AS platform, u.facts,
                u.failure, u.failed_at, u.put_off_since, u.last_turn_from, u.last_turn_until,
                u.no_turn_at,
                (SELECT max(created_at) FROM jobs j
                 WHERE j.system_id = s.id AND j.kind = 'update') AS tried_at,
                (SELECT max(finished_at) FROM jobs j
                 WHERE j.system_id = s.id AND j.kind IN ('create', 'start', 'rebuild', 'restore'))
                    AS started_at,
                clock_timestamp() AS now
         FROM systems s JOIN machines m ON m.system_id = s.id JOIN users o ON o.id = s.owner_id
             JOIN platforms p ON p.id = m.platform_id
             JOIN system_updates u ON u.system_id = s.id
         WHERE s.id = ANY($1) AND m.data_ready AND m.failure IS NULL
             AND NOT m.restore_unfinished AND NOT o.blocked AND p.updates_stopped_at IS NULL
             AND NOT EXISTS (SELECT FROM jobs j WHERE j.system_id = s.id AND j.state = 'waiting')
             AND $2 > (SELECT count(*) FROM system_updates l
                           JOIN systems o ON o.id = l.system_id
                           JOIN machines n ON n.system_id = o.id
                       WHERE o.owner_id = s.owner_id AND n.platform_id = m.platform_id
                           AND l.lost_at IS NOT NULL)
         ORDER BY random()",
    )
    .bind(connected)
    .bind(super::MOST_LOST_OF_ONE)
    .fetch_all(&state.pool)
    .await
    .context("cannot look for systems to update")?;
    Ok(rows.into_iter().filter(Row::has_something_to_do).collect())
}

/// The last turn of a system that was put off `since`. One that its owner was `told` of stays
/// that one, whatever they do with their window. Without that they have a day, as after the
/// system was off for long: it would end their terminals right after they have come back.
pub async fn last_turn(
    db: &PgPool,
    rule: &Rule,
    since: DateTime<Utc>,
    told: Option<Turn>,
    now: DateTime<Utc>,
) -> Result<Turn> {
    if let Some(turn) = told.filter(|turn| turn.ends_at > now) {
        return Ok(turn);
    }
    let was_told = told.is_some_and(|turn| now - turn.ends_at < TOLD_FOR);
    let not_before = (!was_told).then(|| now + TOLD);
    window::last_turn(db, rule, since, now, not_before).await
}

/// From now on the owner is told of it.
async fn tells(db: &PgPool, system: SystemId, turn: Turn) -> Result<()> {
    sqlx::query(
        "UPDATE system_updates SET last_turn_from = $2, last_turn_until = $3
         WHERE system_id = $1 AND put_off_since IS NOT NULL",
    )
    .bind(system)
    .bind(turn.starts_at)
    .bind(turn.ends_at)
    .execute(db)
    .await
    .context("cannot save the last turn of a system")?;
    Ok(())
}

/// The turn of this system that is open now, unless it was tried in it. `open` has those of
/// the windows of each owner.
async fn turn(
    db: &PgPool,
    rule: &Rule,
    row: Row,
    open: &mut HashMap<Uuid, Option<Turn>>,
) -> Result<Option<Due>> {
    let now = row.now;
    let last = match row.put_off_since {
        Some(since) => {
            let told = Turn::of(row.last_turn_from, row.last_turn_until);
            let last = last_turn(db, rule, since, told, now).await?;
            if told != Some(last) && last.starts_at - now <= SOON {
                tells(db, row.system, last).await?;
            }
            Some(last)
        }
        None => None,
    };
    let last = last.filter(|turn| turn.starts_at <= now);
    let own = match open.get(&row.owner) {
        Some(turn) => *turn,
        None => {
            let soon = now + TimeDelta::microseconds(1);
            let turns = window::turns(db, &rule.windows, now, soon).await?;
            let turn = turns.into_iter().next();
            open.insert(row.owner, turn);
            turn
        }
    };
    let is_last = last.is_some();
    let turn = last.or(own);
    let is_new = |turn: &Turn| row.tried_at.is_none_or(|at| at < turn.starts_at);
    Ok(turn
        .filter(|turn| turn.ends_at > now && is_new(turn))
        .map(|turn| Due { row, turn, is_last }))
}

/// How many are updated on each platform now for this reason, by the word of [`Why`].
pub(super) async fn taken(db: &PgPool, of: &str) -> Result<HashMap<Uuid, i64>> {
    let taken: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT m.platform_id, count(*) FROM jobs j JOIN machines m ON m.system_id = j.system_id
         WHERE j.kind = 'update' AND j.state = 'waiting' AND j.data -> 'why' ->> 'of' = $1
         GROUP BY m.platform_id",
    )
    .bind(of)
    .fetch_all(db)
    .await
    .context("cannot count the updates of each platform")?;
    Ok(taken.into_iter().collect())
}

/// Says whether it has begun. If somebody was faster, the next look sees what is left.
pub(super) async fn begin(
    state: &AppState,
    system: SystemId,
    owner: Uuid,
    why: Why,
) -> Result<bool> {
    let context = "cannot begin an update";
    let mut tx = state.pool.begin().await.context(context)?;
    let found: Option<System> =
        sqlx::query_as("SELECT id, owner_id, name FROM systems WHERE id = $1")
            .bind(system)
            .fetch_optional(&mut *tx)
            .await
            .context(context)?;
    let Some(system) = found.filter(|system| system.owner_id == owner) else {
        return Ok(false);
    };
    match ask_update(&mut tx, &system, why, reconcile::service()).await {
        Ok(_) => {}
        Err(ApiError::Internal(cause)) => return Err(cause),
        Err(_) => return Ok(false),
    }
    sqlx::query("UPDATE system_updates SET no_turn_at = NULL WHERE system_id = $1")
        .bind(system.id)
        .execute(&mut *tx)
        .await
        .context(context)?;
    tx.commit().await.context(context)?;
    state.wake_jobs.notify_one();
    Ok(true)
}
