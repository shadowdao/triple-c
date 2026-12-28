//! Gives a system a new machine, and keeps its data.
//!
//! The VM stays the same guest. Only its OS disk is replaced, by a new copy of
//! the platform's template, and the machine enrols afresh.
//!
//! **The data disk is somebody's only copy of their work.** Nothing here names
//! `scsi1` in a change, and each change is preceded by a look at it: unless it is
//! in its slot, with nothing pending, nothing at all is changed. The VM is never
//! told that the disk is a new one, which it could format.
//!
//! **No volume is destroyed here.** The job ends once the system has one of the two
//! machines, and leaves the other's OS disk to [`leftover`], by its name: the old
//! one, or the copy that this job has seen in its slot. A copy that it never saw
//! is not guessed at.
//!
//! **There are always two machines to choose from.** The old one's disk and its
//! credential stay good until [`ACTIVATE`], which decides for the new one, for
//! good. Everything before that goes back to the old one.

use std::time::Duration;

use anyhow::Context;
use serde_json::json;
use sqlx::{Postgres, Transaction};

use super::leftover;
use super::work::{is_of, is_unlocked, refused, unknown_disk, Place, Proven, Unused, IMAGE};
use crate::activity::Actor;
use crate::error::ApiError;
use crate::jobs::{self, Job, JobKind, Next, Phase, Running, StepError, To};
use crate::machines::set_up::{self, SET_UP};
use crate::machines::work::{internal, note, noted, shut_out, MachineWork, Off, Tried};
use crate::machines::{self, power, Machine, Needs, Power, Wanted};
use crate::platforms;
use crate::proxmox::{self, Change, Marks, NotOurs, VmConfig, Vmid, VolumeId};
use crate::snapshots;
use crate::systems::{self, CredentialId, System};
use crate::updates;

const PREPARE: &str = "prepare";
const OFF: &str = "off";
const REPLACE: &str = "replace";
const START: &str = "start";
const ENROL: &str = "enrol";
const VERIFY: &str = "verify";
const ACTIVATE: &str = "activate";
const SHUT_OUT: &str = "shut_out";
const RESTORE: &str = "restore";
const RESTART: &str = "restart";

// What is noted in the job, besides [`IMAGE`]. The first two when it is asked for.
/// The system's active credential then: that of the old machine.
const OLD_CREDENTIAL: &str = "old_credential";
/// Whether the system was stopped then.
const WAS_STOPPED: &str = "was_stopped";
/// Whether anything was changed that has to be put back.
const HAS_BEGUN: &str = "has_begun";
/// Whether a copy of the template's disk was asked for.
const ASKED: &str = "os_asked";
/// The volume that the copy got.
const NEW_OS: &str = "new_os";
/// The VMID of the template whose disk is copied.
const TEMPLATE: &str = "template";
/// The credential that was found to be that of a good machine.
const NEW_CREDENTIAL: &str = "new_credential";

pub(in crate::machines) fn first(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => PREPARE,
        Phase::Back => SHUT_OUT,
    }
}

pub(in crate::machines) fn limit(job: &Job) -> Option<Duration> {
    let minutes = |minutes: u64| Some(Duration::from_secs(60 * minutes));
    match job.step.as_str() {
        SHUT_OUT | RESTORE | RESTART => None,
        // The image is pulled then.
        VERIFY => minutes(20),
        _ => minutes(10),
    }
}

const HAS_SNAPSHOT: &str = "nothing was changed: the machine has a snapshot, which would keep the \
                            disk that a rebuild replaces. An administrator has to remove the \
                            snapshot in Proxmox, and then the system can be rebuilt";

/// What an owner has to know before they ask for a rebuild. The page shows it, and
/// the README says the same.
pub const WARNING: &str = "A rebuild keeps what is in /home/claude and /workspace, and nothing \
                           else. Installed packages, changes to the system and all terminals are \
                           lost, and so is everything of Docker: containers, images and named \
                           volumes, with databases that are in them. A folder that a container \
                           got with -v or a bind mount is lost too, also one that is called \
                           /workspace/…: Docker takes that name for a folder of the machine and \
                           not for your workspace. Copy what you need to /workspace first.";

