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
//! keeps its row, and with it its VMID and address. Only an admin can have it
//! forgotten all the same, see [`may_be_forgotten`].

use std::time::Duration;

use anyhow::Context;
use sqlx::{Postgres, Transaction};

use super::power::marks;
use super::work::{
    forget, internal, is_enough, is_unlocked, refused, unknown_disk, MachineWork, Place, Proven,
    Tried,
};
use super::{leftover, set_up, Machine};
use crate::jobs::{self, Job, JobKind, Next, Phase, Running, StepError, To};
use crate::proxmox::{Change, NotOurs, Power};
use crate::reconcile;
use crate::systems::{self, SystemId};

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

/// A Proxmox that is away and a VM that is being backed up are waited for: to
/// give up would leave the owner with a system that is shut out already. And
/// from `destroy` on something may be destroyed, so there is no way back, but
/// for a VM that is not what it should be any more.
pub(super) fn limit(_: &Job) -> Option<Duration> {
    None
}

/// Whether an admin may have the system forgotten, with whatever VM it has, or
/// why not: if its deletion has failed and only stops, set-ups and work on snapshots came
/// after it, none of which makes the VM any more this system's.
/// Or if a deletion or work on a snapshot is unfinished, in any step, while Proxmox
/// `is_away`: it may be gone for good. **That job is given up here**, and so is a stop
/// that nobody but the service asked for. Whoever runs it finds that it is not theirs any
/// more, and changes nothing after that; but a call that was made before may
/// still take effect. The caller has locked the system.
pub(crate) async fn may_be_forgotten(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    is_away: bool,
) -> anyhow::Result<Result<(), String>> {
    set_up::go_ahead(tx, system).await?;
    if leftover::is_under_way(&mut **tx, system).await? {
        let why = "a disk that a rebuild has left is being removed from its machine: try again in \
                   a minute";
        return Ok(Err(why.into()));
    }
    let job = jobs::unfinished(&mut **tx, system).await?;
    let kind = job.as_ref().map(|job| job.kind);
    let is_being_deleted = kind == Some(JobKind::Delete);
    let is_for_snapshot = kind.is_some_and(JobKind::is_for_snapshot);
    if is_for_snapshot && !is_away {
        let why = "a snapshot of the system is being worked on: wait until that has ended. If \
                   Proxmox or the platform's node does not answer for 10 minutes, the system can \
                   be forgotten all the same";
        return Ok(Err(why.into()));
    }
    if !is_being_deleted && !is_for_snapshot {
        let may: Option<bool> = sqlx::query_scalar(
            "SELECT kind = 'delete' AND state = 'failed'
             FROM jobs WHERE system_id = $1 AND finished_at IS NOT NULL
                 AND kind NOT IN ('stop', 'setup', 'snapshot', 'restore', 'drop_snapshot')
             ORDER BY finished_at DESC LIMIT 1",
        )
        .bind(system)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a deletion")?;
        if may != Some(true) {
            let why = "a system can be forgotten only once its deletion has failed";
            return Ok(Err(why.into()));
        }
    }
    let Some(job) = job else {
        return Ok(Ok(()));
    };
    if is_being_deleted && !is_away {
        let waits = job.error.as_deref();
        return Ok(Err(format!(
            "the system is still being deleted. It can be forgotten only if that fails, or if \
             Proxmox or the platform's node does not answer for 10 minutes. So far: {}",
            waits.unwrap_or("nothing has gone wrong")
        )));
    }
    let is_given_up = is_being_deleted || is_for_snapshot;
    if !is_given_up && !(job.kind == JobKind::Stop && reconcile::is_service(&job.actor)) {
        let why = "something else is being done with the system: wait until that has ended";
        return Ok(Err(why.into()));
    }
    sqlx::query(
        "UPDATE jobs SET state = 'failed', finished_at = clock_timestamp(), lease = NULL,
             lease_until = NULL
         WHERE id = $1 AND state = 'waiting'",
    )
    .bind(job.id)
    .execute(&mut **tx)
    .await
    .context("cannot give up a job")?;
    Ok(Ok(()))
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
