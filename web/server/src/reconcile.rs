//! Keeps what the database says of machines true: once a minute it asks each
//! platform what it has. It also stops the systems of blocked users.
//!
//! It changes nothing at Proxmox, and **removes nothing anywhere**: a machine
//! that is gone keeps its row, and a guest that nobody here knows is only shown
//! to admins.
//!
//! A look takes a while, and jobs go on meanwhile. So whatever it finds is saved
//! only for a system that has had no job since before the look began.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::activity::{self, Actor, Entry, Outcome};
use crate::error::ApiError;
use crate::jobs::{self, JobKind};
use crate::machines::{self, power, Machine, Power};
use crate::platforms::{self, Platform};
use crate::proxmox::{self, Listed, Number, Proxmox, PveError};
use crate::systems::{self, System};
use crate::{users, AppState};

const EVERY: Duration = Duration::from_secs(60);
/// How long a system that could not be stopped for a blocked user is left
/// before that is tried again.
const TRY_AGAIN: Duration = Duration::from_secs(10 * 60);

/// What the last look at a platform found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Seen {
    /// Since when it has not answered, or not as it should; `None` if it did.
    pub unreachable_since: Option<DateTime<Utc>>,
    /// As they were when it answered last.
    pub unknown_guests: Vec<Unknown>,
}

/// A guest that carries this installation's tag, and that no system here has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unknown {
    pub vmid: u32,
    pub name: Option<String>,
}

/// The last look at each platform, since the service was started.
#[derive(Default)]
pub struct Results(Mutex<HashMap<Uuid, Seen>>);

impl Results {
    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Seen>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Nothing is known of a platform that was not looked at yet.
    pub fn of(&self, platform: Uuid) -> Seen {
        self.lock().get(&platform).cloned().unwrap_or_default()
    }
}

/// Looks at everything at once, then every minute and whenever
/// `AppState::wake_reconcile` is told, until `stopping`. It can be dropped at
/// any time.
pub async fn run(state: AppState, stopping: CancellationToken) {
    let work = async {
        loop {
            once(&state).await;
            tokio::select! {
                () = tokio::time::sleep(EVERY) => {}
                () = state.wake_reconcile.notified() => {}
            }
        }
    };
    tokio::select! {
        () = stopping.cancelled() => {}
        () = work => {}
    }
}

/// One look at everything. What fails is logged, and looked at the next time.
pub async fn once(state: &AppState) {
    // First, so that a platform that does not answer holds nobody up.
    logged(stop_blocked(state).await);
    match platforms::list(&state.pool).await {
        Ok(platforms) => {
            let known: HashSet<Uuid> = platforms.iter().map(|platform| platform.id).collect();
            state.seen.lock().retain(|id, _| known.contains(id));
            join_all(platforms.iter().map(|platform| look(state, platform))).await;
        }
        Err(error) => tracing::error!("{error:#}"),
    }
    // Once more, for those that were only now seen to run.
    logged(stop_blocked(state).await);
}

fn logged(done: Result<()>) {
    if let Err(error) = done {
        tracing::error!("{error:#}");
    }
}

/// Why a platform could not be looked at.
enum Failed {
    Proxmox(PveError),
    Here(anyhow::Error),
}

impl From<PveError> for Failed {
    fn from(error: PveError) -> Failed {
        Failed::Proxmox(error)
    }
}

impl From<anyhow::Error> for Failed {
    fn from(error: anyhow::Error) -> Failed {
        Failed::Here(error)
    }
}

async fn look(state: &AppState, platform: &Platform) {
    let looked = match platforms::client(state, platform) {
        Ok(proxmox) => look_with(state, platform, &proxmox).await,
        Err(ApiError::Internal(cause)) => Err(cause.into()),
        Err(error) => Err(anyhow::anyhow!("{error:?}").into()),
    };
    match looked {
        Ok(unknown_guests) => {
            let seen = Seen {
                unreachable_since: None,
                unknown_guests,
            };
            let before = state.seen.lock().insert(platform.id, seen);
            if before.is_some_and(|before| before.unreachable_since.is_some()) {
                tracing::info!("platform {:?} answers again", platform.name);
            }
        }
        Err(Failed::Proxmox(error)) => {
            let mut all = state.seen.lock();
            let seen = all.entry(platform.id).or_default();
            // Once, not every minute.
            if seen.unreachable_since.is_none() {
                tracing::warn!("platform {:?} cannot be looked at: {error}", platform.name);
                seen.unreachable_since = Some(Utc::now());
            }
        }
        Err(Failed::Here(error)) => {
            tracing::error!("cannot look at platform {:?}: {error:#}", platform.name);
        }
    }
}

/// Saves what the platform's machines do, and returns the guests that nobody
/// knows. If Proxmox fails on the way, what is saved by then is true all the
/// same.
async fn look_with(
    state: &AppState,
    platform: &Platform,
    proxmox: &Proxmox,
) -> Result<Vec<Unknown>, Failed> {
    let pool = &state.pool;
    let begun: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(pool)
        .await
        .context("cannot ask for the time")?;
    // A system can go while its guest is listed still, and may come after this:
    // so a guest is unknown only if no system had it before or has it after.
    let before = machines::on_platform(pool, platform.id).await?;
    let guests = proxmox.guests().await?;
    let machines = machines::on_platform(pool, platform.id).await?;
    for machine in &machines {
        // What changes from now on is looked at the next time.
        if jobs::was_busy(pool, machine.system, begun).await? {
            continue;
        }
        if let Some(power) = power_of(state, proxmox, machine, &guests).await? {
            save(pool, machine, power, begun).await?;
        }
    }
    let known: HashSet<u32> = before.iter().chain(&machines).filter_map(vmid).collect();
    let mark = proxmox::installation_tag(state.installation);
    let unknown = guests
        .into_iter()
        .filter(|guest| guest.tags.contains(&mark) && !known.contains(&guest.vmid.get()));
    Ok(unknown
        .map(|guest| Unknown {
            vmid: guest.vmid.get(),
            name: guest.name,
        })
        .collect())
}

