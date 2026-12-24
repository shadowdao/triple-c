//! Destroys the VM of a system with all that is on it, and then forgets the
//! system.
//!
//! **What may be destroyed.** Destroying a VM destroys every volume in its
//! configuration. So it is done only to a VM that is proven to be the system's
//! and all whose disks are those that the database has for it. That is looked
//! at before each change, and Proxmox is asked once more right before the last.
//! Anything else ends the job, with the VM, its disks and the system's row as
//! they are: an administrator has to look at it.
//!
//! **When a system is forgotten.** Only once its VM is gone: Proxmox does not
//! list it, and says that no guest has its number. A VM that is merely out of
//! sight, since somebody took it out of the pool or a task on it was killed,
//! keeps its row, and with it its VMID and address.

use std::time::Duration;

use anyhow::Context;

use super::power::marks;
use super::work::{
    forget, internal, is_enough, is_unlocked, refused, unknown_disk, MachineWork, Place, Proven,
    Tried,
};
use super::Machine;
use crate::jobs::{Job, Next, Phase, Running, StepError, To};
use crate::proxmox::{Change, NotOurs, Power};
use crate::systems;

const CHECK: &str = "check";
const OFF: &str = "off";
const DESTROY: &str = "destroy";
const FORGET: &str = "forget";
/// Going back.
const KEEP: &str = "keep";

/// Under what a VM that is not proven is counted.
const UNPROVEN: &str = "unproven";
/// From when on somebody has to see to a VM that cannot be destroyed.
const STUCK: Duration = Duration::from_secs(10 * 60);

pub(super) fn first(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => CHECK,
        Phase::Back => KEEP,
    }
}

/// From `destroy` on something may be destroyed already, so there is no way
/// back, but for a VM that is not what it should be any more.
pub(super) fn limit(job: &Job) -> Option<Duration> {
    let is_short = [CHECK, OFF].contains(&job.step.as_str());
    is_short.then_some(Duration::from_secs(10 * 60))
}

/// What there is of the system's VM.
enum Found {
    /// It is the system's, and so are all its disks.
    Ours(Box<Proven>),
    /// There is none, or not any more.
    None,
    /// It is not touched. What the owner is told.
    NotOurs(String),
}

