//! Takes and deletes snapshots of a system, while it runs or not.
//!
//! **One task for each request.** A task at Proxmox may take hours, and nobody asks for
//! another one meanwhile, or after one that ended badly. Only a call of which no task is
//! known is made again, and only a few times: its answer was lost or was an error of
//! Proxmox itself ([`PveError::is_refusal`]), or Proxmox has forgotten the task. It is made
//! once the VM has no lock and no task of ours.
//!
//! **First a look at the VM, and only then the list of its snapshots.** Proxmox lists one
//! as `prepare` while it is being taken, and also for ever if that was cut off. It
//! becomes complete only with the lock (`__snapshot_commit` in `AbstractConfig.pm`). So
//! what the list says after a look without a lock stays so, and what it said before
//! proves nothing. That decides whether a deletion has `force`: see
//! [`MachineWork::force_for`].
//!
//! **Neither job waits for an administrator.** If a task leaves the VM locked, the job
//! ends and says so, and the next request goes on from there.

use std::collections::BTreeSet;
use std::future::Future;
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use super::rebuild;
use super::work::{refused, Place, Proven, STILL_BUSY};
use crate::jobs::{Job, JobKind, Next, Phase, Running, StepError, To};
use crate::machines::work::{forget, internal, is_enough, note, noted, waited, MachineWork, Tried};
use crate::machines::{Machine, MachineTiming};
use crate::platforms::FOR_SNAPSHOTS;
use crate::proxmox::{
    Force, ListedSnapshot, Marks, NotOurs, PveError, TaskState, Unfinished, Upid, Why,
};
use crate::snapshots::{self, Snapshot, SnapshotId, SnapshotState, SNAPSHOT};

const PREPARE: &str = "prepare";
const TAKE: &str = "take";
const DROP: &str = "drop";
/// Going back.
const TIDY: &str = "tidy";

/// What was asked of Proxmox: see [`Asked`].
const ASKED: &str = "asked";
/// Since when Proxmox has the VM locked.
pub(super) const LOCK: &str = "lock";
/// How often a VM was not proven to be ours, at the end.
const UNPROVEN: &str = "unproven";
/// How often Proxmox is asked for the same, if nobody knows what became of it.
const MOST_CALLS: u32 = 3;
/// Since when Proxmox has not answered.
const SILENT: &str = "an answer";

/// The locks that only a snapshot leaves, if it was cut off.
const LOCKS: [&str; 3] = ["snapshot", "snapshot-delete", "rollback"];

pub(super) const NOT_GRANTED: &str =
    "Snapshots are not switched on for this platform. An administrator can \
                           do that; Admin > Platforms > Check says how.";
const CANNOT: &str = "The storage of this system cannot take snapshots.";
const FULL: &str = "There is too little room left on the platform's storage to take a snapshot. \
                    Ask an administrator.";
pub(in crate::machines) const BUSY: &str =
    "Proxmox is busy with the machine, for example with a backup. Try again later.";
/// For a lock among [`LOCKS`]. Which one, and what to do, is for administrators.
pub(super) const LEFT: &str =
    "Proxmox is still busy with another snapshot of the machine, or was cut off at it. An \
     administrator has to look at the machine; then try again.";
const NOT_COMPLETE: &str = "The snapshot was cut off, so it is not complete. An administrator may \
                            have to unlock the machine in Proxmox first (`qm unlock`); then delete \
                            the snapshot.";
/// What was asked for may be done or not, or be done later.
const NO_ANSWER: &str =
    "Proxmox has not answered for a long time, so it is not known whether that \
                         was done. Look at the snapshots again when the platform is back.";
/// The same after [`MOST_CALLS`].
const NO_END: &str = "Proxmox was asked several times, and it is not known whether that was done. \
                      The reason is in the service's log.";
const NOT_DELETED: &str = "It could not be deleted. An administrator has to look at the machine; \
                           then delete it again.";

pub(in crate::machines) fn first(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => PREPARE,
        Phase::Back => TIDY,
    }
}

