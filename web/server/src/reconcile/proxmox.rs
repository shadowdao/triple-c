//! One look at a platform that is a Proxmox. It changes nothing there.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use url::Url;

use super::{is_saved, save, OutOfSight, Seen, Unknown};
use crate::error::ApiError;
use crate::jobs;
use crate::machines::{self, Machine, Power};
use crate::platforms::{self, ProxmoxPlatform};
use crate::proxmox::{self, Listed, Number, Proxmox, PveError, Vmid};
use crate::systems::SystemId;
use crate::AppState;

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

pub(super) async fn look(state: &AppState, platform: &ProxmoxPlatform) {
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
    platform: &ProxmoxPlatform,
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
        ..Seen::default()
    })
}

/// Whether this can be a clone that never got its tags.
fn may_be_left(platform: &ProxmoxPlatform, guest: &Listed) -> bool {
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
    async fn now(state: &AppState, platform: &ProxmoxPlatform) -> Result<Known> {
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
