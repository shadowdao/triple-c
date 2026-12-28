//! One look at a platform at AWS. It changes nothing there: whatever nobody here knows is shown
//! to admins, since it costs money, and nothing is ended.
//!
//! **An answer that fails or is cut short never means that nothing is there.** Nor does one that
//! does not list a machine: AWS shows changes late, and a key of another account sees none of
//! ours at all. See [`Unseen`].

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{is_saved, save, Seen, UnknownInstance, Unseen, UnseenInstance, Why, LOOKS};
use crate::aws::ec2::{
    AccountId, Ec2, Ec2Error, ExpectedInstance, Instance, InstanceId, InstanceState, SYSTEM_TAG,
};
use crate::error::ApiError;
use crate::jobs;
use crate::machines::{self, Power};
use crate::platforms::{self, AwsPlatform};
use crate::systems::SystemId;
use crate::AppState;

/// Why a platform could not be looked at.
enum Failed {
    Aws(Ec2Error),
    Here(anyhow::Error),
}

impl From<Ec2Error> for Failed {
    fn from(error: Ec2Error) -> Failed {
        Failed::Aws(error)
    }
}

impl From<anyhow::Error> for Failed {
    fn from(error: anyhow::Error) -> Failed {
        Failed::Here(error)
    }
}

pub(super) async fn look(state: &AppState, platform: &AwsPlatform) {
    // Without a check nobody knows whose the account is, and nothing was made there.
    let Some(account) = &platform.place.account else {
        return;
    };
    let before = state.seen.of(platform.id);
    let looked = match client(state, platform) {
        Ok(ec2) => look_with(state, platform, account, &ec2, &before.unseen).await,
        Err(error) => Err(error.into()),
    };
    match looked {
        Ok(seen) => {
            state.seen.lock().insert(platform.id, seen);
            if before.unreachable_since.is_some() {
                tracing::info!("platform {:?} answers again", platform.name);
            }
        }
        Err(Failed::Here(error)) => {
            tracing::error!("cannot look at platform {:?}: {error:#}", platform.name);
        }
        Err(Failed::Aws(error)) => {
            let mut all = state.seen.lock();
            let seen = all.entry(platform.id).or_default();
            let now = Instant::now();
            let since = seen.away.map_or(now, |(since, _)| since);
            let is_away = matches!(error, Ec2Error::Unreachable | Ec2Error::TimedOut);
            seen.away = is_away.then_some((since, now));
            // After a disturbance AWS may show what is old, so the looks before it prove nothing.
            seen.unseen.clear();
            // Once, not every minute.
            if seen.unreachable_since.is_none() {
                seen.unreachable_since = Some(Utc::now());
                tracing::warn!("platform {:?} cannot be looked at: {error}", platform.name);
            }
        }
    }
}

fn client(state: &AppState, platform: &AwsPlatform) -> Result<Ec2> {
    let plain = |error: ApiError| match error {
        ApiError::Internal(cause) => cause,
        error => anyhow::anyhow!("{error:?}"),
    };
    let who = platforms::aws::who(state, platform).map_err(plain)?;
    platforms::aws::ec2(state, &platform.place.region, who).map_err(plain)
}

