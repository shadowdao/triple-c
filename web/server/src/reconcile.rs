//! Keeps what the database says of machines true: once a minute it asks each
//! platform what it has. It also stops the systems of blocked users.
//!
//! It changes nothing at Proxmox or AWS, and **removes nothing anywhere**: a machine
//! that is gone keeps its row, and a guest that nobody here knows is only shown
//! to admins.
//!
//! A look takes a while, and jobs go on meanwhile. So whatever it finds is saved
//! only for a system that has had no job since before the look began.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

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
use crate::machines::{power, set_up, update, Machine, Power};
use crate::platforms::{self, OfKind, Platform};
use crate::proxmox::NodeName;
use crate::systems::{self, System};
use crate::{users, AppState};

mod aws;
mod proxmox;

const EVERY: Duration = Duration::from_secs(60);
/// How old a look may be to say that Proxmox is out of reach. The next one can
/// take longer than [`EVERY`], since all platforms are looked at together.
const LATELY: Duration = Duration::from_secs(3 * 60);
/// How long a system that could not be stopped for a blocked user is left
/// before that is tried again. Twice as long after each time that it fails
/// again, up to a day: each time leaves two entries in the activity log.
const TRY_AGAIN: Duration = Duration::from_secs(10 * 60);
const TRY_AGAIN_MOST: Duration = Duration::from_secs(24 * 60 * 60);

/// What the last look at a platform found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Seen {
    /// Since when it has not answered, or not as it should; `None` if it did.
    pub unreachable_since: Option<DateTime<Utc>>,
    /// As they were when it answered last.
    pub unknown_guests: Vec<Unknown>,
    /// The same for machines that nothing is known of: their VMIDs are taken,
    /// but the token does not see by what. It may have lost its rights, or
    /// somebody took the VM out of the pool.
    pub out_of_sight: Vec<OutOfSight>,
    /// And for those whose VM does not have all of its tags any more. The service
    /// does nothing to one that it cannot recognise.
    pub without_tags: Vec<OutOfSight>,
    /// The platform's node, if only that is out of reach: the rest of its
    /// cluster still answers.
    pub unreachable_node: Option<NodeName>,
    /// What runs or is off at AWS with this installation's tag, and no system has.
    pub unknown_instances: Vec<UnknownInstance>,
    /// Machines that AWS does not show. They may be gone.
    pub unseen_instances: Vec<UnseenInstance>,
    /// Machines that AWS shows without all of their tags.
    pub untagged_instances: Vec<UnseenInstance>,
    /// By system, what [`aws`] remembers from one look to the next.
    #[serde(skip)]
    unseen: HashMap<Uuid, Unseen>,
    /// Since when, and until which look, Proxmox or the platform's node gave no
    /// answer at all to a question that is not about one guest.
    #[serde(skip)]
    away: Option<(Instant, Instant)>,
}

/// A guest that no system here has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unknown {
    pub vmid: u32,
    pub name: Option<String>,
    /// Whether it carries this installation's tag. If not, it carries nobody's,
    /// and has one of the platform's VMIDs in its pool: a creation that failed
    /// may have left it, or it is somebody else's.
    pub marked: bool,
    /// Why it is listed though it has a system's tags. It may well be a copy that
    /// somebody wants.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutOfSight {
    pub system: Uuid,
    pub vmid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnknownInstance {
    pub instance: String,
    pub name: Option<String>,
    pub is_running: bool,
    /// If it is known what it was made for.
    #[serde(flatten)]
    pub why: Option<Why>,
}

/// Why nobody here has an instance that was made for a system that is here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Why {
    pub system: Uuid,
    pub reason: &'static str,
    /// Whether deleting that system ends it.
    pub ends_with_it: bool,
}

/// How many looks in a row must not find a machine at AWS before it counts as gone.
pub(crate) const LOOKS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnseenInstance {
    pub system: Uuid,
    pub instance: String,
}

/// For how long AWS has not shown a machine. A restart of the service forgets it, and then it
/// takes longer until the machine counts as gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unseen {
    since: Instant,
    looks: u32,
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

    /// How long Proxmox, or the platform's node, has been out of reach at `now`:
    /// from the first look that found it so to the last one. Nothing if that is
    /// too long ago to say anything. A refusal is an answer, and so is one that
    /// makes no sense. If it answered only between two looks, nobody knows.
    pub fn away(&self, platform: Uuid, now: Instant) -> Duration {
        let away = self.lock().get(&platform).and_then(|seen| seen.away);
        let away = away.filter(|(_, until)| now.saturating_duration_since(*until) < LATELY);
        away.map_or(Duration::ZERO, |(since, until)| until - since)
    }
}

