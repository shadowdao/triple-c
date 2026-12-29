//! Asks each system that runs, once a day, whether there are updates, and downloads them,
//! also in the hour before its window. Nobody notices any of it: nothing is installed,
//! nothing is started, there is no job that would be in somebody's way, and it is no use of
//! the system.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use futures_util::StreamExt;
use sqlx::types::Json;
use tokio::task::JoinSet;
use tokio::time::{sleep, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::facts::{Facts, Outcome, Said};
use super::send::{self, NotAsked, Verb};
use super::{emergency, rules, window, Failure};
use crate::agent::AgentClient;
use crate::jobs;
use crate::systems::SystemId;
use crate::AppState;

/// How many are asked together. They also download together.
const AT_ONCE: usize = 4;
const DAY: TimeDelta = TimeDelta::days(1);
/// After a look for another reason, how long the one of the day can wait.
const RECENTLY: TimeDelta = TimeDelta::hours(12);
/// How long before a window all is downloaded.
const BEFORE: TimeDelta = TimeDelta::hours(1);
/// How long a system that gave no answer is left alone.
const TRY_AGAIN: TimeDelta = TimeDelta::minutes(30);

/// When a system was looked at in vain.
#[derive(Default)]
pub struct Looks(Mutex<HashMap<SystemId, DateTime<Utc>>>);

impl Looks {
    fn note(&self, system: SystemId, now: DateTime<Utc>) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, at| now - *at < DAY);
        all.insert(system, now);
    }

    fn was_lately(&self, system: SystemId, now: DateTime<Utc>) -> bool {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.get(&system).is_some_and(|at| now - *at < TRY_AGAIN)
    }
}

/// A system that is to be looked at now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due {
    pub system: SystemId,
    /// Its window begins soon, so all is downloaded, however fresh the lists are.
    pub is_for_window: bool,
    /// An emergency is to come, or goes on, and nothing was downloaded since it was declared.
    pub is_for_emergency: bool,
    /// By the database's clock.
    now: DateTime<Utc>,
}

/// Looks for systems that are due every minute, until `stopping`. It can be dropped at any
/// time.
pub async fn run(state: AppState, stopping: CancellationToken) {
    let mut running = JoinSet::new();
    let mut here = HashSet::new();
    loop {
        let room = AT_ONCE.saturating_sub(running.len());
        if room > 0 {
            match due(&state).await {
                Ok(due) => {
                    let new = due.into_iter().filter(|due| !here.contains(&due.system));
                    for due in new.take(room).collect::<Vec<_>>() {
                        here.insert(due.system);
                        let state = state.clone();
                        running.spawn(async move {
                            look(&state, due).await;
                            due.system
                        });
                    }
                }
                Err(error) => tracing::error!("{error:#}"),
            }
        }
        tokio::select! {
            () = stopping.cancelled() => return,
            Some(ended) = running.join_next() => match ended {
                Ok(system) => drop(here.remove(&system)),
                Err(_) => {
                    tracing::error!("looking for updates panicked");
                    // Which one it was is not known. The others may be asked twice.
                    here.clear();
                }
            },
            () = sleep(state.update_timing.every) => {}
        }
    }
}

/// Looks at all that are due now, and waits for that.
pub async fn once(state: &AppState) -> Result<()> {
    let due = due(state).await?;
    let each = futures_util::stream::iter(due);
    each.for_each_concurrent(AT_ONCE, |due| look(state, due))
        .await;
    Ok(())
}

/// The minute of the day at which a system is looked at. It follows from its id, so they
/// are spread over the day, and each keeps its own.
fn minute(system: SystemId) -> i64 {
    i64::from(system.0.as_fields().0 % (24 * 60))
}

/// Whether the look of the day is still to come. One whose minute passed while it was off
/// is looked at once it is there again.
fn is_due(system: SystemId, checked_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    let Some(checked_at) = checked_at else {
        return true;
    };
    let today = now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc();
    let mut last = today + TimeDelta::minutes(minute(system));
    if last > now {
        last -= DAY;
    }
    // One of the future was written by a clock that was wrong.
    checked_at > now || checked_at < last && now - checked_at >= RECENTLY
}

#[derive(sqlx::FromRow)]
struct Row {
    system: SystemId,
    owner: Uuid,
    facts: Option<Json<Facts>>,
    checked_at: Option<DateTime<Utc>>,
    /// The update at its last start failed, and is downloaded anew then.
    try_again_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
}