impl MachineWork {
    pub(super) async fn delete_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            CHECK => match self.find_vm(job).await? {
                Found::Ours(_) => Ok(To::Step(OFF).into()),
                Found::None => Ok(To::Step(FORGET).into()),
                Found::NotOurs(why) => Err(StepError::Fail(why)),
            },
            OFF => self.pull_plug(job).await,
            DESTROY => self.destroy(job).await,
            FORGET => self.forget_system(job).await,
            KEEP => self.keep(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    /// Looks what there is, once nothing is under way. **Every change here
    /// begins with this.** An error is about Proxmox, and says nothing of the
    /// VM.
    async fn find_vm(&self, job: &mut Running) -> Result<Found, StepError> {
        let machine = super::find(&self.state().pool, job.system).await;
        // Without a machine it was enrolled by hand, and without a VMID its VM
        // was never made or is removed already.
        let Some(machine) = machine.map_err(internal)? else {
            return Ok(Found::None);
        };
        if machine.vmid.is_none() {
            return Ok(Found::None);
        }
        let Place { proxmox, expected } = self.place(&machine).await?;
        self.settle(job, &proxmox, &expected).await?;
        let what = match proxmox.prove(&expected, marks(&machine)).await {
            Ok(owned) => {
                forget(job, UNPROVEN);
                let proven = Proven { proxmox, owned };
                is_unlocked(proven.config())?;
                let os = machine.os_volume.as_ref();
                let Some(slot) = unknown_disk(&machine, os, None, proven.config()) else {
                    return Ok(Found::Ours(Box::new(proven)));
                };
                let what = format!("it has a disk in {slot} that this service does not know");
                return Ok(left_alone(job, &machine, &what));
            }
            Err(NotOurs::Gone) => return Ok(Found::None),
            Err(NotOurs::Pve(error)) => return Err(refused(job, error.into()).await),
            Err(NotOurs::Hidden) => {
                "it is not in the platform's pool any more, or was left half removed"
            }
            Err(NotOurs::Foreign(what)) => what,
        };
        // A listing can be wrong for a moment, so this is looked at a few times.
        match is_enough(job, UNPROVEN).await? {
            true => Ok(left_alone(job, &machine, what)),
            false => Err(StepError::Retry(format!(
                "the machine cannot be removed: {what}"
            ))),
        }
    }

    /// Nothing on it is worth a shutdown any more.
    async fn pull_plug(&self, job: &mut Running) -> Tried {
        let proven = match self.find_vm(job).await? {
            Found::Ours(proven) => proven,
            Found::None => return Ok(To::Step(FORGET).into()),
            Found::NotOurs(why) => return Err(StepError::Fail(why)),
        };
        if self.power(job, &proven).await? == Power::Stopped {
            return Ok(To::Step(DESTROY).into());
        }
        let call = proven.proxmox.stop(&proven.owned);
        self.act(job, "turning the machine off", &proven, call)
            .await?;
        Ok(To::Again(Duration::ZERO).into())
    }

    /// Whatever Proxmox says, this is tried until the VM is gone: some of it may
    /// be destroyed already. Only a VM that is not ours any more ends it.
    async fn destroy(&self, job: &mut Running) -> Tried {
        let found = self.find_vm(job).await;
        let proven = match found.map_err(|error| go_on(job, error))? {
            Found::Ours(proven) => proven,
            Found::None => return Ok(To::Step(FORGET).into()),
            Found::NotOurs(why) => return Err(StepError::Fail(why)),
        };
        let done = self.take_down(job, &proven).await;
        done.map_err(|error| go_on(job, error))?;
        Ok(To::Again(Duration::ZERO).into())
    }

    /// One question and one change for each look, so that a Proxmox that is slow
    /// to answer does not make the proof too old each time.
    async fn take_down(&self, job: &mut Running, proven: &Proven) -> Result<(), StepError> {
        if self.power(job, proven).await? != Power::Stopped {
            // Somebody started it.
            let call = proven.proxmox.stop(&proven.owned);
            return self.act(job, "turning the machine off", proven, call).await;
        }
        if proven.config().is_protected {
            let changes = [Change::Protection(false)];
            let call = proven.proxmox.configure(&proven.owned, &changes);
            let name = "removing the machine's protection";
            return self.act(job, name, proven, call).await;
        }
        // Each of them is known. Proxmox is asked once more whether these are
        // all.
        let volumes = proven.config().volumes();
        let call = proven.proxmox.destroy(&proven.owned, &volumes);
        self.act(job, "removing the machine", proven, call).await
    }

    /// Its VM is gone, or there never was one.
    async fn forget_system(&self, job: &mut Running) -> Tried {
        let mut tx = self.begin().await?;
        let forgotten = systems::delete(&mut tx, job.system).await;
        forgotten.map_err(internal)?;
        let (hub, system) = (self.state().hub.clone(), job.system);
        Ok(Next {
            to: To::Done,
            tx: Some(tx),
            after: Some(Box::new(move || hub.disconnect_system(system))),
        })
    }

    /// The system stays, shut out and with its data, and says why.
    async fn keep(&self, job: &mut Running) -> Tried {
        let mut tx = self.begin().await?;
        let locked = systems::lock(&mut tx, job.system).await;
        locked.map_err(internal)?;
        let reason = job.error.as_deref();
        sqlx::query("UPDATE machines SET failure = $2 WHERE system_id = $1")
            .bind(job.system)
            .bind(reason.unwrap_or("the system could not be deleted"))
            .execute(&mut *tx)
            .await
            .context("cannot save that a system was not deleted")
            .map_err(internal)?;
        let wake = self.state().wake_reconcile.clone();
        Ok(Next {
            to: To::Done,
            tx: Some(tx),
            after: Some(Box::new(move || wake.notify_one())),
        })
    }
}

/// The log also has where an administrator finds it.
fn left_alone(job: &Job, machine: &Machine, what: &str) -> Found {
    let vmid = machine.vmid.map_or(0, |vmid| vmid.get());
    tracing::error!(
        "platform {:?}: VMID {vmid} was not removed for system {}: {what}. Make it as it was in \
         Proxmox, or remove it there, and then delete the system again",
        machine.platform_name,
        job.system.0
    );
    Found::NotOurs(format!(
        "the machine was left alone: {what}; an administrator has to look at it in Proxmox, and \
         then the system can be deleted again"
    ))
}

/// An error that does not end the job, but that somebody should see to if it
/// lasts.
fn go_on(job: &Running, error: StepError) -> StepError {
    let (StepError::Retry(reason) | StepError::Fail(reason)) = error;
    if job.step_age() < STUCK {
        return StepError::Retry(reason);
    }
    tracing::error!(
        "job {}: still trying to remove a machine: {reason}",
        job.id.0
    );
    StepError::Retry(format!(
        "{reason}; the machine cannot be removed so far: an administrator has to look at Proxmox"
    ))
}
