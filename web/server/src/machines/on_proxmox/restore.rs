//! Takes a system back to its newest snapshot. What was written since is lost, so all that
//! can be found out before is asked while the system still runs.
//!
//! **A machine with disks of two moments is never started.** `machines.restore_unfinished`
//! is committed before Proxmox is asked for anything, together with the end of [`OFF`],
//! and [`MachineWork::runs`] reads it right before each start. The mark goes in two ways
//! only: the end of the way back was seen to be good, or there is a proof that nothing was
//! touched, see [`is_untouched`].
//!
//! **One task for each request.** Another call is made only if nobody knows how the last one
//! ended, and only after a look at the VM that found no task and no lock: so it has ended.
//! Going back twice does no harm, as the system was not started in between, and there is no
//! newer snapshot. If the VM is of another generation than before the call, it went back,
//! whatever was said of that: see [`Since`].
//!
//! No step waits for an administrator. Going back always ends by itself: with the system
//! as it was before, or off and marked.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

use super::snapshot::{asked, Asked, End};
use super::work::{refused, Proven, Unused};
use super::{rebuild, snapshot};
use crate::jobs::{Job, Next, Phase, Running, StepError, To};
use crate::machines::work::{
    failed, forget, internal, note, noted, waited, MachineWork, Off, Tried,
};
use crate::machines::{power, Machine, MachineTiming, Power};
use crate::platforms::FOR_SNAPSHOTS;
use crate::proxmox::{self, Change, Marks, SnapshotName, Snapshots, VmConfig, Why};
use crate::snapshots;
use crate::systems::{self, SystemId};
use crate::updates;

const PREPARE: &str = "prepare";
const OFF: &str = "off";
const ROLL_BACK: &str = "roll_back";
/// It went back. Whether the machine is as it should be shows here.
const CHECK: &str = "check";
/// It is of one moment again.
const START: &str = "start";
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
/// Whether the machine went back, and is of one moment.
const WENT_BACK: &str = "went_back";
/// The [`VmConfig::generation`](crate::proxmox::VmConfig::generation) while another rollback
/// had the VM locked, after this job's own was over. Empty if the VM has none.
const OTHER_FROM: &str = "other_from";
/// Whether this job has started the VM again already.
const STARTED: &str = "started";

/// What Proxmox writes before a rollback touches the first disk.
const ROLLBACK_LOCK: &str = "rollback";

/// How long the machine is tried to be started, whether it went back or not.
const START_MOST: Duration = Duration::from_secs(10 * 60);

const GONE: &str = "that snapshot is no longer in Proxmox";
const NOT_COMPLETE: &str = "that snapshot is not complete";
const NEWER: &str = "somebody has taken a newer snapshot of the machine in Proxmox. An \
                     administrator has to delete that one there first";
const SWITCHED_ON: &str = "somebody has switched the machine on in Proxmox";
const NO_ANSWER: &str = "Proxmox has not answered for a long time";
const OTHER_CUT_OFF: &str = "another rollback of the machine, begun in Proxmox, was cut off";
const NOT_AS_IT_WAS: &str = "the machine went back, but is not as it was when the snapshot was \
                             taken";
const NOT_STARTED: &str = "The system went back, but could not be started.";
const OTHER_PARENT: &str = "an administrator has gone back to another snapshot in Proxmox";

pub(in crate::machines) fn first(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => PREPARE,
        Phase::Back => RESTART,
    }
}

/// The others end by themselves.
pub(in crate::machines) fn limit(job: &Job, timing: &MachineTiming) -> Option<Duration> {
    match job.step.as_str() {
        PREPARE => Some(snapshot::prepare_limit(timing)),
        OFF => Some(Duration::from_secs(10 * 60)),
        _ => None,
    }
}

/// Whether the system went back and is being started. One that was stopped is not.
pub(in crate::machines) fn is_starting(job: &Job) -> bool {
    job.phase == Phase::Forward && job.step == START && noted(job, WAS_STOPPED) != Some(true)
}

/// What a try has found out about the last call to go back.
#[derive(Default)]
struct Found {
    end: Option<End>,
    /// The VM's lock, if it was looked at after that end, and when the answer was here.
    lock: Option<(Option<String>, DateTime<Utc>)>,
    since: Since,
}

/// What the VM's generation says of the time since the last call. Proxmox makes a new one
/// with the last write of a rollback, which also takes the lock away (`snapshot_rollback` in
/// `AbstractConfig.pm`). An error may follow even that.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Since {
    /// It was not looked at, or the VM has none.
    #[default]
    Unknown,
    /// No rollback came to its end.
    Same,
    /// One did.
    Other,
}

impl Since {
    fn of(before: &Option<String>, now: &Option<String>) -> Since {
        match (before, now) {
            (None, None) => Since::Unknown,
            _ if before == now => Since::Same,
            _ => Since::Other,
        }
    }
}