/// The connected systems that are to be looked at, those with a window first. A system that
/// somebody enrolled by hand is not ours to ask, and one with a job is busy.
pub async fn due(state: &AppState) -> Result<Vec<Due>> {
    let connected = state.hub.connected();
    let connected: Vec<Uuid> = connected.iter().map(|one| one.system.0).collect();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.id AS system, s.owner_id AS owner, u.facts, u.checked_at, u.try_again_at,
                clock_timestamp() AS now
         FROM systems s JOIN machines m ON m.system_id = s.id JOIN users o ON o.id = s.owner_id
             -- What this service does not update it does not ask either.
             JOIN platforms p ON p.id = m.platform_id AND p.kind = 'proxmox'
             LEFT JOIN system_updates u ON u.system_id = s.id
         WHERE s.id = ANY($1) AND m.data_ready AND m.failure IS NULL
             AND NOT m.restore_unfinished AND NOT o.blocked
             AND NOT EXISTS (SELECT FROM jobs j WHERE j.system_id = s.id AND j.state = 'waiting')
         ORDER BY u.checked_at NULLS FIRST, s.id",
    )
    .bind(connected)
    .fetch_all(&state.pool)
    .await
    .context("cannot look for systems to ask about updates")?;
    let owners: HashSet<Uuid> = rows.iter().map(|row| row.owner).collect();
    let owners: Vec<Uuid> = owners.into_iter().collect();
    let mut next = HashMap::new();
    if let Some(now) = rows.iter().map(|row| row.now).max() {
        for (owner, rule) in rules::of(&state.pool, &owners).await? {
            let turns = window::turns(&state.pool, &rule.windows, now, now + BEFORE).await;
            match turns {
                Ok(turns) => drop(next.insert(owner, turns.first().map(|turn| turn.starts_at))),
                // One window that cannot be used is in nobody else's way.
                Err(error) => tracing::error!("{error:#}"),
            }
        }
    }
    let systems: Vec<SystemId> = rows.iter().map(|row| row.system).collect();
    let declared = emergency::declared(&state.pool, &systems).await?;
    let mut due = Vec::new();
    for row in rows {
        if state.looks.was_lately(row.system, row.now) {
            continue;
        }
        let prepared_at = row.facts.and_then(|facts| facts.prepared_at);
        let is_for_window = next
            .get(&row.owner)
            .copied()
            .flatten()
            .is_some_and(|starts| prepared_at.is_none_or(|at| at < starts - BEFORE));
        let is_for_emergency = declared
            .get(&row.system)
            .is_some_and(|declared| prepared_at.is_none_or(|at| at < *declared));
        let is_again = row.try_again_at.is_some_and(|at| at <= row.now);
        let is_for_window = is_for_window || is_again;
        if is_for_emergency || is_for_window || is_due(row.system, row.checked_at, row.now) {
            due.push(Due {
                system: row.system,
                is_for_window,
                is_for_emergency,
                now: row.now,
            });
        }
    }
    due.sort_by_key(|due| (!due.is_for_emergency, !due.is_for_window));
    Ok(due)
}

/// Without an answer, what is known stays, and is tried again later.
async fn look(state: &AppState, due: Due) {
    let system = due.system;
    let looked = asks(state, due).await;
    if !matches!(looked, Ok(None) | Err(Ended::Busy)) {
        state.looks.note(system, due.now);
    }
    if !matches!(looked, Err(Ended::Busy)) {
        let is_there = matches!(looked, Ok(None));
        if let Err(error) = tried_again(state, system, is_there).await {
            tracing::error!("{error:#}");
        }
    }
    match looked {
        Ok(_) => {}
        Err(Ended::Not(NotAsked::NoDocker)) => {
            let failure = Failure::NoDocker;
            if let Err(error) = super::save_failure(&state.pool, system, failure).await {
                tracing::error!("{error:#}");
            }
        }
        Err(Ended::Not(why)) => tracing::debug!("system {}: {why:?}", system.0),
        Err(Ended::Busy) => {}
        Err(Ended::Here(error)) => tracing::error!("{error:#}"),
    }
}