/// Only the first step has one. The others know whether a task is still running, however
/// long that takes, and end by themselves: see [`MachineWork::ends_without_answers`].
pub(in crate::machines) fn limit(job: &Job, timing: &MachineTiming) -> Option<Duration> {
    (job.step == PREPARE).then(|| prepare_limit(timing))
}

/// Long enough to say that the VM was locked all the time.
pub(super) fn prepare_limit(timing: &MachineTiming) -> Duration {
    timing.lock.saturating_add(Duration::from_secs(5 * 60))
}

/// What the job has asked Proxmox for, saved before and after the call. Not the note
/// `task` of [`MachineWork::act`], which other tasks have too.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Asked {
    /// How often. Without any, nothing at Proxmox has changed.
    pub(super) calls: u32,
    /// The rest is about the last one.
    pub(super) at: Option<DateTime<Utc>>,
    pub(super) upid: Option<Upid>,
    /// Proxmox refused the call itself, so that there is no task.
    pub(super) was_refused: bool,
    /// [`VmConfig::generation`](crate::proxmox::VmConfig::generation) before it.
    pub(super) generation: Option<String>,
}

pub(super) fn asked(job: &Job) -> Asked {
    noted(job, ASKED).unwrap_or_default()
}

/// How what was asked for last has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    /// Nothing was asked for, or no task of it is known.
    Unknown,
    Ok,
    Failed(Why),
}

pub(super) fn id(job: &Job) -> Result<SnapshotId, StepError> {
    let id = noted(job, SNAPSHOT).map(SnapshotId);
    id.ok_or_else(|| StepError::Fail("the job does not say which snapshot".into()))
}

fn silence() -> String {
    format!("waits for {SILENT}")
}

fn is_silence(error: NotOurs) -> bool {
    matches!(error, NotOurs::Pve(error) if error.is_transient())
}

/// Whether [`refused`] gives this as the reason because there was no answer. While a task
/// runs, or this service has trouble of its own, there is another one.
fn is_no_answer(reason: &str) -> bool {
    let without = [PveError::Unreachable, PveError::TimedOut];
    let without = without
        .into_iter()
        .chain((595..=599).map(PveError::Refused));
    without
        .filter(|error| error.is_transient())
        .any(|error| error.to_string() == reason)
}

/// What the owner is told of a call that did not do what it should.
fn refusal(kind: JobKind, end: End) -> StepError {
    let why = match end {
        End::Failed(why) => why.sentence(),
        // The task ended well, and somebody else came after it.
        End::Ok | End::Unknown => Why::Other.sentence(),
    };
    StepError::Fail(match kind {
        JobKind::DropSnapshot => format!("The snapshot was not deleted. {why}"),
        _ => format!("No snapshot was taken. {why}"),
    })
}