/// Looks at everything at once, then every minute and whenever
/// `AppState::wake_reconcile` is told, until `stopping`. It can be dropped at
/// any time.
pub async fn run(state: AppState, stopping: CancellationToken) {
    let looks = async {
        loop {
            once(&state).await;
            tokio::select! {
                () = tokio::time::sleep(EVERY) => {}
                () = state.wake_reconcile.notified() => {}
            }
        }
    };
    // On its own, so that a platform that is slow to answer holds nobody up.
    let stops = async {
        loop {
            logged(stop_blocked(&state).await);
            tokio::select! {
                () = tokio::time::sleep(EVERY) => {}
                () = state.wake_stops.notified() => {}
            }
        }
    };
    tokio::select! {
        () = stopping.cancelled() => {}
        ((), ()) = async { tokio::join!(looks, stops) } => {}
    }
}

/// One look at everything. What fails is logged, and looked at the next time.
pub async fn once(state: &AppState) {
    match platforms::list(&state.pool).await {
        Ok(platforms) => {
            let known: HashSet<Uuid> = platforms.iter().map(|platform| platform.id).collect();
            state.seen.lock().retain(|id, _| known.contains(id));
            join_all(platforms.iter().map(|platform| look(state, platform))).await;
        }
        Err(error) => tracing::error!("{error:#}"),
    }
    // Some were only now seen to run.
    logged(stop_blocked(state).await);
}

async fn look(state: &AppState, platform: &Platform) {
    match platform.of_kind() {
        OfKind::Proxmox(platform) => proxmox::look(state, &platform).await,
        OfKind::Aws(platform) => aws::look(state, &platform).await,
    }
}

fn logged(done: Result<()>) {
    if let Err(error) = done {
        tracing::error!("{error:#}");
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
         -- The stops that failed since anything went well, or the owner was last
         -- let in.
         CROSS JOIN LATERAL (
             SELECT count(*) AS count, max(j.finished_at) AS last FROM jobs j
             WHERE j.system_id = s.id AND j.kind = 'stop' AND j.state = 'failed'
                 AND j.finished_at > greatest('-infinity',
                     (SELECT max(d.finished_at) FROM jobs d
                      WHERE d.system_id = s.id AND d.state = 'done'),
                     (SELECT max(a.at) FROM activity a
                      WHERE a.action = 'unblock' AND a.target_id = u.id
                          AND a.at > now() - make_interval(secs => $2)))
         ) failed
         WHERE u.blocked AND (m.vmid IS NOT NULL OR m.instance_id IS NOT NULL)
             AND (m.wanted = 'running' OR m.power = 'running')
             -- A set-up is no reason to wait: see `set_up::is_for`.
             AND NOT EXISTS (SELECT 1 FROM jobs j
                 WHERE j.system_id = s.id AND j.state = 'waiting'
                     AND j.kind <> 'setup' AND j.step <> $3
                     -- Whoever is blocked could make one last for hours, also the first one.
                     AND j.kind <> 'update'
                     AND j.data ->> 'updates_first' IS DISTINCT FROM 'true')
             AND (failed.count = 0 OR failed.last <= now() - make_interval(secs =>
                 least($1 * 2::float8 ^ least(failed.count - 1, 30), $2)))",
    )
    .bind(TRY_AGAIN.as_secs_f64())
    .bind(TRY_AGAIN_MOST.as_secs_f64())
    .bind(set_up::SET_UP)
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

/// Who asks for these stops. No user is called that: they have addresses.
const SERVICE: &str = "the service";

/// Whoever does what nobody asked for.
pub(crate) fn service() -> Actor {
    Actor {
        id: None,
        label: SERVICE.into(),
        address: None,
        token_of: None,
    }
}

pub(crate) fn is_service(actor: &Actor) -> bool {
    actor.id.is_none() && actor.label == SERVICE
}

async fn stop(state: &AppState, system: &System) -> Result<(), ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot stop a system")?;
    let owner = users::lock_rows(&mut tx, &[system.owner_id]).await?;
    if !owner.iter().any(|owner| owner.blocked) {
        return Ok(());
    }
    systems::lock(&mut tx, system.id).await?;
    request_stop(
        &mut tx,
        system,
        service(),
        json!({ "reason": "its owner is blocked" }),
        true,
    )
    .await?;
    tx.commit().await.context("cannot stop a system")?;
    state.wake_jobs.notify_one();
    Ok(())
}

/// Adds the job and its entry, ahead of a set-up that waits, and also of an update if
/// `even_if_updating`. The caller has locked the system.
pub(crate) async fn request_stop(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    system: &System,
    actor: Actor,
    mut detail: serde_json::Value,
    even_if_updating: bool,
) -> Result<(), ApiError> {
    set_up::go_ahead(tx, system.id).await?;
    let wait = match even_if_updating {
        true => update::interrupt(tx, system.id, "the system is stopped").await?,
        false => None,
    };
    let job = jobs::enqueue(tx, system.id, JobKind::Stop, json!({}), actor.clone()).await?;
    if let Some(wait) = wait {
        jobs::not_before(tx, job, wait).await?;
        detail["update_interrupted"] = true.into();
    }
    let entry = Entry {
        actor,
        action: "stop_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail,
    };
    Ok(activity::record(tx, entry).await?)
}