/// After an update at a start that failed: what it could not get is there now, or is asked
/// for again in an hour.
async fn tried_again(state: &AppState, system: SystemId, is_there: bool) -> Result<()> {
    sqlx::query(
        "UPDATE system_updates SET
             try_again_at = CASE WHEN NOT $2 THEN clock_timestamp() + make_interval(secs => $3) END,
             failure = CASE WHEN $2 AND failure = ANY($4) THEN NULL ELSE failure END,
             failed_at = CASE WHEN $2 AND failure = ANY($4) THEN NULL ELSE failed_at END
         WHERE system_id = $1 AND try_again_at <= clock_timestamp()",
    )
    .bind(system)
    .bind(is_there)
    .bind(super::door::TRY_AGAIN.num_seconds() as f64)
    .bind(vec!["no_network", "no_answer", "not_begun", "locked"])
    .execute(&state.pool)
    .await
    .context("cannot save that updates were downloaded again")?;
    Ok(())
}

/// Why a look ended before its end.
enum Ended {
    Not(NotAsked),
    /// Somebody does something else with the system now, so nothing of this is certain.
    Busy,
    Here(anyhow::Error),
}

impl From<NotAsked> for Ended {
    fn from(why: NotAsked) -> Ended {
        Ended::Not(why)
    }
}

impl From<anyhow::Error> for Ended {
    fn from(error: anyhow::Error) -> Ended {
        Ended::Here(error)
    }
}

/// Says why it could not download all, if so.
async fn asks(state: &AppState, due: Due) -> Result<Option<Outcome>, Ended> {
    let agent = state.hub.agent_behind(due.system);
    let agent = agent.map_err(|_| NotAsked::NotConnected)?;
    let said = until_it_answers(state, &agent, Verb::Check).await?;
    save(state, due, &said).await?;
    let now = Utc::now();
    let is_wanted = due.is_for_window || due.is_for_emergency;
    if !is_wanted && Facts::of(&said, now).are_lists_fresh(now) {
        return Ok(None);
    }
    let verb = match due.is_for_emergency {
        true => Verb::PrepareAnew,
        false => Verb::Prepare,
    };
    let mut said = until_it_answers(state, &agent, verb).await?;
    let begun = Instant::now();
    while said.preparing && begun.elapsed() < state.update_timing.prepare {
        sleep(state.update_timing.again).await;
        said = until_it_answers(state, &agent, Verb::State).await?;
    }
    let said = until_it_answers(state, &agent, Verb::Check).await?;
    save(state, due, &said).await?;
    Ok(said.prepare_failed)
}

async fn save(state: &AppState, due: Due, said: &Said) -> Result<(), Ended> {
    if jobs::was_busy(&state.pool, due.system, due.now).await? {
        return Err(Ended::Busy);
    }
    Ok(super::save(&state.pool, due.system, said, true).await?)
}

/// Docker may be starting anew, or systemd: whatever is no answer is asked again.
async fn until_it_answers(
    state: &AppState,
    agent: &AgentClient,
    verb: Verb,
) -> Result<Said, NotAsked> {
    let begun = Instant::now();
    loop {
        match send::ask(agent, verb).await {
            Err(NotAsked::NoAnswer) if begun.elapsed() < state.update_timing.answer => {
                sleep(state.update_timing.again).await;
            }
            answered => return answered,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        format!("2030-01-02T{text}Z").parse().unwrap()
    }

    /// Its minute is 01:00.
    fn system() -> SystemId {
        SystemId(Uuid::from_fields(60 + 24 * 60, 0, 0, &[0; 8]))
    }

    #[test]
    fn each_system_is_looked_at_once_a_day() {
        let due = |checked: &str, now: &str| is_due(system(), Some(at(checked)), at(now));
        assert!(is_due(system(), None, at("00:00:00")));
        assert!(!due("01:00:30", "23:59:00"));
        assert!(!is_due(
            system(),
            Some(at("01:00:30") - DAY),
            at("00:59:00")
        ));
        assert!(is_due(system(), Some(at("01:00:30") - DAY), at("01:00:00")));
        // One that was off then.
        assert!(is_due(system(), Some(at("01:00:30") - DAY), at("17:00:00")));
        // Somebody has asked for it just now.
        assert!(!due("00:50:00", "01:00:00"));
        assert!(due("00:50:00", "12:50:00"));
        // The clock was wrong once.
        assert!(is_due(system(), Some(at("02:00:00") + DAY), at("01:30:00")));
    }

    #[test]
    fn they_are_spread_over_the_day() {
        let mut hours = [0; 24];
        for _ in 0..2400 {
            hours[minute(SystemId(Uuid::new_v4())) as usize / 60] += 1;
        }
        // 100 each, give or take. Below 30 it would be bad luck of a kind that nobody sees.
        assert!(hours.iter().all(|count| *count > 30), "{hours:?}");
    }
}
