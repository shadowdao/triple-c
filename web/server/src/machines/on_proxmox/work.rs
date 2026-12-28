//! What the steps have in common at Proxmox: the proof that a VM is ours, one change at a
//! time, and which disks it may have. The rest is in [`crate::machines::work`].

use std::future::Future;
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::Utc;
use serde::Serialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::leftover;
use crate::jobs::{Running, StepError};
use crate::machines::power::START_CALLED;
use crate::machines::work::{
    failed, forget, internal, note, noted, shut_out, waited, MachineWork, Off,
};
use crate::machines::Machine;
use crate::platforms::{self, ProxmoxPlatform};
use crate::proxmox::{
    Expected, Marks, NotOurs, Owned, Power, Proxmox, PveError, TaskState, Upid, VmConfig, Vmid,
    VolumeId, MAX_FILE,
};
use crate::snapshots::CUT_OFF;
use crate::systems::{self, CredentialId};

/// Where the VM's programs look for what they need to enrol.
const ENROL_FILE: &str = "/run/triple-c/enrol/enrol.json";
/// Where the agent listens in the VM, for its connector.
const AGENT_ADDRESS: &str = "127.0.0.1:47900";
/// What is said while a task takes longer than a job waits for it at a time.
pub(super) const STILL_BUSY: &str = "a task of the machine is still running at Proxmox";
/// The image that the VM is to run, if not the one it has.
pub(super) const IMAGE: &str = "image";
/// A VM that was proven to be ours a moment ago, and the Proxmox it is on.
pub struct Proven {
    pub proxmox: Proxmox,
    pub owned: Owned,
}

impl Proven {
    pub fn config(&self) -> &VmConfig {
        self.owned.config()
    }
}

/// Where a VM should be.
pub(super) struct Place {
    pub(super) proxmox: Proxmox,
    pub(super) expected: Expected,
}

impl Place {
    async fn prove(self, job: &mut Running, marks: Marks) -> Result<Proven, StepError> {
        let Place { proxmox, expected } = self;
        match proxmox.prove(&expected, marks).await {
            Ok(owned) => Ok(Proven { proxmox, owned }),
            Err(error) => Err(refused(job, error).await),
        }
    }
}

/// Which disks a VM that is started may have in no slot, besides its leftovers.
pub enum Unused<'a> {
    Known(Option<&'a VolumeId>),
    /// They do nothing there, and somebody needs the machine. An admin is told.
    Any,
}

impl MachineWork {
    pub async fn platform(&self, machine: &Machine) -> Result<ProxmoxPlatform, StepError> {
        let platform = platforms::find(&self.0.pool, machine.platform).await;
        let platform = platform.map_err(internal)?;
        platform.on_proxmox().map_err(internal)
    }

    pub fn proxmox(&self, platform: &ProxmoxPlatform) -> Result<Proxmox, StepError> {
        platforms::client(&self.0, platform).map_err(internal)
    }

    /// What a guest must be to be this machine.
    pub fn expected(&self, machine: &Machine, platform: &ProxmoxPlatform, vmid: Vmid) -> Expected {
        Expected {
            installation: self.0.installation,
            system: machine.system,
            vmid,
            node: platform.node.clone(),
            pool: platform.pool.clone(),
        }
    }

    /// Asks Proxmox whether the VM is ours. Does not wait for anything, so what
    /// was asked for before may still be under way.
    pub async fn prove(
        &self,
        job: &mut Running,
        machine: &Machine,
        marks: Marks,
    ) -> Result<Proven, StepError> {
        let place = self.place(machine).await?;
        place.prove(job, marks).await
    }

    /// As [`Self::prove`], once no task of the VM is under way and nobody has it
    /// locked: what every decision about a change starts with.
    pub async fn look(
        &self,
        job: &mut Running,
        machine: &Machine,
        marks: Marks,
    ) -> Result<Proven, StepError> {
        let proven = self.look_past_lock(job, machine, marks).await?;
        is_unlocked(proven.config())?;
        self.forget_lock(machine).await?;
        Ok(proven)
    }

    /// The first half of [`Self::look`]: Proxmox may have the VM locked.
    pub(super) async fn look_past_lock(
        &self,
        job: &mut Running,
        machine: &Machine,
        marks: Marks,
    ) -> Result<Proven, StepError> {
        let place = self.place(machine).await?;
        self.settle(job, &place.proxmox, &place.expected).await?;
        place.prove(job, marks).await
    }

