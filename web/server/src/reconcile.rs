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
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::activity::{self, Actor, Entry, Outcome};
use crate::error::ApiError;
use crate::jobs::{self, JobKind};
use crate::machines::{self, power, set_up, update, Machine, Power};
use crate::platforms::{self, Platform};
use crate::proxmox::{self, Listed, NodeName, Number, Proxmox, PveError, Vmid};
use crate::systems::{self, System, SystemId};
use crate::{users, AppState};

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

fn logged(done: Result<()>) {
    if let Err(error) = done {
        tracing::error!("{error:#}");
    }
}

/// Why a platform could not be looked at.
enum Failed {
    /// It did not even answer.
    Away(PveError),
    /// It did, but the platform's node does not.
    NodeAway(PveError),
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
        Ok(seen) => {
            let before = state.seen.lock().insert(platform.id, seen);
            if before.is_some_and(|before| before.unreachable_since.is_some()) {
                tracing::info!("platform {:?} answers again", platform.name);
            }
        }
        Err(Failed::Here(error)) => {
            tracing::error!("cannot look at platform {:?}: {error:#}", platform.name);
        }
        Err(failed @ (Failed::Away(error) | Failed::NodeAway(error) | Failed::Proxmox(error))) => {
            let mut all = state.seen.lock();
            let seen = all.entry(platform.id).or_default();
            let now = Instant::now();
            let since = seen.away.map_or(now, |(since, _)| since);
            seen.away = (!matches!(failed, Failed::Proxmox(_))).then_some((since, now));
            let node = matches!(failed, Failed::NodeAway(_)).then(|| platform.node.clone());
            let is_other = seen.unreachable_node != node;
            seen.unreachable_node = node;
            // Once, not every minute.
            if seen.unreachable_since.is_none() || is_other {
                let what = match &seen.unreachable_node {
                    Some(node) => format!("node {:?} of platform", node.as_str()),
                    None => "platform".into(),
                };
                tracing::warn!("{what} {:?} cannot be looked at: {error}", platform.name);
            }
            if seen.unreachable_since.is_none() {
                seen.unreachable_since = Some(Utc::now());
            }
        }
    }
}

/// Saves what the platform's machines do, and returns the guests that nobody
/// knows and the machines that nobody sees. If Proxmox fails on the way, what is
/// saved by then is true all the same.
async fn look_with(
    state: &AppState,
    platform: &Platform,
    proxmox: &Proxmox,
) -> Result<Seen, Failed> {
    let pool = &state.pool;
    let begun: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(pool)
        .await
        .context("cannot ask for the time")?;
    // A system can go while its guest is listed still, and may come after this:
    // so a guest is unknown only if no system had it before or has it after.
    let before = Known::now(state, platform).await?;
    let guests = proxmox.guests().await.map_err(|error| {
        let failed = if error.is_transient() {
            Failed::Away
        } else {
            Failed::Proxmox
        };
        failed(error)
    })?;
    let after = Known::now(state, platform).await?;
    // Any member of the cluster has the list. This is for the node itself, and
    // the template is only there since a VMID has to be named. A refusal is an
    // answer too, and matters to nobody here.
    let asked = proxmox.running_tasks(&platform.node, platform.template_vmid);
    if let Err(error) = asked.await {
        if error.is_transient() {
            return Err(Failed::NodeAway(error));
        }
    }
    let mut out_of_sight = Vec::new();
    let mut without_tags = Vec::new();
    for machine in &machines::on_platform(pool, platform.id).await? {
        // What changes from now on is looked at the next time.
        if jobs::was_busy(pool, machine.system, begun).await? {
            continue;
        }
        match look_at(state, proxmox, machine, &guests).await {
            Ok(Found::Does(power)) => save(pool, machine, power, begun).await?,
            Ok(Found::OutOfSight(vmid)) => out_of_sight.push(OutOfSight {
                system: machine.system.0,
                vmid: vmid.get(),
            }),
            Ok(Found::WithoutTags(vmid)) => without_tags.push(OutOfSight {
                system: machine.system.0,
                vmid: vmid.get(),
            }),
            Ok(Found::NothingNew) => {}
            // Then the others cannot be asked either.
            Err(error @ PveError::Unreachable) => return Err(error.into()),
            // It may have gone since it was listed.
            Err(error) => tracing::warn!(
                "platform {:?}: cannot look at the machine of system {}: {error}",
                platform.name,
                machine.system.0
            ),
        }
    }
    let mark = proxmox::installation_tag(state.installation);
    let mut unknown = Vec::new();
    for guest in guests {
        let marked = guest.tags.contains(&mark);
        let mut reason = None;
        if let Some(system) = before.copied(&guest) {
            // Only a job gives it another VMID, or takes it away.
            if jobs::was_busy(pool, system, begun).await? {
                continue;
            }
            reason = Some("carries the marks of a system that has another VMID");
        } else if !(marked || may_be_left(platform, &guest))
            || before.has(&guest)
            || after.has(&guest)
        {
            continue;
        }
        unknown.push(Unknown {
            vmid: guest.vmid.get(),
            name: guest.name,
            marked,
            reason,
        });
    }
    Ok(Seen {
        unreachable_since: None,
        unreachable_node: None,
        unknown_guests: unknown,
        out_of_sight,
        without_tags,
        away: None,
    })
}