fn vmid(machine: &Machine) -> Option<u32> {
    machine.vmid.map(|vmid| vmid.get())
}

/// What the machine does, if that is certain and not in its row yet.
async fn power_of(
    state: &AppState,
    proxmox: &Proxmox,
    machine: &Machine,
    guests: &[Listed],
) -> Result<Option<Power>, PveError> {
    let Some(vmid) = machine.vmid else {
        return Ok(None);
    };
    let Some(guest) = guests.iter().find(|guest| guest.vmid == vmid) else {
        if is_saved(machine, Power::Missing) {
            return Ok(None);
        }
        // Somebody may have taken it out of the pool only: then it may run
        // still, and nothing is known of it.
        let is_gone = proxmox.number(vmid).await? != Number::Taken;
        return Ok(is_gone.then_some(Power::Missing));
    };
    let marks = proxmox::tags(state.installation, machine.system);
    let is_ours = marks.iter().all(|tag| guest.tags.contains(tag));
    // What a failed creation left may not have its tags. Another guest that has
    // the number tells nothing about the machine.
    let may_be_ours = !machine.data_ready && !guest.tags.iter().any(|tag| proxmox::is_mark(tag));
    if guest.is_container || !(is_ours || may_be_ours) {
        return Ok(None);
    }
    if read(guest.power).is_none_or(|power| is_saved(machine, power)) {
        return Ok(None);
    }
    // The list is some seconds old, and may be from before a job that has ended.
    let now = read(proxmox.power(&guest.node, vmid).await?);
    Ok(now.filter(|power| !is_saved(machine, *power)))
}

fn read(power: proxmox::Power) -> Option<Power> {
    match power {
        proxmox::Power::Running => Some(Power::Running),
        proxmox::Power::Stopped => Some(Power::Stopped),
        proxmox::Power::Unknown => None,
    }
}

/// Whether the row says all of it already.
fn is_saved(machine: &Machine, power: Power) -> bool {
    machine.power == Some(power) && machine.wanted == power::wanted(machine.data_ready, power)
}

/// Unless the system had a job since `begun`, or is gone.
async fn save(pool: &PgPool, machine: &Machine, power: Power, begun: DateTime<Utc>) -> Result<()> {
    let mut tx = pool.begin().await.context("cannot save a machine")?;
    // Jobs lock it too, before they save what they did.
    systems::lock(&mut tx, machine.system).await?;
    if jobs::was_busy(&mut *tx, machine.system, begun).await? {
        return Ok(());
    }
    power::save(&mut tx, machine.system, power).await?;
    tx.commit().await.context("cannot save a machine")
}

/// Asks for a stop of every system of a blocked user that runs. The data stays,
/// and nothing starts by itself when the user is let in again.
async fn stop_blocked(state: &AppState) -> Result<()> {
    let running: Vec<System> = sqlx::query_as(
        "SELECT s.id, s.owner_id, s.name
         FROM systems s
         JOIN users u ON u.id = s.owner_id
         JOIN machines m ON m.system_id = s.id
         WHERE u.blocked AND m.vmid IS NOT NULL
             AND (m.wanted = 'running' OR m.power = 'running')
             AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.system_id = s.id
                 AND (j.state = 'waiting' OR j.state = 'failed' AND j.kind = 'stop'
                     AND j.finished_at > now() - make_interval(secs => $1)))",
    )
    .bind(TRY_AGAIN.as_secs_f64())
    .fetch_all(&state.pool)
    .await
    .context("cannot look for systems of blocked users")?;
    for system in running {
        match stop(state, &system).await {
            Ok(()) => {}
            // Somebody else has begun something: the next time, then.
            Err(ApiError::Conflict(_)) => {}
            Err(ApiError::Internal(cause)) => return Err(cause),
            Err(error) => anyhow::bail!("cannot stop a system: {error:?}"),
        }
    }
    Ok(())
}

async fn stop(state: &AppState, system: &System) -> Result<(), ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot stop a system")?;
    let owner = users::lock_rows(&mut tx, &[system.owner_id]).await?;
    if !owner.iter().any(|owner| owner.blocked) {
        return Ok(());
    }
    systems::lock(&mut tx, system.id).await?;
    let actor = Actor {
        id: None,
        label: "the service".into(),
        address: None,
    };
    request_stop(
        &mut tx,
        system,
        actor,
        json!({ "reason": "its owner is blocked" }),
    )
    .await?;
    tx.commit().await.context("cannot stop a system")?;
    state.wake_jobs.notify_one();
    Ok(())
}

/// Adds the job and its entry. The caller has locked the system.
pub(crate) async fn request_stop(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    system: &System,
    actor: Actor,
    detail: serde_json::Value,
) -> Result<(), ApiError> {
    jobs::enqueue(tx, system.id, JobKind::Stop, json!({}), actor.clone()).await?;
    let entry = Entry {
        actor,
        action: "stop_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail,
    };
    Ok(activity::record(tx, entry).await?)
}