    /// The VM was seen without a lock, so an admin need not look for one any more.
    pub(super) async fn forget_lock(&self, machine: &Machine) -> Result<(), StepError> {
        if machine.seen_lock.is_none() {
            return Ok(());
        }
        sqlx::query("UPDATE machines SET seen_lock = NULL WHERE system_id = $1")
            .bind(machine.system)
            .execute(&self.0.pool)
            .await
            .context("cannot save that a machine is not locked any more")
            .map_err(internal)?;
        Ok(())
    }

    pub(super) async fn place(&self, machine: &Machine) -> Result<Place, StepError> {
        let platform = self.platform(machine).await?;
        let vmid = machine.vmid;
        let vmid = vmid.ok_or_else(|| StepError::Fail("the machine has no VMID".into()))?;
        Ok(Place {
            proxmox: self.proxmox(&platform)?,
            expected: self.expected(machine, &platform, vmid),
        })
    }

    /// Waits until no task of ours is under way for the VMID. The answer to an
    /// earlier call may have been lost, and with it the name of its task.
    pub(super) async fn settle(
        &self,
        job: &mut Running,
        proxmox: &Proxmox,
        expected: &Expected,
    ) -> Result<(), StepError> {
        let begun = Instant::now();
        loop {
            let tasks = proxmox.running_tasks(&expected.node, expected.vmid);
            match tasks.await {
                Ok(tasks) if tasks.is_empty() => return Ok(()),
                Ok(_) if begun.elapsed() >= self.0.machine_timing.task_most => {
                    return Err(StepError::Retry(STILL_BUSY.into()))
                }
                Ok(_) => tokio::time::sleep(self.0.machine_timing.task).await,
                Err(error) => return Err(refused(job, error.into()).await),
            }
        }
    }

    /// Makes one change at Proxmox, and waits for its task. `call` is one of the
    /// methods of `proven.proxmox`, not awaited, with `proven.owned`: it is made
    /// only if the job is still ours. `name` completes "… failed".
    ///
    /// The proof is used up: look again before the next change.
    pub async fn act<T: Into<Option<Upid>>>(
        &self,
        job: &mut Running,
        name: &str,
        proven: &Proven,
        call: impl Future<Output = Result<T, NotOurs>>,
    ) -> Result<(), StepError> {
        if let Some(task) = self.call(job, call).await?.into() {
            // For whoever looks why a job hangs.
            note(job, "task", &json!({ "name": name, "upid": task }));
            job.save().await?;
            self.finish(job, name, proven, &task).await?;
        }
        Ok(())
    }

    /// Makes one changing call, without waiting for the task it may begin.
    pub(super) async fn call<T>(
        &self,
        job: &mut Running,
        call: impl Future<Output = Result<T, NotOurs>>,
    ) -> Result<T, StepError> {
        job.act_now().await?;
        match call.await {
            Ok(done) => {
                job.answered();
                Ok(done)
            }
            Err(error) => {
                if is_answer(error) {
                    job.answered();
                }
                Err(refused(job, error).await)
            }
        }
    }

    /// Waits for a task. One that somebody else got in the way of is worth
    /// another try, and so are a few that failed otherwise.
    async fn finish(
        &self,
        job: &mut Running,
        name: &str,
        proven: &Proven,
        task: &Upid,
    ) -> Result<(), StepError> {
        let longest = self.0.machine_timing.task_most;
        match self.ended(job, proven, task, longest).await? {
            TaskState::Failed { why } if why.is_transient() => {
                Err(StepError::Retry(PveError::TimedOut.to_string()))
            }
            TaskState::Failed { .. } => Err(failed(job, format!("{name} failed at Proxmox")).await),
            TaskState::Ok | TaskState::Running => Ok(()),
        }
    }

    /// How a task ended. If it takes `longest`, the job is tried again later, and
    /// [`Self::settle`] waits for the task then.
    async fn ended(
        &self,
        job: &mut Running,
        proven: &Proven,
        task: &Upid,
        longest: Duration,
    ) -> Result<TaskState, StepError> {
        let node = &proven.owned.expected().node;
        let begun = Instant::now();
        loop {
            match proven.proxmox.task(node, task).await {
                Ok(TaskState::Running) if begun.elapsed() >= longest => {
                    return Err(StepError::Retry(STILL_BUSY.into()))
                }
                Ok(TaskState::Running) => tokio::time::sleep(self.0.machine_timing.task).await,
                Ok(ended) => return Ok(ended),
                Err(error) => return Err(refused(job, error.into()).await),
            }
        }
    }