/// Whether this can be a clone that never got its tags.
fn may_be_left(platform: &Platform, guest: &Listed) -> bool {
    let is_marked = guest.tags.iter().any(|tag| proxmox::is_mark(tag));
    let vmids = platform.vmid_first.get()..=platform.vmid_last.get();
    !is_marked
        && !guest.is_container
        && vmids.contains(&guest.vmid.get())
        && guest.node == platform.node
        && guest.pool.as_ref() == Some(&platform.pool)
}

/// What says that a guest is a system's. The other platforms at the same host
/// count too: they may be of the same cluster, and then each sees the guests of
/// all.
struct Known {
    vmids: HashSet<u32>,
    /// The tag of every system there is, and its VMID if it has one here.
    tags: HashMap<String, (SystemId, Option<u32>)>,
}

impl Known {
    async fn now(state: &AppState, platform: &Platform) -> Result<Known> {
        let systems: Vec<(SystemId, Option<i32>, Option<String>)> = sqlx::query_as(
            "SELECT s.id, m.vmid, p.url FROM systems s
             LEFT JOIN machines m ON m.system_id = s.id
             LEFT JOIN platforms p ON p.id = m.platform_id",
        )
        .fetch_all(&state.pool)
        .await
        .context("cannot look up which guests are known")?;
        let is_here = |url: &String| {
            let url = Url::parse(url);
            url.is_ok_and(|url| url.host() == platform.url.host())
        };
        let tags = systems.into_iter().map(|(system, vmid, url)| {
            let [_, _, tag] = proxmox::tags(state.installation, system);
            let vmid = vmid.filter(|_| url.as_ref().is_some_and(is_here));
            (tag, (system, vmid.map(|vmid| vmid as u32)))
        });
        let tags: HashMap<_, _> = tags.collect();
        Ok(Known {
            vmids: tags.values().filter_map(|(_, vmid)| *vmid).collect(),
            tags,
        })
    }

    fn has(&self, guest: &Listed) -> bool {
        self.vmids.contains(&guest.vmid.get())
            || guest.tags.iter().any(|tag| self.tags.contains_key(tag))
    }

    /// The system that the guest is marked as, if that has another VMID here
    /// and nobody has this one: somebody made a copy of its VM.
    fn copied(&self, guest: &Listed) -> Option<SystemId> {
        if self.vmids.contains(&guest.vmid.get()) {
            return None;
        }
        let mut marked = guest.tags.iter().filter_map(|tag| self.tags.get(tag));
        marked.find_map(|(system, vmid)| vmid.map(|_| *system))
    }
}

/// What a look at one machine came to.
enum Found {
    /// This is certain, and not in its row yet.
    Does(Power),
    /// Something has its VMID, and the token does not see what.
    OutOfSight(Vmid),
    /// What has its VMID may be ours or not.
    WithoutTags(Vmid),
    /// Or nothing that is certain.
    NothingNew,
}

async fn look_at(
    state: &AppState,
    proxmox: &Proxmox,
    machine: &Machine,
    guests: &[Listed],
) -> Result<Found, PveError> {
    let Some(vmid) = machine.vmid else {
        return Ok(Found::NothingNew);
    };
    let does = |power| match is_saved(machine, power) {
        true => Found::NothingNew,
        false => Found::Does(power),
    };
    let Some(guest) = guests.iter().find(|guest| guest.vmid == vmid) else {
        if is_saved(machine, Power::Missing) {
            return Ok(Found::NothingNew);
        }
        // Somebody may have taken it out of the pool only: then it may run
        // still, and nothing is known of it.
        return Ok(match proxmox.number(vmid).await? {
            Number::Taken => Found::OutOfSight(vmid),
            _ => Found::Does(Power::Missing),
        });
    };
    let marks = proxmox::tags(state.installation, machine.system);
    let [_, _, system] = &marks;
    let mut of_others = guest.tags.iter();
    let is_of_others = !guest.tags.contains(system)
        && of_others.any(|tag| proxmox::is_mark(tag) && !marks.contains(tag));
    // No two guests of a cluster have the same number, so ours is gone.
    if guest.is_container || is_of_others {
        return Ok(does(Power::Missing));
    }
    // What a failed creation left may not have its tags. Any other guest without
    // them may be ours or not, and tells nothing.
    let is_ours = marks.iter().all(|tag| guest.tags.contains(tag));
    let has_none = !guest.tags.iter().any(|tag| proxmox::is_mark(tag));
    if !is_ours && machine.data_ready {
        return Ok(Found::WithoutTags(vmid));
    }
    if !is_ours && !has_none {
        return Ok(Found::NothingNew);
    }
    if read(guest.power).is_none_or(|power| is_saved(machine, power)) {
        return Ok(Found::NothingNew);
    }
    // The list is some seconds old, and may be from before a job that has ended.
    let now = read(proxmox.power(&guest.node, vmid).await?);
    Ok(now.map_or(Found::NothingNew, does))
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
         WHERE u.blocked AND m.vmid IS NOT NULL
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
