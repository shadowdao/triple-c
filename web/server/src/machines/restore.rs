//! Takes a system back to its newest snapshot. What was written since is lost, so all that
//! can be found out before is asked while the system still runs.
//!
//! **A machine with disks of two moments is never started.** `machines.restore_unfinished`
//! is committed before Proxmox is asked for anything, together with the end of [`OFF`],
//! and [`MachineWork::runs`] reads it right before each start. A job takes the mark away
//! only if it was the one that set it, and nothing at all was asked for.
//!
//! No step waits for an administrator. Going back always ends by itself: with the system
//! as it was before, or off and marked.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::Context;
use sqlx::{Postgres, Transaction};

use super::work::{
    failed, internal, note, noted, refused, waited, MachineWork, Off, Proven, Tried, Unused,
};
use super::{power, rebuild, snapshot, Machine, MachineTiming, Power};
use crate::jobs::{Job, Next, Phase, Running, StepError, To};
use crate::platforms::FOR_SNAPSHOTS;
use crate::proxmox::{self, Marks, SnapshotName, Snapshots};
use crate::snapshots;
use crate::systems::{self, SystemId};

const PREPARE: &str = "prepare";
const OFF: &str = "off";
const ROLL_BACK: &str = "roll_back";
/// Going back from going back.
const RESTART: &str = "restart";

/// Whether the system was stopped when this was asked for. It is noted then.
pub(crate) const WAS_STOPPED: &str = "was_stopped";
/// Whether the VM may have been switched off for this.
const OFF_BEGUN: &str = "off_begun";
/// Whether the machine was between two moments before this job began.
const WAS_UNFINISHED: &str = "was_unfinished";
/// Why Proxmox is not asked for any more. The mark is as it is to stay by then.
const GAVE_UP: &str = "gave_up";
/// Whether this job has started the VM again already.
const STARTED: &str = "started";

/// How long the machine from before is tried to be started again.
const RESTART_MOST: Duration = Duration::from_secs(10 * 60);

const GONE: &str = "that snapshot is no longer in Proxmox";
const NOT_COMPLETE: &str = "that snapshot is not complete";
const NEWER: &str = "somebody has taken a newer snapshot of the machine in Proxmox. An \
                     administrator has to delete that one there first";
const OTHER_PARENT: &str = "an administrator has gone back to another snapshot in Proxmox";

pub(super) fn first(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => PREPARE,
        Phase::Back => RESTART,
    }
}

/// The others end by themselves.
pub(super) fn limit(job: &Job, timing: &MachineTiming) -> Option<Duration> {
    match job.step.as_str() {
        PREPARE => Some(snapshot::prepare_limit(timing)),
        OFF => Some(Duration::from_secs(10 * 60)),
        _ => None,
    }
}

/// Only for a machine whose disks were all of one moment before.
fn unchanged(reason: &str) -> String {
    format!("Nothing was changed: {reason}")
}