/// Notes a rollback that has the VM locked, though this job's own is over.
fn note_other(job: &mut Running, config: &VmConfig) {
    if config.lock.as_deref() == Some(ROLLBACK_LOCK) {
        note(job, OTHER_FROM, &Vec::from_iter(&config.generation));
    }
}

/// Only for a machine whose disks were all of one moment before.
fn unchanged(reason: &str) -> String {
    format!("Nothing was changed: {reason}")
}

impl MachineWork {
    pub(in crate::machines) async fn restore_snapshot(&self, job: &mut Running) -> Tried {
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
            CHECK => {
                let tried = self.is_whole(job).await;
                self.ends_without_answers(job, tried, NO_ANSWER).await
            }
            START => self.start_whole(job).await,
            RESTART => self.restart_unchanged(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    /// Changes nothing. The system still runs, and goes on if anything is not so.
    async fn may_go_back(&self, job: &mut Running) -> Tried {
        let id = snapshot::id(job)?;
        let name = id.name();
        let machine = self.machine(job.system).await?;
        let pool = self.platform(&machine).await?.pool.clone();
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
        let changed = self.changed_since(job, proven, name).await?;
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

    /// The names of the settings that are not those of the snapshot.
    async fn changed_since(
        &self,
        job: &mut Running,
        proven: &Proven,
        name: &SnapshotName,
    ) -> Result<BTreeSet<String>, StepError> {
        let (proxmox, owned) = (&proven.proxmox, &proven.owned);
        let then = proxmox.settings_of(owned, name).await;
        let now = proxmox.settings(owned).await;
        match (then, now) {
            (Ok(then), Ok(now)) => Ok(then.differences(&now)),
            (Err(error), _) | (_, Err(error)) => Err(refused(job, error.into()).await),
        }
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
        let has_acted = match self.power_off(job, &machine, Marks::Tags, how).await {
            // Locked only now. The next step waits for that, and starts the system again.
            Err(StepError::Retry(_)) if self.is_off(job, &machine).await => false,
            tried => tried?,
        };
        if has_acted {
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

    /// Asks Proxmox once, and waits for the end. Whatever fails here for good, this decides
    /// whether the mark stays.
    async fn roll_back(&self, job: &mut Running) -> Tried {
        if let Some(reason) = noted::<String>(job, GAVE_UP) {
            return Err(StepError::Fail(reason));
        }
        let mut found = Found::default();
        let tried = self.asks_to_go_back(job, &mut found).await;
        match self.ends_without_answers(job, tried, NO_ANSWER).await {
            Err(StepError::Fail(reason)) => self.gives_up(job, reason, &found).await,
            tried => tried,
        }
    }

    async fn asks_to_go_back(&self, job: &mut Running, found: &mut Found) -> Tried {
        let name = snapshot::id(job)?.name();
        let machine = self.machine(job.system).await?;
        let end = self.asked_end(job, &machine).await?;
        found.end = Some(end);
        if end == End::Ok {
            return Ok(To::Step(CHECK).into());
        }
        // No task runs any more after this, whoever has begun it.
        let proven = self.look_past_lock(job, &machine, Marks::Tags).await?;
        let lock = proven.config().lock.clone();
        found.lock = Some((lock.clone(), Utc::now()));
        match &lock {
            Some(lock) => drop(self.save_lock(&machine, lock).await?),
            None => self.forget_lock(&machine).await?,
        }
        let fail = |reason: &str| Err(StepError::Fail(reason.into()));
        let before = asked(job);
        if before.calls > 0 {
            found.since = Since::of(&before.generation, &proven.config().generation);
        }
        // If another one runs, `check` waits for it.
        if found.since == Since::Other {
            note_other(job, proven.config());
            // An error would forget it.
            job.save().await?;
            let all = match proven.proxmox.snapshots(&proven.owned).await {
                Ok(all) => all,
                Err(error) => return Err(refused(job, error.into()).await),
            };
            // Or somebody else went back to another one.
            return match all.parent.as_deref() == Some(name.as_str()) {
                true => Ok(To::Step(CHECK).into()),
                false => fail(OTHER_PARENT),
            };
        }
        if let End::Failed(why) = end {
            return fail(why.sentence());
        }
        // Only a rollback that was cut off leaves it, or one that Proxmox does not list.
        if lock.as_deref() == Some(ROLLBACK_LOCK) {
            return fail(snapshot::LEFT);
        }
        self.not_locked_for_long(job, &machine, &proven).await?;
        if self.power(job, &proven).await? == proxmox::Power::Running {
            return fail(SWITCHED_ON);
        }
        let proxmox = &proven.proxmox;
        match proxmox.snapshots(&proven.owned).await {
            Ok(all) => can_go_back_to(&all, &name)?,
            Err(error) => return Err(refused(job, error.into()).await),
        }
        let call = proxmox.roll_back(&proven.owned, &name);
        self.ask(job, &proven, call).await?;
        Ok(To::Again(Duration::ZERO).into())
    }

    async fn gives_up(&self, job: &mut Running, reason: String, found: &Found) -> Tried {
        let is_whole = is_untouched(
            noted(job, WAS_UNFINISHED) != Some(false),
            &asked(job),
            found,
            self.state().machine_timing.untouched,
        );
        let busy_since = match &found.lock {
            Some((Some(lock), _)) if is_whole && !self.stays_off(job).await? => {
                let machine = self.machine(job.system).await?;
                Some(self.save_any_lock(&machine, lock).await?)
            }
            _ => None,
        };
        let reason = match (is_whole, busy_since) {
            (true, Some(since)) => unchanged(&while_busy(&reason, since)),
            (true, None) => unchanged(&reason),
            (false, _) => {
                tracing::error!(
                    "system {}: going back to a snapshot was cut off: {reason}. Its disks may be \
                     of two moments, and it is not started until it went back",
                    job.system.0
                );
                reason
            }
        };
        note(job, GAVE_UP, &reason);
        // Committed with the job, or not at all: whoever has lost it changes no mark.
        let mut tx = self.begin().await?;
        mark(&mut tx, job.system, !is_whole).await?;
        Ok(Next {
            to: To::Again(Duration::ZERO),
            tx: Some(tx),
            after: None,
        })
    }

    /// Proxmox said that all went well. Whether the machine is the one of then is looked at
    /// all the same, and only then is it of one moment again.
    async fn is_whole(&self, job: &mut Running) -> Tried {
        let name = snapshot::id(job)?.name();
        let machine = self.machine(job.system).await?;
        let proven = self.look_past_lock(job, &machine, Marks::Tags).await?;
        // A backup may have begun meanwhile. The system is off then already.
        let most = match self.waits_for(&machine, &proven).await? {
            true => self.state().machine_timing.busy,
            false => self.state().machine_timing.lock,
        };
        note_other(job, proven.config());
        // Saves that too, if there is a lock.
        self.not_locked_for(job, &machine, &proven, most).await?;
        let config = proven.config();
        // Without its lock it was over, or somebody took that away.
        if let Some(before) = noted::<Vec<String>>(job, OTHER_FROM) {
            if Since::of(&before.into_iter().next(), &config.generation) != Since::Other {
                return Err(StepError::Fail(OTHER_CUT_OFF.into()));
            }
        }
        let is_own =
            |slot: &str, own: &Option<_>| own.is_some() && config.volume(slot) == own.as_ref();
        let has_its_own = is_own("scsi0", &machine.os_volume)
            && is_own("scsi1", &machine.data_volume)
            && !config.has_pending_disk();
        let changed = self.changed_since(job, &proven, &name).await?;
        if !has_its_own || !changed.is_empty() {
            let names = Vec::from_iter(changed).join(", ");
            tracing::error!(
                "platform {:?}: the machine of system {} went back to a snapshot, but its disks \
                 or settings are not those of then ({names})",
                machine.platform_name,
                job.system.0
            );
            return Err(StepError::Fail(NOT_AS_IT_WAS.into()));
        }
        // Those that this service sets are of then now, and may have been others.
        let changes = [
            Change::Protection(true),
            Change::Cores(machine.cores as u32),
            Change::MemoryMib(machine.memory_mib as u32),
        ];
        let call = proven.proxmox.configure(&proven.owned, &changes);
        self.act(job, "setting up the machine", &proven, call)
            .await?;
        note(job, WENT_BACK, &true);
        let mut tx = self.begin().await?;
        mark(&mut tx, job.system, false).await?;
        let forgotten = updates::forget(&mut tx, job.system).await;
        forgotten.map_err(internal)?;
        Ok(Next {
            to: To::Step(START),
            tx: Some(tx),
            after: None,
        })
    }

    /// The system does what it did before. If it cannot be started it is one that is stopped.
    async fn start_whole(&self, job: &mut Running) -> Tried {
        if self.stays_off(job).await? {
            return Ok(self.over(self.saved(job.system, Power::Stopped).await?));
        }
        let machine = self.machine(job.system).await?;
        let is_long = waited(job, START) >= START_MOST;
        // An error would forget since when.
        job.save().await?;
        match self.runs_again(job, &machine).await {
            Err(StepError::Retry(reason)) if self.is_busy(job, &machine).await => {
                // Once it is not, there is time for a few tries.
                forget(job, &format!("waits for {START}"));
                job.save().await?;
                Err(StepError::Retry(reason))
            }
            Err(StepError::Retry(reason)) if !is_long => Err(StepError::Retry(reason)),
            Err(StepError::Retry(reason) | StepError::Fail(reason)) => {
                tracing::error!(
                    "platform {:?}: the machine of system {} went back to a snapshot, and could \
                     not be started: {reason}",
                    machine.platform_name,
                    job.system.0
                );
                Err(StepError::Fail(NOT_STARTED.into()))
            }
            tried => tried,
        }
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
        if noted(job, WENT_BACK) == Some(true) {
            // It was tried long enough.
            return match self.does(job, &machine).await {
                Ok(power) => Ok(self.over(self.saved(job.system, power).await?)),
                Err(_) => Ok(self.end()),
            };
        }
        let is_long = waited(job, RESTART) >= START_MOST;
        // An error would forget since when.
        job.save().await?;
        match self.runs_again(job, &machine).await {
            Err(StepError::Retry(reason)) if self.is_busy(job, &machine).await => {
                // Once it is not, there is time for a few tries.
                forget(job, &format!("waits for {RESTART}"));
                job.save().await?;
                Err(StepError::Retry(reason))
            }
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

    async fn stays_off(&self, job: &Job) -> Result<bool, StepError> {
        let is_blocked = systems::is_owner_blocked(&self.state().pool, job.system).await;
        Ok(noted(job, WAS_STOPPED) == Some(true) || is_blocked.map_err(internal)?)
    }

    async fn runs_again(&self, job: &mut Running, machine: &Machine) -> Tried {
        if self.stays_off(job).await? {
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

    /// Whether the VM has a lock that goes away by itself, and saves it for an administrator.
    /// The lock of a snapshot may have been left there.
    async fn waits_for(&self, machine: &Machine, proven: &Proven) -> Result<bool, StepError> {
        match proven.config().lock.as_deref() {
            Some(lock) if !self.save_lock(machine, lock).await? => {
                self.save_any_lock(machine, lock).await?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Whether Proxmox has the VM locked, and has not for too long.
    async fn is_busy(&self, job: &mut Running, machine: &Machine) -> bool {
        // Before that the VM was not switched off.
        if noted::<String>(job, GAVE_UP).is_none() && noted(job, WENT_BACK) != Some(true) {
            return false;
        }
        let Ok(proven) = self.prove(job, machine, Marks::Tags).await else {
            return false;
        };
        let Some(lock) = &proven.config().lock else {
            return false;
        };
        // Only a hint.
        let _ = self.save_any_lock(machine, lock).await;
        waited(job, snapshot::LOCK) < self.state().machine_timing.busy
    }

    async fn is_off(&self, job: &mut Running, machine: &Machine) -> bool {
        matches!(self.does(job, machine).await, Ok(Power::Stopped))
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

/// Whether there is a proof that this job has touched no disk of a machine that was of one
/// moment before. Without a call that is so. After one call there are three proofs, and none
/// after two, since nobody knows how the first one ended. None counts if a rollback came to
/// its end since:
///
/// - Proxmox refused the call itself.
/// - The task ended with the words that are said only before the first change. No other words
///   prove anything: they come between two disks as well.
/// - The task ended badly, and the VM has no lock, soon after the call. Proxmox locks it
///   before it touches the first disk, and leaves the lock after every error from then on
///   (`snapshot_rollback` in `AbstractConfig.pm`). Later somebody may have taken it away.
///   The last write takes it away too, so the VM must also be of the same generation.
fn is_untouched(was_unfinished: bool, asked: &Asked, found: &Found, untouched: Duration) -> bool {
    let lock = found.lock.as_ref();
    let is_cut_off = lock.is_some_and(|(lock, _)| lock.as_deref() == Some(ROLLBACK_LOCK));
    if was_unfinished || is_cut_off || found.since == Since::Other {
        return false;
    }
    if asked.calls == 0 {
        return true;
    }
    let (Some(End::Failed(why)), Some((lock, seen)), 1) = (found.end, lock, asked.calls) else {
        return false;
    };
    if asked.was_refused || why.is_before_the_first_change() {
        return true;
    }
    // A clock that went backwards proves nothing.
    let passed = asked.at.and_then(|at| (*seen - at).to_std().ok());
    lock.is_none() && found.since == Since::Same && passed.is_some_and(|passed| passed <= untouched)
}

/// What the owner reads while the system waits to be started again. A lock that the reason
/// speaks of is named once.
fn while_busy(reason: &str, since: DateTime<Utc>) -> String {
    let is_about_that = [snapshot::BUSY, Why::Locked.sentence(), Why::Busy.sentence()];
    let reason = match is_about_that.contains(&reason) {
        true => String::new(),
        false => format!("{} ", reason.trim_end_matches(" Try again later.")),
    };
    let since = since.format("%Y-%m-%d %H:%M UTC");
    format!(
        "{reason}Proxmox has been busy with the machine since {since}, for example with a backup. \
         The system starts again as soon as that is done."
    )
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
