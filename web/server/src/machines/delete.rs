//! Destroys the machine of a system with all that is on it, and then forgets the
//! system.
//!
//! What may be destroyed is in [`super::on_proxmox`] and [`super::on_ec2`].
//!
//! **When a system is forgotten.** Only once its machine is gone. At AWS that is when
//! it has ended. Of a VM, Proxmox does not list it, and says that no guest has
//! its number. A VM that is merely out of sight, since somebody took it out of
//! the pool or a task on it was killed, keeps its row, and with it its VMID and
//! address. Only an admin can have it forgotten all the same, see
//! [`may_be_forgotten`].

use std::time::Duration;

use anyhow::Context;
use sqlx::{Postgres, Transaction};

use super::work::{internal, MachineWork, Tried};
use super::{leftover, set_up};
use crate::jobs::{self, Job, JobKind, Next, Phase, Running, To};
use crate::platforms::{self, Kind};
use crate::reconcile;
use crate::systems::{self, SystemId};

pub(super) const CHECK: &str = "check";
/// Going back.
pub(super) const KEEP: &str = "keep";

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
        let who = match platforms::kind_of(&mut **tx, system).await? {
            Some(Kind::Aws) => "AWS",
            _ => "Proxmox or the platform's node",
        };
        return Ok(Err(format!(
            "the system is still being deleted. It can be forgotten only if that fails, or if \
             {who} does not answer for 10 minutes. So far: {}",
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

impl MachineWork {
    /// Its VM is gone, or there never was one.
    pub(super) async fn forget_system(&self, job: &mut Running) -> Tried {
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
    pub(super) async fn keep(&self, job: &mut Running) -> Tried {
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