impl MachineWork {
    pub(super) async fn restore_snapshot(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            PREPARE => match self.may_go_back(job).await {
                Err(StepError::Fail(reason)) => {
                    let machine = self.machine(job.system).await?;
                    Err(StepError::Fail(match machine.restore_unfinished {
                        true => reason,
                        false => unchanged(&reason),
                    }))
                }
                tried => tried,
            },
            OFF => self.off_and_marked(job).await,
            ROLL_BACK => self.roll_back(job).await,
            RESTART => self.restart_unchanged(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    /// Changes nothing. The system still runs, and goes on if anything is not so.
    async fn may_go_back(&self, job: &mut Running) -> Tried {
        let id = snapshot::id(job)?;
        let name = id.name();
        let machine = self.machine(job.system).await?;
        let pool = self.platform(&machine).await?.pool;
        let proven = self.look_for_long(job, &machine).await?;
        let proxmox = &proven.proxmox;
        match proxmox.permissions_on(&format!("/pool/{pool}")).await {
            Ok(granted) if granted.contains(FOR_SNAPSHOTS) => {}
            Ok(_) => return Err(StepError::Fail(snapshot::NOT_GRANTED.into())),
            Err(error) => return Err(refused(job, error.into()).await),
        }
        let all = match proxmox.snapshots(&proven.owned).await {
            Ok(all) => all,
            Err(error) => return Err(refused(job, error.into()).await),
        };
        if all.find(&name).is_none() {
            let removed = snapshots::remove(&self.state().pool, id).await;
            removed.map_err(internal)?;
        }
        can_go_back_to(&all, &name)?;
        self.has_the_same_settings(job, &machine, &proven, &name)
            .await?;
        // An unused disk does nothing, and Proxmox leaves it as it is.
        let machine = self.settled(&machine, proven.config()).await?;
        self.save_unknown(&machine, None, proven.config()).await?;
        let machine = rebuild::with_all_unused(&machine, proven.config());
        rebuild::is_as_saved(&machine, proven.config())?;
        Ok(To::Step(OFF).into())
    }

    /// Proxmox takes the settings back too. What an administrator has changed since is not
    /// for this service to undo, nor to guess at.
    async fn has_the_same_settings(
        &self,
        job: &mut Running,
        machine: &Machine,
        proven: &Proven,
        name: &SnapshotName,
    ) -> Result<(), StepError> {
        let (proxmox, owned) = (&proven.proxmox, &proven.owned);
        let then = proxmox.settings_of(owned, name).await;
        let now = proxmox.settings(owned).await;
        let changed: BTreeSet<String> = match (then, now) {
            (Ok(then), Ok(now)) => then.differences(&now),
            (Err(error), _) | (_, Err(error)) => return Err(refused(job, error.into()).await),
        };
        if changed.is_empty() {
            return Ok(());
        }
        let names = Vec::from_iter(changed).join(", ");
        // The snapshot of one that is between two moments cannot be deleted.
        let what = match machine.restore_unfinished {
            true => "system",
            false => "snapshot",
        };
        Err(StepError::Fail(format!(
            "an administrator has changed the machine since this snapshot ({names}), and going \
             back would undo that. Ask them, or delete the {what}"
        )))
    }

    /// Switches the VM off, and marks the machine once it is.
    async fn off_and_marked(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        if noted(job, OFF_BEGUN) != Some(true) {
            note(job, OFF_BEGUN, &true);
            note(job, WAS_UNFINISHED, &machine.restore_unfinished);
            // An error of this step would forget it.
            job.save().await?;
        }
        let how = Off::Gently(self.state().machine_timing.shutdown);
        if self.power_off(job, &machine, Marks::Tags, how).await? {
            // Whether it is off shows at the next look.
            return Ok(To::Again(Duration::ZERO).into());
        }
        let mut tx = self.begin().await?;
        let locked = systems::lock(&mut tx, job.system).await;
        locked.map_err(internal)?;
        let paused = power::pause(&mut tx, job.system).await;
        paused.map_err(internal)?;
        mark(&mut tx, job.system, true).await?;
        // The machine did not say goodbye if its plug was pulled.
        let (hub, system) = (self.state().hub.clone(), job.system);
        Ok(Next {
            to: To::Step(ROLL_BACK),
            tx: Some(tx),
            after: Some(Box::new(move || hub.disconnect_system(system))),
        })
    }

    /// Asks Proxmox for nothing yet.
    async fn roll_back(&self, job: &mut Running) -> Tried {
        if let Some(reason) = noted::<String>(job, GAVE_UP) {
            return Err(StepError::Fail(reason));
        }
        // What is not known counts as between two moments.
        let was_unfinished = noted(job, WAS_UNFINISHED) != Some(false);
        let reason = "this service cannot go back to a snapshot yet";
        let reason = match was_unfinished {
            true => reason.into(),
            false => unchanged(reason),
        };
        note(job, GAVE_UP, &reason);
        // Committed with the job, or not at all: whoever has lost it changes no mark.
        let mut tx = self.begin().await?;
        mark(&mut tx, job.system, was_unfinished).await?;
        Ok(Next {
            to: To::Again(Duration::ZERO),
            tx: Some(tx),
            after: None,
        })
    }

    /// The system does what it did before, unless it is between two moments. This always
    /// ends: what the VM does then is found out by the next look at the platform.
    async fn restart_unchanged(&self, job: &mut Running) -> Tried {
        if noted(job, OFF_BEGUN) != Some(true) {
            return Ok(self.end());
        }
        let machine = self.machine(job.system).await?;
        if machine.restore_unfinished {
            let tx = self.saved(job.system, Power::Stopped).await?;
            return Ok(self.over(tx));
        }
        let is_long = waited(job, RESTART) >= RESTART_MOST;
        // An error would forget since when.
        job.save().await?;
        match self.runs_again(job, &machine).await {
            Err(StepError::Retry(reason)) if !is_long => Err(StepError::Retry(reason)),
            Err(StepError::Retry(reason) | StepError::Fail(reason)) => {
                tracing::error!(
                    "platform {:?}: the machine of system {} was switched off to go back to a \
                     snapshot, nothing was changed, and it could not be started again: {reason}",
                    machine.platform_name,
                    job.system.0
                );
                match self.does(job, &machine).await {
                    Ok(power) => Ok(self.over(self.saved(job.system, power).await?)),
                    Err(_) => Ok(self.end()),
                }
            }
            tried => tried,
        }
    }

    async fn runs_again(&self, job: &mut Running, machine: &Machine) -> Tried {
        let is_blocked = systems::is_owner_blocked(&self.state().pool, job.system).await;
        if noted(job, WAS_STOPPED) == Some(true) || is_blocked.map_err(internal)? {
            let power = self.does(job, machine).await?;
            return Ok(self.over(self.saved(job.system, power).await?));
        }
        let os = machine.os_volume.as_ref();
        let os = os.ok_or_else(|| StepError::Fail("the machine has no OS disk".into()))?;
        if self.runs(job, machine, os, Unused::Any).await? {
            return Ok(self.over(self.saved(job.system, Power::Running).await?));
        }
        // One that is off again each time is not started for ever.
        if noted(job, STARTED) == Some(true) {
            let reason = "the machine was started, but turned off again";
            return Err(failed(job, reason.into()).await);
        }
        note(job, STARTED, &true);
        Ok(To::Again(Duration::ZERO).into())
    }

    /// What the VM does now, also if it is locked.
    async fn does(&self, job: &mut Running, machine: &Machine) -> Result<Power, StepError> {
        let proven = self.prove(job, machine, Marks::Tags).await?;
        Ok(match self.power(job, &proven).await? {
            proxmox::Power::Running => Power::Running,
            _ => Power::Stopped,
        })
    }
}

/// Whether it is there, complete, and what the VM comes from last.
fn can_go_back_to(all: &Snapshots, name: &SnapshotName) -> Result<(), StepError> {
    let fail = |reason: &str| Err(StepError::Fail(reason.into()));
    let Some(this) = all.find(name) else {
        return fail(GONE);
    };
    if this.unfinished.is_some() {
        return fail(NOT_COMPLETE);
    }
    if all.is_newest(name) {
        return Ok(());
    }
    match all.all.iter().any(|one| one.taken_at > this.taken_at) {
        true => fail(NEWER),
        false => fail(OTHER_PARENT),
    }
}

/// Whether the machine's disks may be of two moments.
async fn mark(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    is_unfinished: bool,
) -> Result<(), StepError> {
    sqlx::query("UPDATE machines SET restore_unfinished = $2 WHERE system_id = $1")
        .bind(system)
        .bind(is_unfinished)
        .execute(&mut **tx)
        .await
        .context("cannot save whether a machine is between two moments")
        .map_err(internal)?;
    Ok(())
}