    /// Looks whether the VM is off, and otherwise turns it off and waits for
    /// that. Says whether it had to: then a proof from before is of no use.
    pub async fn power_off(
        &self,
        job: &mut Running,
        machine: &Machine,
        marks: Marks,
        how: Off,
    ) -> Result<bool, StepError> {
        let proven = self.look(job, machine, marks).await?;
        if self.power(job, &proven).await? == Power::Stopped {
            return Ok(false);
        }
        if let Off::Gently(time) = how {
            if self.shut_down(job, machine, marks, time).await? {
                forget(job, "waits for shutdown");
                return Ok(true);
            }
        }
        let proven = self.look(job, machine, marks).await?;
        if self.power(job, &proven).await? != Power::Stopped {
            let call = proven.proxmox.stop(&proven.owned);
            self.act(job, "turning the machine off", &proven, call)
                .await?;
        }
        forget(job, "waits for shutdown");
        Ok(true)
    }

    /// Asks the system in the VM to shut down, and again if it was not heard,
    /// until it is off or `time` is up. Says whether it is off.
    async fn shut_down(
        &self,
        job: &mut Running,
        machine: &Machine,
        marks: Marks,
        time: Duration,
    ) -> Result<bool, StepError> {
        loop {
            let proven = self.look(job, machine, marks).await?;
            if self.power(job, &proven).await? == Power::Stopped {
                return Ok(true);
            }
            let left = time.saturating_sub(waited(job, "shutdown"));
            if left.is_zero() {
                return Ok(false);
            }
            // Proxmox counts in seconds.
            let call = proven
                .proxmox
                .shutdown(&proven.owned, left.max(Duration::from_secs(1)));
            let task = self.call(job, call).await?;
            let longest = left + self.0.machine_timing.task_most;
            let ended = self.ended(job, &proven, &task, longest).await?;
            if matches!(ended, TaskState::Failed { why } if why.is_transient()) {
                return Err(StepError::Retry(PveError::TimedOut.to_string()));
            }
            // Failing otherwise is the usual way for it to say that the time was
            // not enough. Whether it was shows above.
            tokio::time::sleep(self.0.machine_timing.look.min(left)).await;
        }
    }

    /// Whether the VM runs at this moment.
    pub async fn power(&self, job: &mut Running, proven: &Proven) -> Result<Power, StepError> {
        let expected = proven.owned.expected();
        match proven.proxmox.power(&expected.node, expected.vmid).await {
            Ok(Power::Unknown) => Err(StepError::Retry(
                "Proxmox does not know whether the machine runs".into(),
            )),
            Ok(power) => Ok(power),
            Err(error) => Err(refused(job, error.into()).await),
        }
    }

    /// Starts the VM unless it runs, and says whether it did so already.
    ///
    /// Starting makes every change that is pending, so it fails if one is to a
    /// disk, or if a disk is not the one it should be: `os`, the data disk of
    /// `machine`, and in no slot those that `unused` says.
    ///
    /// **This is the only place that starts a VM**, and it starts none whose disks may be of
    /// two moments, whoever asks.
    pub async fn runs(
        &self,
        job: &mut Running,
        machine: &Machine,
        os: &VolumeId,
        unused: Unused<'_>,
    ) -> Result<bool, StepError> {
        let proven = self.look(job, machine, Marks::Tags).await?;
        let config = proven.config();
        let has_its_own = config.volume("scsi0") == Some(os)
            && config.volume("scsi1") == machine.data_volume.as_ref()
            && machine.data_volume.is_some();
        let has_others = match unused {
            Unused::Known(volume) => unknown_disk(machine, Some(os), volume, config).is_some(),
            Unused::Any => {
                let machine = &self.settled(machine, config).await?;
                self.save_unknown(machine, None, config).await?;
                let unknown = unknown_disks(machine, Some(os), None, config);
                let is_unused = |slot: &str| config.unused.contains_key(slot);
                unknown.iter().any(|(slot, _)| !is_unused(slot))
            }
        };
        if !has_its_own || config.has_pending_disk() || has_others {
            return Err(StepError::Fail(
                "the machine was left alone: its disks are not those it should have".into(),
            ));
        }
        if self.power(job, &proven).await? == Power::Running {
            return Ok(true);
        }
        // `machine` may be from before somebody marked it.
        let now = self.machine(job.system).await?;
        if now.restore_unfinished {
            return Err(StepError::Fail(CUT_OFF.into()));
        }
        // Saved right before the call.
        note(job, START_CALLED, &true);
        let call = proven.proxmox.start(&proven.owned);
        self.act(job, "starting the machine", &proven, call).await?;
        Ok(false)
    }