/// Their data would be on the disk that a rebuild replaces.
fn has_snapshots(count: i64) -> String {
    let (many, they, them) = match count {
        1 => ("snapshot", "it belongs", "it"),
        _ => ("snapshots", "they belong", "them"),
    };
    format!(
        "This system has {count} {many}. A rebuild gives it a new system disk, and {they} to the \
         old one. Delete {them} first."
    )
}

/// What came of [`ask`].
pub struct Asked {
    pub platform: String,
    /// Their connections are to be ended once the transaction is committed.
    pub revoked: Vec<CredentialId>,
}

/// Adds the job for a system that the caller may change. Fails as a conflict if
/// it has no machine with data, if something else is being done with it, or if
/// it is stopped and there is no room for it to run: a rebuilt machine is left
/// running.
pub async fn ask(
    tx: &mut Transaction<'_, Postgres>,
    system: &System,
    actor: Actor,
) -> Result<Asked, ApiError> {
    let conflict = |text: &str| ApiError::Conflict(text.into());
    let machine = machines::find(&mut **tx, system.id).await?;
    let machine = machine.ok_or_else(|| {
        conflict("this system has no machine that this service made, so it cannot rebuild it")
    })?;
    let platform = platforms::find_for_update(tx, machine.platform).await?;
    if !platform.kind().can().rebuild {
        return Err(conflict("systems on this platform cannot be rebuilt"));
    }
    systems::lock(tx, system.id).await?;
    set_up::go_ahead(tx, system.id).await?;
    // As it is now that nobody else can change it.
    let machine = machines::find(&mut **tx, system.id).await?;
    let machine = machine.ok_or(ApiError::NotFound)?;
    if !machine.data_ready {
        return Err(conflict(
            "this system was never ready to be used, so there is nothing to rebuild",
        ));
    }
    if machine.restore_unfinished {
        return Err(snapshots::not_whole(tx, system.id).await?);
    }
    // Seen again in the job, which finds those of others too: see [`HAS_SNAPSHOT`].
    match snapshots::count(&mut **tx, system.id).await? {
        0 => {}
        count => return Err(conflict(&has_snapshots(count))),
    }
    let was_stopped = machine.wanted == Wanted::Stopped;
    if was_stopped {
        let needs = Needs {
            new_system: false,
            cores: machine.cores,
            memory_mib: machine.memory_mib,
        };
        machines::admit(tx, platform.id, system.owner_id, needs).await?;
        set_wanted(tx, &machine, Wanted::Running).await?;
    }
    // What an earlier attempt left must not be taken for the new machine.
    let revoked = systems::revoke_pending(tx, system.id).await?;
    let active = systems::enrolled(&mut **tx, system.id, None).await?;
    let active = active.map(|(credential, _)| credential.0);
    if active.is_none() {
        // Nobody gets this one. It tells whether the system is shut out again
        // meanwhile: see `systems::is_let_in`.
        systems::new_enrolment(tx, system.id).await?;
    }
    let data = json!({
        OLD_CREDENTIAL: active,
        WAS_STOPPED: was_stopped,
        // The same for all of the job, whatever becomes of the platform.
        IMAGE: platform.image,
    });
    jobs::enqueue(tx, system.id, JobKind::Rebuild, data, actor).await?;
    Ok(Asked {
        platform: platform.name,
        revoked,
    })
}

/// What the owner is told while the old machine cannot be put back.
pub fn stuck(error: Option<&str>) -> String {
    format!(
        "{}; the machine from before cannot be put back: an administrator has to look at it",
        error.unwrap_or("the system could not be rebuilt")
    )
}

fn old_credential(job: &Job) -> Option<CredentialId> {
    noted(job, OLD_CREDENTIAL).map(CredentialId)
}

fn new_os(job: &Job) -> Option<VolumeId> {
    let volume: Option<String> = noted(job, NEW_OS);
    VolumeId::new(volume?).ok()
}

fn left_alone() -> StepError {
    StepError::Fail("the machine was left alone: its disks are not those it should have".into())
}