impl MachineWork {
    pub(in crate::machines) async fn snapshot(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            PREPARE => self.prepare_snapshot(job).await,
            TAKE => {
                let tried = self.take_snapshot(job).await;
                self.ends_without_answers(job, tried, NO_ANSWER).await
            }
            DROP => {
                let tried = self.drop_snapshot(job).await;
                self.ends_without_answers(job, tried, NO_ANSWER).await
            }
            TIDY => self.tidy_snapshot(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    /// Proxmox may be gone for good, and as long as there is a job the system can be neither
    /// deleted nor forgotten. Only the time without an answer counts, not that in which a
    /// task is known to run. `reason` is what is said then.
    pub(in crate::machines) async fn ends_without_answers(
        &self,
        job: &mut Running,
        tried: Tried,
        reason: &str,
    ) -> Tried {
        let is_silent = matches!(&tried, Err(StepError::Retry(reason)) if is_no_answer(reason));
        if !is_silent {
            if noted::<serde_json::Value>(job, &silence()).is_some() {
                forget(job, &silence());
                if tried.is_err() {
                    // The error would forget that.
                    job.save().await?;
                }
            }
            return tried;
        }
        if waited(job, SILENT) >= self.state().machine_timing.lock {
            return Err(StepError::Fail(reason.into()));
        }
        // The error would forget since when.
        job.save().await?;
        tried
    }

    /// Changes nothing at Proxmox, and asks for all that would be in the way.
    async fn prepare_snapshot(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let pool = self.platform(&machine).await?.pool.clone();
        let proven = self.look_for_long(job, &machine).await?;
        let proxmox = &proven.proxmox;
        match proxmox.permissions_on(&format!("/pool/{pool}")).await {
            Ok(granted) if granted.contains(FOR_SNAPSHOTS) => {}
            Ok(_) => return Err(StepError::Fail(NOT_GRANTED.into())),
            Err(error) => return Err(refused(job, error.into()).await),
        }
        if job.kind == JobKind::DropSnapshot {
            return Ok(To::Step(DROP).into());
        }
        let machine = self.settled(&machine, proven.config()).await?;
        self.save_unknown(&machine, None, proven.config()).await?;
        rebuild::is_as_saved(&machine, proven.config())?;
        match proxmox.can_snapshot(&proven.owned).await {
            Ok(true) => {}
            Ok(false) => return Err(StepError::Fail(CANNOT.into())),
            Err(error) => return Err(refused(job, error.into()).await),
        }
        self.has_room(job, &proven).await?;
        let there = match proxmox.snapshots(&proven.owned).await {
            Ok(there) => there,
            Err(error) => return Err(refused(job, error.into()).await),
        };
        // Somebody has deleted them in Proxmox.
        let known = snapshots::list(&self.state().pool, job.system).await;
        for one in known.map_err(internal)? {
            if one.state == SnapshotState::Ready && there.find(&one.id.name()).is_none() {
                let removed = snapshots::remove(&self.state().pool, one.id).await;
                removed.map_err(internal)?;
            }
        }
        Ok(To::Step(TAKE).into())
    }

    /// Whether a tenth of each storage with a disk of the VM is free. A full one would
    /// stop the systems of everybody.
    async fn has_room(&self, job: &mut Running, proven: &Proven) -> Result<(), StepError> {
        let disks = ["scsi0", "scsi1"].map(|slot| proven.config().volume(slot));
        let storages: BTreeSet<_> = disks.iter().flatten().map(|disk| disk.storage()).collect();
        for storage in storages {
            let node = &proven.owned.expected().node;
            match proven.proxmox.storage(node, &storage).await {
                Ok(state) => {
                    if let (Some(free), Some(total)) = (state.free, state.total) {
                        if free.saturating_mul(10) < total {
                            return Err(StepError::Fail(FULL.into()));
                        }
                    }
                }
                // One that the token may not ask about.
                Err(PveError::Denied) => {}
                Err(error) => return Err(refused(job, error.into()).await),
            }
        }
        Ok(())
    }

    async fn take_snapshot(&self, job: &mut Running) -> Tried {
        let id = id(job)?;
        let machine = self.machine(job.system).await?;
        let (end, proven, listed) = self.found(job, &machine, id).await?;
        match (listed, end) {
            (Some(one), _) if one.unfinished.is_none() => {
                let mut tx = self.begin().await?;
                let saved = snapshots::set_ready(&mut *tx, id).await;
                saved.map_err(internal)?;
                Ok(self.over(tx))
            }
            (Some(one), end) => {
                // The tidying up after this very call was cut off. `__snapshot_commit` is the
                // last thing that its task does, so one that has failed made none complete
                // (`snapshot_create` in `AbstractConfig.pm`), and nobody has asked for a
                // deletion since: a system has one job at a time.
                let asked = asked(job);
                let is_own_failure = asked.calls == 1
                    && asked.upid.is_some()
                    && matches!(end, End::Failed(_))
                    && one.unfinished == Some(Unfinished::Deleting);
                if is_own_failure {
                    let saved = snapshots::set_never_complete(&self.state().pool, id).await;
                    saved.map_err(internal)?;
                }
                Err(StepError::Fail(NOT_COMPLETE.into()))
            }
            (None, End::Unknown) => {
                let proxmox = &proven.proxmox;
                let name = id.name();
                let call = proxmox.take_snapshot(&proven.owned, &name);
                self.ask(job, &proven, call).await?;
                Ok(To::Again(Duration::ZERO).into())
            }
            (None, end) => Err(refusal(job.kind, end)),
        }
    }

    async fn drop_snapshot(&self, job: &mut Running) -> Tried {
        let id = id(job)?;
        let machine = self.machine(job.system).await?;
        let (end, proven, listed) = self.found(job, &machine, id).await?;
        let Some(listed) = listed else {
            let mut tx = self.begin().await?;
            let removed = snapshots::remove(&mut *tx, id).await;
            removed.map_err(internal)?;
            return Ok(self.over(tx));
        };
        if end != End::Unknown {
            return Err(match listed.unfinished {
                Some(_) => StepError::Fail(NOT_DELETED.into()),
                None => refusal(job.kind, end),
            });
        }
        let row = snapshots::find(&self.state().pool, job.system, id).await;
        let row = row.map_err(internal)?;
        let row = row.ok_or_else(|| StepError::Fail("the snapshot is not known".into()))?;
        let force = self.force_for(&row, &listed).await?;
        let proxmox = &proven.proxmox;
        let name = id.name();
        let call = proxmox.drop_snapshot(&proven.owned, &name, force);
        self.ask(job, &proven, call).await?;
        Ok(To::Again(Duration::ZERO).into())
    }

    /// **`listed` must be from after a look that found no lock and no task.** Whether the
    /// deletion that follows at once is to pass over disks that have no snapshot, which
    /// is right only for one that was never complete. That is saved here, right before the
    /// call: from then on Proxmox says no more than that it is being deleted.
    async fn force_for(&self, row: &Snapshot, listed: &ListedSnapshot) -> Result<Force, StepError> {
        let pool = &self.state().pool;
        match listed.unfinished {
            // Whatever was thought of it before.
            None => {
                let saved = snapshots::set_ready(pool, row.id).await;
                saved.map_err(internal)?;
                Ok(Force::No)
            }
            Some(Unfinished::Taking) => {
                let saved = snapshots::set_never_complete(pool, row.id).await;
                saved.map_err(internal)?;
                Ok(Force::NeverComplete)
            }
            // Or it is known from the taking.
            Some(_) if row.never_complete => Ok(Force::NeverComplete),
            Some(_) => Ok(Force::No),
        }
    }

    /// How the last call ended, and what Proxmox lists under the snapshot's name. If no
    /// end is known, that is from after a look at the VM: so another call may follow, and
    /// what is unfinished will not become complete. Otherwise none follows, and a lock
    /// that the task has left is not waited for.
    async fn found(
        &self,
        job: &mut Running,
        machine: &Machine,
        id: SnapshotId,
    ) -> Result<(End, Proven, Option<ListedSnapshot>), StepError> {
        let end = self.asked_end(job, machine).await?;
        let proven = match end {
            End::Unknown => self.look_for_long(job, machine).await?,
            _ => self.prove(job, machine, Marks::Tags).await?,
        };
        match proven.proxmox.snapshots(&proven.owned).await {
            Ok(all) => {
                let listed = all.find(&id.name()).cloned();
                Ok((end, proven, listed))
            }
            Err(error) => Err(refused(job, error.into()).await),
        }
    }

    /// As [`Self::look`], but fails once Proxmox has had the VM locked for too long.
    pub(in crate::machines) async fn look_for_long(
        &self,
        job: &mut Running,
        machine: &Machine,
    ) -> Result<Proven, StepError> {
        let proven = self.look_past_lock(job, machine, Marks::Tags).await?;
        self.not_locked_for_long(job, machine, &proven).await?;
        Ok(proven)
    }

    /// Fails while Proxmox has the VM locked, and for good once that is too long.
    pub(super) async fn not_locked_for_long(
        &self,
        job: &mut Running,
        machine: &Machine,
        proven: &Proven,
    ) -> Result<(), StepError> {
        let most = self.state().machine_timing.lock;
        self.not_locked_for(job, machine, proven, most).await
    }

    /// The same, if `most` is too long.
    pub(super) async fn not_locked_for(
        &self,
        job: &mut Running,
        machine: &Machine,
        proven: &Proven,
        most: Duration,
    ) -> Result<(), StepError> {
        let Some(lock) = proven.config().lock.as_deref() else {
            forget(job, &format!("waits for {LOCK}"));
            self.forget_lock(machine).await?;
            return Ok(());
        };
        if waited(job, LOCK) < most {
            // The error would forget since when.
            job.save().await?;
            return Err(StepError::Retry(BUSY.into()));
        }
        let was_left = self.save_lock(machine, lock).await?;
        Err(StepError::Fail(if was_left { LEFT } else { BUSY }.into()))
    }

    /// For an administrator, if it is one that a snapshot leaves, and says whether it is.
    /// Nothing is said of others: a backup takes its lock away itself.
    pub(super) async fn save_lock(&self, machine: &Machine, lock: &str) -> Result<bool, StepError> {
        let was_left = LOCKS.contains(&lock);
        if was_left {
            self.save_any_lock(machine, lock).await?;
        }
        Ok(was_left)
    }

    /// Any lock that is waited for until it is gone. Says when it was seen first.
    pub(super) async fn save_any_lock(
        &self,
        machine: &Machine,
        lock: &str,
    ) -> Result<DateTime<Utc>, StepError> {
        let since = sqlx::query_scalar(
            "UPDATE machines SET seen_lock = CASE WHEN seen_lock ->> 'name' = $2 THEN seen_lock
                 ELSE jsonb_build_object('name', $2::text, 'at', now()) END
             WHERE system_id = $1 RETURNING (seen_lock ->> 'at')::timestamptz",
        )
        .bind(machine.system)
        .bind(lock)
        .fetch_one(&self.state().pool)
        .await;
        since
            .context("cannot save that a machine is locked")
            .map_err(internal)
    }

    /// Makes the call that begins the one task, and does not wait for that. `call` is not
    /// awaited yet, as for [`Self::act`]. Fails after [`MOST_CALLS`] of which no end is known.
    pub(super) async fn ask(
        &self,
        job: &mut Running,
        proven: &Proven,
        call: impl Future<Output = Result<Upid, NotOurs>>,
    ) -> Result<(), StepError> {
        let before = asked(job);
        if before.calls >= MOST_CALLS {
            return Err(StepError::Fail(NO_END.into()));
        }
        let mut asked = Asked {
            calls: before.calls + 1,
            at: Some(Utc::now()),
            generation: proven.config().generation.clone(),
            ..Asked::default()
        };
        note(job, ASKED, &asked);
        // Saves that too: whoever finds the job after a crash knows that there was one.
        job.act_now().await?;
        match call.await {
            Ok(task) => asked.upid = Some(task),
            Err(NotOurs::Pve(error)) if error.is_refusal() => asked.was_refused = true,
            // Nobody knows, and then the next try looks.
            Err(error @ NotOurs::Pve(_)) => return Err(StepError::Retry(error.to_string())),
            // The VM was not proven to be ours right before it, so it was not made.
            Err(error) => {
                job.answered();
                note(job, ASKED, &before);
                job.save().await?;
                return Err(refused(job, error).await);
            }
        }
        job.answered();
        note(job, ASKED, &asked);
        job.save().await
    }

    /// How what was asked for last has ended. Waits for a task that runs, as long as a
    /// job may at a time.
    pub(super) async fn asked_end(
        &self,
        job: &mut Running,
        machine: &Machine,
    ) -> Result<End, StepError> {
        let asked = asked(job);
        if asked.was_refused {
            return Ok(End::Failed(Why::Other));
        }
        let Some(task) = asked.upid else {
            return Ok(End::Unknown);
        };
        let Place { proxmox, expected } = self.place(machine).await?;
        let timing = self.state().machine_timing;
        let begun = Instant::now();
        loop {
            match proxmox.task_if_known(&expected.node, &task).await {
                Ok(None) => return Ok(End::Unknown),
                Ok(Some(TaskState::Ok)) => return Ok(End::Ok),
                Ok(Some(TaskState::Failed { why })) => return Ok(End::Failed(why)),
                Ok(Some(TaskState::Running)) if begun.elapsed() >= timing.task_most => {
                    return Err(StepError::Retry(STILL_BUSY.into()))
                }
                Ok(Some(TaskState::Running)) => tokio::time::sleep(timing.task).await,
                Err(error) => return Err(refused(job, error.into()).await),
            }
        }
    }

    /// Makes the row say what there is, also if the VM is locked. It never fails, and does
    /// not look for tasks: one that is still being taken may be shown as broken. Without an
    /// answer it ends after a while, as if the VM could not be proven to be ours.
    async fn tidy_snapshot(&self, job: &mut Running) -> Tried {
        let id = id(job)?;
        let is_new = job.kind == JobKind::Snapshot;
        if is_new && asked(job).calls == 0 {
            let mut tx = self.begin().await?;
            let removed = snapshots::remove(&mut *tx, id).await;
            removed.map_err(internal)?;
            return Ok(self.over(tx));
        }
        let machine = self.machine(job.system).await?;
        let Place { proxmox, expected } = self.place(&machine).await?;
        // Before the list, or the task could do its work in between.
        let has_ended = match asked(job) {
            Asked {
                was_refused: true, ..
            } => true,
            Asked {
                upid: Some(task), ..
            } => {
                let ended = proxmox.task_if_known(&expected.node, &task).await;
                matches!(ended, Ok(Some(TaskState::Ok | TaskState::Failed { .. })))
            }
            _ => false,
        };
        let found = match proxmox.prove(&expected, Marks::Tags).await {
            Ok(owned) => {
                if let Some(lock) = &owned.config().lock {
                    self.save_lock(&machine, lock).await?;
                }
                proxmox.snapshots(&owned).await.map_err(NotOurs::from)
            }
            Err(error) => Err(error),
        };
        let listed = match found {
            Ok(all) => Some(all.find(&id.name()).cloned()),
            Err(NotOurs::Pve(error))
                if error.is_transient() && job.step_age() < self.state().machine_timing.lock =>
            {
                return Err(StepError::Retry(error.to_string()))
            }
            // A listing can be wrong for a moment.
            Err(error) if !is_silence(error) && !is_enough(job, UNPROVEN).await? => {
                return Err(StepError::Retry(error.to_string()))
            }
            Err(_) => None,
        };
        let mut tx = self.begin().await?;
        let saved = match listed {
            Some(None) if has_ended => snapshots::remove(&mut *tx, id).await,
            // It may still come: a row that is forgotten too early leaves a snapshot that
            // nobody knows, and that is in the way of every rebuild.
            Some(None) if !is_new => Ok(()),
            Some(Some(one)) if one.unfinished.is_none() => snapshots::set_ready(&mut *tx, id).await,
            Some(Some(_)) => snapshots::set_broken(&mut *tx, id).await,
            // Nobody can say whether there is one now, or will be.
            _ if is_new => snapshots::set_broken(&mut *tx, id).await,
            _ => Ok(()),
        };
        saved.map_err(internal)?;
        Ok(self.over(tx))
    }

    /// The end of the job. What the VM does was not looked at meanwhile.
    pub(super) fn over(&self, tx: Transaction<'static, Postgres>) -> Next {
        let wake = self.state().wake_reconcile.clone();
        Next {
            to: To::Done,
            tx: Some(tx),
            after: Some(Box::new(move || wake.notify_one())),
        }
    }
}