    /// `machine` with the leftovers that its VM certainly has, see
    /// [`leftover::settle`]. For a job that has just looked at the VM.
    pub(super) async fn settled(
        &self,
        machine: &Machine,
        config: &VmConfig,
    ) -> Result<Machine, StepError> {
        let settled = leftover::settle(&self.state().pool, machine, config, None).await;
        settled.map_err(internal)
    }

    /// Notes for an admin which disks the VM has that this service does not know.
    /// `also` is known too.
    pub(super) async fn save_unknown(
        &self,
        machine: &Machine,
        also: Option<&VolumeId>,
        config: &VmConfig,
    ) -> Result<(), StepError> {
        let unknown = unknown_disks(machine, machine.os_volume.as_ref(), also, config);
        let shown: Vec<Value> = unknown
            .iter()
            .map(|(slot, volume)| {
                let volume = volume.as_ref().map(VolumeId::as_str);
                json!({ "slot": slot, "volume": volume })
            })
            .collect();
        let saved = sqlx::query(
            "UPDATE machines SET unknown_disks = $2
             WHERE system_id = $1 AND unknown_disks <> $2",
        )
        .bind(machine.system)
        .bind(Value::from(shown))
        .execute(&self.state().pool)
        .await
        .context("cannot save which disks are not known")
        .map_err(internal)?;
        if saved.rows_affected() == 0 {
            return Ok(());
        }
        for (slot, volume) in unknown {
            tracing::error!(
                "platform {:?}: the VM of system {} has the disk {} in {slot}, which this service \
                 does not know. It may be a copy that a rebuild asked for, or somebody else's, \
                 and is left as it is. Until it is removed from the VM in Proxmox, the system \
                 cannot be rebuilt or deleted, and not started either unless the disk is unused",
                machine.platform_name,
                machine.system.0,
                volume.as_ref().map_or("without a name", VolumeId::as_str)
            );
        }
        Ok(())
    }

    /// [`Self::runs`], and says whether the VM's guest agent answers. If not, ask
    /// again a little later; it fails if that takes too long.
    pub async fn boot(
        &self,
        job: &mut Running,
        machine: &Machine,
        os: &VolumeId,
        unused: Option<&VolumeId>,
    ) -> Result<bool, StepError> {
        self.runs(job, machine, os, Unused::Known(unused)).await?;
        // The first proof may be too old by now.
        let proven = self.prove(job, machine, Marks::Tags).await?;
        match proven.proxmox.agent_ping(&proven.owned).await {
            Ok(true) => Ok(true),
            Ok(false) if waited(job, "agent") >= self.0.machine_timing.agent => Err(
                StepError::Fail("the machine was started, but its system did not come up".into()),
            ),
            Ok(false) => Ok(false),
            Err(error) => Err(refused(job, error).await),
        }
    }

    /// Makes a token, which cancels one that was not used, and gives it to the
    /// VM. It is in memory only here, and nowhere else but in the VM's file.
    /// `active` is the system's credential when the job was asked for. Fails if
    /// the system was shut out since: that is asked with the system locked, so no
    /// token is ever made after it, and what [`systems::is_let_in`] goes by stays
    /// gone.
    ///
    /// `new_data` lets the VM format its data disk if that is blank: **only for
    /// a disk that nobody has used**.
    pub(super) async fn deliver(
        &self,
        job: &mut Running,
        active: Option<CredentialId>,
        new_data: bool,
    ) -> Result<(), StepError> {
        let machine = self.machine(job.system).await?;
        let platform = self.platform(&machine).await?;
        let proven = self.prove(job, &machine, Marks::Tags).await?;
        let mut tx = self.begin().await?;
        let locked = systems::lock(&mut tx, job.system).await;
        locked.map_err(internal)?;
        let is_let_in = systems::is_let_in(&mut *tx, job.system, active).await;
        if !is_let_in.map_err(internal)? {
            return Err(shut_out());
        }
        let token = systems::new_enrolment(&mut tx, job.system).await;
        let token = token.map_err(internal)?;
        let committed = tx.commit().await.context("cannot save a token");
        committed.map_err(internal)?;
        // A machine that takes the place of another may get another image.
        let image = noted(job, IMAGE).unwrap_or(machine.image);
        let file = Enrolment {
            version: 1,
            system: job.system.0,
            token: token.expose(),
            connector: json!({
                "url": platforms::connect_url(&self.0, &platform),
                "ca": platform.connect_ca,
                "agent": AGENT_ADDRESS,
            }),
            workspace: json!({ "image": image }),
            data: json!({ "new": new_data }),
        };
        let file = file.write().map_err(internal)?;
        job.act_now().await?;
        let written = proven.proxmox.agent_write(&proven.owned, ENROL_FILE, file);
        if let Err(error) = written.await {
            if !matches!(error, NotOurs::Pve(error) if !error.ends_a_call()) {
                job.answered();
            }
            // Not counted: early after the start there is no place for it yet.
            return Err(StepError::Retry(error.to_string()));
        }
        job.answered();
        note(job, "delivered", &Utc::now());
        Ok(())
    }
}