/// Whether the data disk is in its slot, and will be after the next start.
fn has_its_data(machine: &Machine, config: &VmConfig) -> bool {
    machine.data_volume.is_some()
        && config.volume("scsi1") == machine.data_volume.as_ref()
        && !config.pending.contains("scsi1")
}

impl MachineWork {
    pub(in crate::machines) async fn rebuild(&self, job: &mut Running) -> Tried {
        let step = job.step.clone();
        // Not once the machine is active. The old credential is revoked by then, so
        // that it would look as if the system had been shut out; and there is no way
        // back that an error here could choose. Whoever stops the system, as for
        // a blocked owner, ends the set-up: see `set_up::go_ahead`.
        if job.phase == Phase::Forward && step != SET_UP {
            let (pool, old) = (&self.state().pool, old_credential(job));
            let is_let_in = systems::is_let_in(pool, job.system, old).await;
            if !is_let_in.map_err(internal)? {
                return Err(shut_out());
            }
            if self.is_blocked(job).await? {
                return Err(StepError::Fail("the system's owner is blocked".into()));
            }
        }
        match step.as_str() {
            PREPARE => self.prepare(job).await,
            OFF => self.off(job).await,
            REPLACE => self.replace(job).await,
            START => self.start_new(job).await,
            ENROL => self.enrol_new(job).await,
            VERIFY => self.verify_new(job).await,
            ACTIVATE => self.activate_new(job).await,
            SET_UP => {
                let mut next = self.set_up(job, To::Done).await?;
                if matches!(next.to, To::Done) {
                    // Only now that no job is left it can begin. If the set-up is
                    // ended early, it is found within a minute.
                    next.after = Some(Box::new(self.wake_all()));
                }
                Ok(next)
            }
            SHUT_OUT => self.shut_out_new(job).await,
            RESTORE => self.restore(job).await,
            RESTART => self.restart(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    async fn is_blocked(&self, job: &Job) -> Result<bool, StepError> {
        let is_blocked = systems::is_owner_blocked(&self.state().pool, job.system).await;
        is_blocked.map_err(internal)
    }

    /// What runs in the VM should have its data on the disk when it is off.
    fn gently(&self) -> Off {
        Off::Gently(self.state().machine_timing.shutdown)
    }

    /// Changes nothing but that the VM is protected, if a clean-up was cut off: one
    /// that somebody else is at work on stays as it is. With a snapshot, no disk
    /// that a rebuild leaves could be destroyed.
    async fn prepare(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let proven = self.look(job, &machine, Marks::Tags).await?;
        let machine = self.settled(&machine, proven.config()).await?;
        self.save_unknown(&machine, None, proven.config()).await?;
        is_as_saved(&machine, proven.config())?;
        match proven.proxmox.has_snapshots(&proven.owned).await {
            Ok(false) => {}
            Ok(true) => return Err(StepError::Fail(HAS_SNAPSHOT.into())),
            Err(error) => return Err(refused(job, error.into()).await),
        }
        if !proven.config().is_protected {
            self.adjust(job, &proven, Change::Protection(true)).await?;
            return Ok(To::Again(Duration::ZERO).into());
        }
        note(job, HAS_BEGUN, &true);
        Ok(To::Step(OFF).into())
    }

    async fn off(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        // Turning it off makes what is pending.
        let proven = self.look(job, &machine, Marks::Tags).await?;
        is_as_saved(&machine, proven.config())?;
        self.power_off(job, &machine, Marks::Tags, self.gently())
            .await?;
        Ok(To::Step(REPLACE).into())
    }

    /// Proxmox makes the new disk and keeps the old one, as unused. It does so
    /// for a protected VM too, so this one stays protected.
    async fn replace(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let proven = self.look(job, &machine, Marks::Tags).await?;
        let config = proven.config();
        if !has_its_data(&machine, config) {
            return Err(left_alone());
        }
        let old = machine.os_volume.as_ref().ok_or_else(left_alone)?;
        self.note_copy(job, &machine, config).await?;
        let is_new = |volume: &VolumeId| may_be_new(job, &machine, volume);
        if config.pending.contains("scsi0") {
            // The task did not get to its end. If it is ours, any change
            // completes it.
            if !config.volume("scsi0 (pending)").is_some_and(is_new) {
                return Err(left_alone());
            }
            self.adjust(job, &proven, Change::OnBoot(false)).await?;
            return Ok(To::Again(Duration::ZERO).into());
        }
        let now = config.volume("scsi0").ok_or_else(left_alone)?;
        if now == old {
            is_as_saved(&machine, config)?;
            if new_os(job).is_some() {
                // Somebody has put it back, and one copy is enough.
                return Err(left_alone());
            }
            let platform = self.platform(&machine).await?;
            let template = proven
                .proxmox
                .config(&platform.node, platform.template_vmid)
                .await;
            let template = match template {
                Ok(template) => template.volume("scsi0").cloned(),
                Err(error) => return Err(refused(job, error.into()).await),
            };
            let template = template.ok_or_else(|| {
                StepError::Fail("the platform's template has no disk to copy".into())
            })?;
            // The copy may get the name of a leftover that is gone. This is the
            // configuration that Proxmox compares, so none can go after it
            // without that the copy is refused.
            let mut tx = self.begin().await?;
            let forgotten = leftover::forget_gone(&mut tx, job.system, config).await;
            forgotten.map_err(internal)?;
            let done = tx.commit().await.context("cannot forget what is gone");
            done.map_err(internal)?;
            note(job, ASKED, &true);
            note(job, TEMPLATE, &platform.template_vmid.as_i32());
            let copy = Change::OsFromTemplate {
                storage: platform.storage.clone(),
                template,
            };
            self.adjust(job, &proven, copy).await?;
            return Ok(To::Again(Duration::ZERO).into());
        }
        let is_kept = config.unused.values().any(|volume| volume == old);
        let has_others = unknown_disk(&machine, Some(now), Some(old), config).is_some();
        if !is_new(now) || !is_kept || has_others || config.has_pending_disk() {
            return Err(left_alone());
        }
        Ok(To::Step(START).into())
    }

    /// Notes the copy's name as soon as it is in the OS disk's slot, or about to
    /// be, and before anything else happens to it: only what is noted is ever
    /// destroyed.
    async fn note_copy(
        &self,
        job: &mut Running,
        machine: &Machine,
        config: &VmConfig,
    ) -> Result<(), StepError> {
        if new_os(job).is_some() {
            return Ok(());
        }
        let slots = ["scsi0 (pending)", "scsi0"];
        let mut there = slots.iter().filter_map(|slot| config.volume(slot));
        if let Some(copy) = there.find(|volume| may_be_new(job, machine, volume)) {
            note(job, NEW_OS, &copy.as_str());
            job.save().await?;
        }
        Ok(())
    }

    async fn start_new(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let new = new_os(job).ok_or_else(left_alone)?;
        match self
            .boot(job, &machine, &new, machine.os_volume.as_ref())
            .await?
        {
            true => Ok(To::Step(ENROL).into()),
            false => self.again(),
        }
    }

    async fn enrol_new(&self, job: &mut Running) -> Tried {
        let old = old_credential(job);
        // Never `true`: there is work on that disk.
        let deliver = async |job: &mut Running| self.deliver(job, old, false).await;
        match self.enrolled(job, old, deliver).await? {
            Some(_) => Ok(To::Step(VERIFY).into()),
            None => self.again(),
        }
    }

    /// Makes sure that the new machine works. It may enrol once more at any time,
    /// so it is the newest credential that counts.
    async fn verify_new(&self, job: &mut Running) -> Tried {
        let old = old_credential(job);
        let enrolled = systems::enrolled(&self.state().pool, job.system, old).await;
        let (credential, _) = enrolled.map_err(internal)?.ok_or_else(shut_out)?;
        let agent = self.state().hub.agent_with(credential).ok();
        if !self.is_up(job, agent.as_ref()).await? {
            return self.again();
        }
        note(job, NEW_CREDENTIAL, &credential.0);
        Ok(To::Step(ACTIVATE).into())
    }

    /// The point of no return: the system has its new machine, and the old disk is a
    /// leftover. All that is needed is saved here, since the set-up that comes after
    /// it can be ended at any time.
    async fn activate_new(&self, job: &mut Running) -> Tried {
        let (system, old) = (job.system, old_credential(job));
        let credential = noted(job, NEW_CREDENTIAL).map(CredentialId);
        let credential = credential.ok_or_else(shut_out)?;
        let machine = self.machine(system).await?;
        let new_disk = new_os(job).ok_or_else(left_alone)?;
        let old_disk = machine.os_volume.as_ref().ok_or_else(left_alone)?;
        let Place { proxmox, expected } = self.place(&machine).await?;
        let power = match proxmox.power(&expected.node, expected.vmid).await {
            Ok(proxmox::Power::Stopped) => Power::Stopped,
            // Its agent answered a moment ago, and the next look says more.
            _ => Power::Running,
        };
        let mut tx = self.begin().await?;
        systems::lock(&mut tx, system).await.map_err(internal)?;
        let is_let_in = systems::is_let_in(&mut *tx, system, old).await;
        if !is_let_in.map_err(internal)? {
            return Err(shut_out());
        }
        let newest = systems::enrolled(&mut *tx, system, old).await;
        if newest.map_err(internal)?.map(|(newest, _)| newest) != Some(credential) {
            // It was another that was found well.
            return Ok(To::Step(VERIFY).into());
        }
        let activated = systems::activate(&mut tx, credential).await;
        if !activated.map_err(internal)? {
            return Err(shut_out());
        }
        sqlx::query(
            "UPDATE machines SET os_volume = $2, image = coalesce($3, image),
                 template_vmid = $4, failure = NULL
             WHERE system_id = $1",
        )
        .bind(system)
        .bind(new_disk.as_str())
        .bind(noted::<String>(job, IMAGE))
        .bind(noted::<i32>(job, TEMPLATE))
        .execute(&mut *tx)
        .await
        .context("cannot save that a machine was rebuilt")
        .map_err(internal)?;
        let saved = power::save(&mut tx, system, power).await;
        saved.map_err(internal)?;
        let left = leftover::add(&mut tx, system, old_disk).await;
        left.map_err(internal)?;
        let forgotten = updates::forget(&mut tx, system).await;
        forgotten.map_err(internal)?;
        let forgotten = set_up::forget_last(&mut tx, system).await;
        forgotten.map_err(internal)?;
        self.goes_on_ready(job, tx, credential).await
    }

    /// For the end of the job: what it has left can be seen to, and what the VM
    /// does looked at.
    fn wake_all(&self) -> impl FnOnce() + Send + use<> {
        let state = self.state();
        let all = [state.wake_leftovers.clone(), state.wake_reconcile.clone()];
        move || all.iter().for_each(|wake| wake.notify_one())
    }

    // Going back.

    /// First of all nobody but the old machine is let in any more.
    async fn shut_out_new(&self, job: &mut Running) -> Tried {
        if noted(job, HAS_BEGUN) != Some(true) {
            return self.is_back(job, None).await;
        }
        let old = old_credential(job);
        let mut tx = self.begin().await?;
        let revoked = systems::revoke_pending(&mut tx, job.system).await;
        let mut revoked = revoked.map_err(internal)?;
        // Without an old one the new one was active at once.
        let active = systems::enrolled(&mut *tx, job.system, old).await;
        if let Some((credential, _)) = active.map_err(internal)? {
            let done = systems::revoke(&mut tx, credential).await;
            done.map_err(internal)?;
            revoked.push(credential);
        }
        let hub = self.state().hub.clone();
        Ok(Next {
            to: To::Step(RESTORE),
            tx: Some(tx),
            after: Some(Box::new(move || {
                for credential in revoked {
                    hub.disconnect(credential);
                }
            })),
        })
    }

    /// As [`MachineWork::look`], or `None` if no guest has the VMID, and none had
    /// for a long time.
    async fn look_back(
        &self,
        job: &mut Running,
        machine: &Machine,
    ) -> Result<Option<Proven>, StepError> {
        let platform = self.platform(machine).await?;
        let proxmox = self.proxmox(&platform)?;
        let vmid = machine.vmid.ok_or_else(left_alone)?;
        let expected = self.expected(machine, &platform, vmid);
        self.settle(job, &proxmox, &expected).await?;
        match proxmox.prove(&expected, Marks::Tags).await {
            Ok(owned) => {
                self.stop_waiting(job).await?;
                is_unlocked(owned.config())?;
                Ok(Some(Proven { proxmox, owned }))
            }
            Err(NotOurs::Gone) => {
                self.has_waited(job).await?;
                Ok(None)
            }
            Err(error) => {
                if matches!(error, NotOurs::Hidden | NotOurs::Foreign(_)) {
                    self.stop_waiting(job).await?;
                }
                Err(refused(job, error).await)
            }
        }
    }

    /// Puts the old OS disk back, one change at a time, each after a new look.
    async fn restore(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let Some(proven) = self.look_back(job, &machine).await? else {
            return self.is_back(job, Some(Power::Missing)).await;
        };
        let config = proven.config();
        self.note_copy(job, &machine, config).await?;
        let Some(change) = way_back(job, &machine, config)? else {
            return Ok(To::Step(RESTART).into());
        };
        let is_about_the_os = config.pending.contains("scsi0")
            || matches!(change, Change::OsVolume(_) | Change::Revert(_));
        // One question, so that the proof is still good for the change.
        if is_about_the_os && self.power(job, &proven).await? != proxmox::Power::Stopped {
            // The new machine may have the data disk in use.
            self.power_off(job, &machine, Marks::Tags, self.gently())
                .await?;
            return Ok(To::Again(Duration::ZERO).into());
        }
        self.adjust(job, &proven, change).await?;
        Ok(To::Again(Duration::ZERO).into())
    }

    /// The old machine connects by itself, with the credential that it still has,
    /// unless the system was shut out. Nobody waits for that here.
    async fn restart(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let Some(proven) = self.look_back(job, &machine).await? else {
            return self.is_back(job, Some(Power::Missing)).await;
        };
        // The copy that was asked for may be there without ever having been seen in
        // its slot, but so may somebody else's disk. Only an admin can tell.
        self.save_unknown(&machine, new_os(job).as_ref(), proven.config())
            .await?;
        if noted(job, WAS_STOPPED) == Some(true) || self.is_blocked(job).await? {
            self.power_off(job, &machine, Marks::Tags, self.gently())
                .await?;
            return self.is_back(job, Some(Power::Stopped)).await;
        }
        let old = machine.os_volume.as_ref().ok_or_else(left_alone)?;
        self.runs(job, &with_copy(&machine, job), old, Unused::Any)
            .await?;
        self.is_back(job, Some(Power::Running)).await
    }

    /// The end of going back. `power` is what the VM was seen to be, unless
    /// nothing was done to it.
    async fn is_back(&self, job: &Running, power: Option<Power>) -> Tried {
        let machine = self.machine(job.system).await?;
        let is_missing = power == Some(Power::Missing);
        if is_missing {
            tracing::error!(
                "platform {:?}: the VM of system {} is gone, and its data disk with it: look for \
                 VMID {:?} in Proxmox and in its backups",
                machine.platform_name,
                job.system.0,
                machine.vmid.map(Vmid::get)
            );
        }
        // The VMID, the address and the volumes stay in the row: an administrator
        // may bring it back from a backup. So does `failure`: the machine from
        // before is no better than it was.
        let mut tx = self.begin().await?;
        let locked = systems::lock(&mut tx, job.system).await;
        locked.map_err(internal)?;
        let saved = match power {
            Some(power) => power::save(&mut tx, job.system, power).await,
            None if noted(job, WAS_STOPPED) == Some(true) => {
                set_wanted(&mut tx, &machine, Wanted::Stopped).await
            }
            None => Ok(()),
        };
        saved.map_err(internal)?;
        if let (Some(new), false) = (new_os(job), is_missing) {
            let left = leftover::add(&mut tx, job.system, &new).await;
            left.map_err(internal)?;
        }
        Ok(Next {
            to: To::Done,
            tx: Some(tx),
            after: Some(Box::new(self.wake_all())),
        })
    }

    async fn adjust(
        &self,
        job: &mut Running,
        proven: &Proven,
        change: Change,
    ) -> Result<(), StepError> {
        let changes = [change];
        let call = proven.proxmox.configure(&proven.owned, &changes);
        self.act(job, "changing the machine", proven, call).await
    }
}

async fn set_wanted(
    tx: &mut Transaction<'_, Postgres>,
    machine: &Machine,
    wanted: Wanted,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE machines SET wanted = $2 WHERE system_id = $1")
        .bind(machine.system)
        .bind(wanted)
        .execute(&mut **tx)
        .await
        .context("cannot save whether a machine is to run")?;
    Ok(())
}

/// Fails unless the VM has just the disks that the database names, and no change
/// of any is pending.
pub(super) fn is_as_saved(machine: &Machine, config: &VmConfig) -> Result<(), StepError> {
    let os = machine.os_volume.as_ref();
    let is_so = has_its_data(machine, config)
        && os.is_some()
        && config.volume("scsi0") == os
        && !config.has_pending_disk()
        && unknown_disk(machine, os, None, config).is_none();
    is_so.then_some(()).ok_or_else(left_alone)
}

/// Whether the volume, which is in the OS disk's slot or about to be, is the copy
/// that this job asked for. When it is first seen there it is known by this: it
/// is none that the machine had before, and Proxmox named it after the VM.
fn may_be_new(job: &Job, machine: &Machine, volume: &VolumeId) -> bool {
    let mut own = [&machine.os_volume, &machine.data_volume]
        .into_iter()
        .flatten()
        .chain(&machine.leftovers);
    let is_own = own.any(|own| own == volume);
    let is_it = match new_os(job) {
        Some(new) => *volume == new,
        None => machine.vmid.is_some_and(|vmid| is_of(volume, vmid)),
    };
    noted(job, ASKED) == Some(true) && !is_own && is_it
}

/// The next change on the way back to the old OS disk, or `None` if the VM runs
/// from it again after the next start. Fails, and nothing is to be changed, if a
/// disk is not where this job can have left it. Volumes that are in no slot are
/// no reason for that: they do nothing, and the owner needs the machine.
fn way_back(job: &Job, machine: &Machine, config: &VmConfig) -> Result<Option<Change>, StepError> {
    let old = machine.os_volume.as_ref().ok_or_else(left_alone)?;
    if !has_its_data(machine, config) {
        return Err(left_alone());
    }
    let now = config.volume("scsi0").ok_or_else(left_alone)?;
    let is_new = |volume: &VolumeId| may_be_new(job, machine, volume);
    if config.pending.contains("scsi0") {
        let next = config.volume("scsi0 (pending)");
        return match next {
            // The old disk is on its way back: any change completes that.
            Some(next) if next == old => Ok(Some(Change::OnBoot(false))),
            Some(next) if now == old && is_new(next) => Ok(Some(Change::Revert("scsi0".into()))),
            _ => Err(left_alone()),
        };
    }
    let machine = with_all_unused(machine, config);
    let has_others = unknown_disk(&machine, Some(now), None, config).is_some();
    if has_others || config.has_pending_disk() {
        return Err(left_alone());
    }
    if now == old {
        return Ok((!config.is_protected).then_some(Change::Protection(true)));
    }
    let is_kept = config.unused.values().any(|volume| volume == old);
    if !is_new(now) || !is_kept {
        return Err(left_alone());
    }
    Ok(Some(Change::OsVolume(old.clone())))
}

/// `machine`, as if the job's copy were a leftover already.
fn with_copy(machine: &Machine, job: &Job) -> Machine {
    let mut machine = machine.clone();
    machine.leftovers.extend(new_os(job));
    machine
}

/// `machine`, as if all that is unused in `config` were known.
pub(super) fn with_all_unused(machine: &Machine, config: &VmConfig) -> Machine {
    let mut machine = machine.clone();
    machine.leftovers.extend(config.unused.values().cloned());
    machine
}
