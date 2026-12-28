//! Finds the VM of a system at Proxmox and destroys it, with all that is on it.
//!
//! **What may be destroyed.** Destroying a VM destroys every volume in its
//! configuration. So it is done only to a VM that is proven to be the system's
//! and all whose disks are those that the database has for it. That is looked
//! at before each change, and Proxmox is asked once more right before the last.
//! Anything else ends the job, with the VM, its disks and the system's row as
//! they are: an administrator has to look at it.

use std::time::Duration;

use super::power::marks;
use super::work::{is_unlocked, refused, unknown_disk, Place, Proven};
use crate::jobs::{Job, Running, StepError, To};
use crate::machines::delete::{CHECK, KEEP};
use crate::machines::work::{forget, internal, is_enough, MachineWork, Tried};
use crate::machines::{self, Machine};
use crate::proxmox::{Change, NotOurs, Power};

const OFF: &str = "off";
const DESTROY: &str = "destroy";
const FORGET: &str = "forget";

/// Under what a VM that is not proven is counted.
const UNPROVEN: &str = "unproven";
/// From when on somebody has to see to a VM that cannot be destroyed.
const STUCK: Duration = Duration::from_secs(10 * 60);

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
    pub(in crate::machines) async fn delete_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            CHECK => match self.find_vm(job).await.map_err(waits)? {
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
        let machine = machines::find(&self.state().pool, job.system).await;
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
        let (what, whose) = match proxmox.prove(&expected, marks(&machine)).await {
            Ok(owned) => {
                forget(job, UNPROVEN);
                let proven = Proven { proxmox, owned };
                is_unlocked(proven.config())?;
                self.forget_lock(&machine).await?;
                let machine = self.settled(&machine, proven.config()).await?;
                let os = machine.os_volume.as_ref();
                let Some(slot) = unknown_disk(&machine, os, None, proven.config()) else {
                    return Ok(Found::Ours(Box::new(proven)));
                };
                self.save_unknown(&machine, None, proven.config()).await?;
                let what = format!("it has a disk in {slot} that this service does not know");
                return Ok(left_alone(job, &machine, &what, ""));
            }
            Err(NotOurs::Gone) => return Ok(Found::None),
            Err(NotOurs::Pve(error)) => return Err(refused(job, error.into()).await),
            Err(NotOurs::Hidden) => (
                "it is not in the platform's pool any more, or was left half removed",
                "",
            ),
            Err(NotOurs::Foreign(what)) => (what, ", so it may be somebody else's"),
        };
        // A listing can be wrong for a moment, so this is looked at a few times.
        match is_enough(job, UNPROVEN).await? {
            true => Ok(left_alone(job, &machine, what, whose)),
            false => Err(StepError::Retry(format!(
                "the machine cannot be removed: {what}{whose}"
            ))),
        }
    }

    /// Nothing on it is worth a shutdown any more.
    async fn pull_plug(&self, job: &mut Running) -> Tried {
        let proven = match self.find_vm(job).await.map_err(waits)? {
            Found::Ours(proven) => proven,
            Found::None => return Ok(To::Step(FORGET).into()),
            Found::NotOurs(why) => return Err(StepError::Fail(why)),
        };
        if self.power(job, &proven).await.map_err(waits)? == Power::Stopped {
            return Ok(To::Step(DESTROY).into());
        }
        let call = proven.proxmox.stop(&proven.owned);
        let done = self
            .act(job, "turning the machine off", &proven, call)
            .await;
        done.map_err(waits)?;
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
        // all, and meanwhile an admin may have the system forgotten.
        let volumes = proven.config().volumes();
        let may = job.still_ours();
        let call = proven.proxmox.destroy_if(&proven.owned, &volumes, may);
        self.act(job, "removing the machine", proven, call).await
    }
}

/// The log also has where an administrator finds it. Neither text says that they
/// should remove it: `whose` tells whether it may be somebody else's.
fn left_alone(job: &Job, machine: &Machine, what: &str, whose: &str) -> Found {
    let vmid = machine.vmid.map_or(0, |vmid| vmid.get());
    tracing::error!(
        "platform {:?}: VMID {vmid} was not removed for system {}: {what}{whose}. Make it as it \
         was in Proxmox and delete the system again, or have the service forget the system \
         (see the README), which changes nothing in Proxmox",
        machine.platform_name,
        job.system.0
    );
    Found::NotOurs(format!(
        "the machine was left alone: {what}{whose}; an administrator has to look at it in \
         Proxmox, and then the system can be deleted again, or make this service forget this \
         system"
    ))
}

/// What the owner is told of an error before anything is removed.
fn waits(error: StepError) -> StepError {
    match error {
        StepError::Retry(reason) => StepError::Retry(format!(
            "the deletion waits and goes on by itself: {reason}"
        )),
        StepError::Fail(reason) => StepError::Fail(format!(
            "{reason}; nothing was removed: an administrator has to look at Proxmox, and then \
             the system can be deleted again"
        )),
    }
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