async fn look_with(
    state: &AppState,
    platform: &AwsPlatform,
    account: &AccountId,
    ec2: &Ec2,
    unseen_before: &HashMap<Uuid, Unseen>,
) -> Result<Seen, Failed> {
    let pool = &state.pool;
    let timing = &state.machine_timing;
    let begun: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(pool)
        .await
        .context("cannot ask for the time")?;
    // For so long AWS may show a machine as it was before its last job.
    let settles = chrono::TimeDelta::from_std(timing.settles).context("the time is too long")?;
    let begun = begun - settles;
    // As for a Proxmox: unknown is only what no system had before or has after.
    let before = Known::now(state).await?;
    let instances = ec2.instances_of(state.installation).await?;
    let after = Known::now(state).await?;

    let mut seen = Seen::default();
    for machine in &machines::on_platform(pool, platform.id).await? {
        let Some(id) = &machine.instance else {
            continue;
        };
        // What changes from now on is looked at the next time.
        if jobs::was_busy(pool, machine.system, begun).await? {
            continue;
        }
        let expected = ExpectedInstance {
            account: account.clone(),
            instance: id.clone(),
            installation: state.installation,
            system: machine.system,
        };
        let show = || UnseenInstance {
            system: machine.system.0,
            instance: id.to_string(),
        };
        let listed = instances.iter().find(|one| one.id == *id).cloned();
        let found = match listed {
            Some(one) => Some(one),
            // Perhaps without its tags. If AWS refuses this, it refuses it for every one.
            None => ec2.instance(id).await?,
        };
        let Some(found) = found else {
            if machine.power == Some(Power::Missing) {
                continue;
            }
            let earlier = unseen_before.get(&machine.system.0);
            let unseen = Unseen {
                since: earlier.map_or_else(Instant::now, |earlier| earlier.since),
                looks: earlier.map_or(0, |earlier| earlier.looks) + 1,
            };
            let is_long = unseen.looks >= LOOKS && unseen.since.elapsed() >= timing.unproven;
            if is_long && sees_its_own(platform, account, ec2).await? {
                save(pool, machine, Power::Missing, begun).await?;
                continue;
            }
            seen.unseen.insert(machine.system.0, unseen);
            // The first time it is only late.
            if unseen.looks > 1 {
                seen.unseen_instances.push(show());
            }
            continue;
        };
        // It is one that ended before anybody could see its tags, or lost them later.
        if expected.is(&found).is_err() {
            seen.untagged_instances.push(show());
            continue;
        }
        if power(&found).is_none_or(|power| is_saved(machine, power)) {
            continue;
        }
        // The list is some time old, and may be from before a job that has ended.
        let now = ec2.instance(id).await?;
        let now = now.filter(|now| expected.is(now).is_ok());
        if let Some(power) = now.as_ref().and_then(power) {
            if !is_saved(machine, power) {
                save(pool, machine, power, begun).await?;
            }
        }
    }

    for instance in instances {
        if instance.state.is_ended() || before.has(&instance.id) || after.has(&instance.id) {
            continue;
        }
        let of = after.system_of(&instance).or(before.system_of(&instance));
        let mut why = None;
        if let Some((of, is_launched)) = of {
            // Its job is about to save it, or to end it.
            if jobs::was_busy(pool, of.system, begun).await? {
                continue;
            }
            why = Some(match (of.has_instance, is_launched) {
                (true, _) => Why {
                    system: of.system.0,
                    ends_with_it: false,
                    reason: "carries the tags of a system that has another machine",
                },
                (false, true) => Why {
                    system: of.system.0,
                    ends_with_it: true,
                    reason: "was made for a system whose creation was given up: delete that \
                             system, which ends this machine too",
                },
                // To delete that system would end nothing.
                (false, false) => Why {
                    system: of.system.0,
                    ends_with_it: false,
                    reason: "carries the tags of a system that does not know it any more: end it \
                             in the AWS console, if nobody needs it",
                },
            });
        }
        seen.unknown_instances.push(UnknownInstance {
            name: instance.tags.get("Name").cloned(),
            is_running: instance.state != InstanceState::Stopped,
            instance: instance.id.to_string(),
            why,
        });
    }
    Ok(seen)
}

/// Whether what AWS shows is that of the platform's account.
async fn sees_its_own(
    platform: &AwsPlatform,
    account: &AccountId,
    ec2: &Ec2,
) -> Result<bool, Ec2Error> {
    for subnet in &platform.place.subnets {
        if let Some(found) = ec2.subnet(subnet).await? {
            if found.account == *account {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Nothing while it is on its way from one to the other.
fn power(instance: &Instance) -> Option<Power> {
    match instance.state {
        InstanceState::Running => Some(Power::Running),
        InstanceState::Stopped => Some(Power::Stopped),
        InstanceState::ShuttingDown | InstanceState::Terminated => Some(Power::Missing),
        InstanceState::Pending | InstanceState::Stopping | InstanceState::Unknown => None,
    }
}

/// What says that an instance is a system's, over all platforms: two may be in one account.
struct Known {
    instances: HashSet<String>,
    systems: HashMap<String, Of>,
    launches: HashMap<String, Of>,
}

#[derive(Clone, Copy)]
struct Of {
    system: SystemId,
    has_instance: bool,
}

impl Known {
    async fn now(state: &AppState) -> Result<Known> {
        let machines: Vec<(SystemId, Option<String>, Option<Uuid>)> =
            sqlx::query_as("SELECT system_id, instance_id, launch_job FROM machines")
                .fetch_all(&state.pool)
                .await
                .context("cannot look up which instances are known")?;
        let mut known = Known {
            instances: HashSet::new(),
            systems: HashMap::new(),
            launches: HashMap::new(),
        };
        for (system, instance, launch) in machines {
            let of = Of {
                system,
                has_instance: instance.is_some(),
            };
            known.systems.insert(system.0.to_string(), of);
            known.instances.extend(instance);
            known
                .launches
                .extend(launch.map(|job| (job.to_string(), of)));
        }
        Ok(known)
    }

    fn has(&self, instance: &InstanceId) -> bool {
        self.instances.contains(instance.as_str())
    }

    /// Whose it is by the launch that has made it, or else by its tag, and whether by the
    /// launch: only then is it found when that system is deleted.
    fn system_of(&self, instance: &Instance) -> Option<(Of, bool)> {
        let launch = instance.client_token.as_ref();
        let launched = launch.and_then(|job| self.launches.get(job));
        let tagged = || self.systems.get(instance.tags.get(SYSTEM_TAG)?);
        let launched = launched.map(|of| (*of, true));
        launched.or_else(|| tagged().map(|of| (*of, false)))
    }
}