/// The VM's file.
#[derive(Serialize)]
struct Enrolment<'a> {
    version: u32,
    system: uuid::Uuid,
    token: &'a str,
    connector: Value,
    workspace: Value,
    data: Value,
}

impl Enrolment<'_> {
    /// No copy of the token is left in memory: the text has all its room from the
    /// start, and does not move.
    fn write(&self) -> Result<Zeroizing<String>, anyhow::Error> {
        let mut text = Zeroizing::new(vec![0; MAX_FILE]);
        let mut rest = &mut text[..];
        serde_json::to_writer(&mut rest, self).context("cannot write a VM's file")?;
        let left = rest.len();
        text.truncate(MAX_FILE - left);
        let text = String::from_utf8(std::mem::take(&mut *text));
        Ok(Zeroizing::new(text.context("a VM's file is no text")?))
    }
}

/// The slot of a disk that is not known, if there is one.
pub fn unknown_disk(
    machine: &Machine,
    os: Option<&VolumeId>,
    unused: Option<&VolumeId>,
    config: &VmConfig,
) -> Option<String> {
    let mut unknown = unknown_disks(machine, os, unused, config).into_iter();
    unknown.next().map(|(slot, _)| slot)
}

/// The disks that are not known, by their slots. Known are `os` and the data
/// disk of `machine`, each in its slot, one cloud-init drive of this VM, and in
/// no slot `unused` and what rebuilds have left. An empty CD drive is no disk.
fn unknown_disks(
    machine: &Machine,
    os: Option<&VolumeId>,
    unused: Option<&VolumeId>,
    config: &VmConfig,
) -> Vec<(String, Option<VolumeId>)> {
    let mut unknown = Vec::new();
    let is_cloud_init = |volume: &VolumeId| machine.vmid.is_some_and(|v| is_of(volume, v));
    let mut cloud_inits = 0;
    for (slot, disk) in &config.disks {
        let is_cd = disk.options.get("media").is_some_and(|m| m == "cdrom");
        let is_known = match (slot.as_str(), &disk.volume) {
            (_, None) => is_cd,
            (_, Some(volume)) if disk.is_cloud_init => {
                cloud_inits += 1;
                cloud_inits == 1 && is_cloud_init(volume)
            }
            ("scsi0", volume) => volume.as_ref() == os,
            // Written by a task that did not get to its end.
            ("scsi1" | "scsi1 (pending)", volume) => *volume == machine.data_volume,
            _ => false,
        };
        if !is_known {
            unknown.push((slot.clone(), disk.volume.clone()));
        }
    }
    let is_known = |volume: &VolumeId| Some(volume) == unused || machine.leftovers.contains(volume);
    let others = config.unused.iter().filter(|(_, volume)| !is_known(volume));
    unknown.extend(others.map(|(slot, volume)| (slot.clone(), Some(volume.clone()))));
    unknown
}

/// Whether Proxmox made the volume for this VMID: by its name.
pub fn is_of(volume: &VolumeId, vmid: Vmid) -> bool {
    let name = volume.as_str().rsplit([':', '/']).next();
    name.is_some_and(|name| name.starts_with(&format!("vm-{vmid}-")))
}

/// While Proxmox has the VM locked, such as for a backup, it refuses all that a
/// step could want.
pub(super) fn is_unlocked(config: &VmConfig) -> Result<(), StepError> {
    match config.lock {
        Some(_) => Err(StepError::Retry(
            "Proxmox is busy with the machine, for example with a backup".into(),
        )),
        None => Ok(()),
    }
}

/// Whether a call that begins a task has certainly no effect later than now.
pub(super) fn is_answer(error: NotOurs) -> bool {
    match error {
        NotOurs::Pve(error) => error.is_refusal(),
        // It was not made.
        _ => true,
    }
}

/// What a step makes of an error from Proxmox: worth another try if somebody
/// else was in the way, and otherwise [`failed`]. The same for a VM that is not
/// proven to be ours: a listing can be wrong for a moment.
pub async fn refused(job: &mut Running, error: NotOurs) -> StepError {
    match error {
        NotOurs::Pve(error) if error.is_transient() => StepError::Retry(error.to_string()),
        error => failed(job, error.to_string()).await,
    }
}
