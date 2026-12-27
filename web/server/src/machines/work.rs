//! The jobs of machines, and what their steps have in common.
//!
//! A step can be cut off anywhere and is then run again, so each looks at the
//! VM, makes at most a few changes and looks again. [`MachineWork::look`] waits
//! until nothing that was asked for before is under way, and gives a new proof
//! that the VM is ours; [`MachineWork::act`] makes one change with it.
//!
//! What a step wants to know the next time goes into `job.data`, with [`note`]:
//! one key for each thing, so that no kind of job needs to know the others'.

use std::future::Future;
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use zeroize::Zeroizing;

use super::power::START_CALLED;
use super::set_up::SET_UP;
use super::{create, delete, leftover, power, rebuild, restore, snapshot, update, Machine};
use crate::agent::{AgentClient, ExecSpec};
use crate::error::ApiError;
use crate::jobs::{Job, JobKind, Next, Phase, Running, StepError, To, Work};
use crate::platforms::{self, Platform};
use crate::proxmox::{
    Expected, Marks, NotOurs, Owned, Power, Proxmox, PveError, TaskState, Upid, VmConfig, Vmid,
    VolumeId, MAX_FILE,
};
use crate::snapshots::CUT_OFF;
use crate::systems::{self, CredentialId, SystemId};
use crate::AppState;

pub type Tried = Result<Next, StepError>;

/// Where the VM's programs look for what they need to enrol.
const ENROL_FILE: &str = "/run/triple-c/enrol/enrol.json";
/// Where the agent listens in the VM, for its connector.
const AGENT_ADDRESS: &str = "127.0.0.1:47900";
/// The version of the agent's protocol that this service speaks.
const AGENT_PROTOCOL: u32 = 1;
/// The most output of a command that has little to say.
const MAX_SMALL: usize = 1024;
/// How often a step may be refused something before it gives up. In between
/// are the waits that jobs make.
const MOST_REFUSALS: u32 = 4;
/// What is said while a task takes longer than a job waits for it at a time.
pub(super) const STILL_BUSY: &str = "a task of the machine is still running at Proxmox";
/// How long going back may be in somebody's way before that counts as stuck.
const STUCK: Duration = Duration::from_secs(10 * 60);
/// Whether going back needs an admin.
const NEEDS_ADMIN: &str = "needs_admin";
/// The image that the VM is to run, if not the one it has.
pub(super) const IMAGE: &str = "image";

/// What is done to machines, with one module for each kind of job.
#[derive(Clone)]
pub struct MachineWork(pub AppState);

impl Work for MachineWork {
    fn first(&self, kind: JobKind, phase: Phase) -> &'static str {
        match kind {
            JobKind::Create => create::first(phase),
            JobKind::Rebuild => rebuild::first(phase),
            JobKind::Start => power::first_of_start(phase),
            JobKind::Stop => power::first_of_stop(phase),
            JobKind::Delete => delete::first(phase),
            JobKind::SetUp => SET_UP,
            JobKind::Snapshot | JobKind::DropSnapshot => snapshot::first(phase),
            JobKind::Restore => restore::first(phase),
            JobKind::Update => update::first(phase),
        }
    }

    fn limit(&self, job: &Job) -> Option<Duration> {
        match job.kind {
            _ if update::comes_before_set_up(job) => None,
            JobKind::Create => create::limit(job),
            JobKind::Rebuild => rebuild::limit(job),
            JobKind::Start | JobKind::Stop => power::limit(job),
            JobKind::Delete => delete::limit(job),
            JobKind::SetUp => None,
            JobKind::Snapshot | JobKind::DropSnapshot => {
                snapshot::limit(job, &self.0.machine_timing)
            }
            JobKind::Restore => restore::limit(job, &self.0.machine_timing),
            // Each step ends by itself: what is being installed is never left alone.
            JobKind::Update => None,
        }
    }

    fn run<'a>(&'a self, job: &'a mut Running) -> BoxFuture<'a, Tried> {
        Box::pin(async move {
            let is_back = job.phase == Phase::Back;
            let tried = match job.kind {
                // Nor do they ever need an admin to end: see `snapshot`.
                JobKind::Snapshot | JobKind::DropSnapshot => return self.snapshot(job).await,
                JobKind::Restore => return self.restore_snapshot(job).await,
                JobKind::Update => return self.update(job).await,
                _ if update::comes_before_set_up(job) => return self.update_first(job).await,
                JobKind::Create => self.create(job).await,
                JobKind::Rebuild => self.rebuild(job).await,
                JobKind::Start => self.start_system(job).await,
                JobKind::Stop => self.stop_system(job).await,
                JobKind::Delete => self.delete_system(job).await,
                JobKind::SetUp => self.set_up(job, To::Done).await,
            };
            match is_back {
                true => going_back(job, tried).await,
                false => tried,
            }
        })
    }
}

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

/// How [`MachineWork::power_off`] does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    /// Asks the system in the VM, and pulls the plug if it is not off after so
    /// long.
    Gently(Duration),
    /// Pulls the plug: for a VM with nothing on it that is worth anything.
    AtOnce,
}

/// Which disks a VM that is started may have in no slot, besides its leftovers.
pub enum Unused<'a> {
    Known(Option<&'a VolumeId>),
    /// They do nothing there, and somebody needs the machine. An admin is told.
    Any,
}

impl MachineWork {
    pub(super) fn state(&self) -> &AppState {
        &self.0
    }

    /// The job's machine, as the database has it now.
    pub async fn machine(&self, system: SystemId) -> Result<Machine, StepError> {
        let machine = super::find(&self.0.pool, system).await.map_err(internal)?;
        machine.ok_or_else(|| StepError::Fail("the system has no machine".into()))
    }

    /// A transaction for `Next.tx`: begun last.
    pub async fn begin(&self) -> Result<Transaction<'static, Postgres>, StepError> {
        let begun = self.0.pool.begin().await;
        begun
            .context("cannot begin a transaction")
            .map_err(internal)
    }

    pub async fn platform(&self, machine: &Machine) -> Result<Platform, StepError> {
        let platform = platforms::find(&self.0.pool, machine.platform).await;
        platform.map_err(internal)
    }

    pub fn proxmox(&self, platform: &Platform) -> Result<Proxmox, StepError> {
        platforms::client(&self.0, platform).map_err(internal)
    }

    /// What a guest must be to be this machine.
    pub fn expected(&self, machine: &Machine, platform: &Platform, vmid: Vmid) -> Expected {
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

    /// The credential that the VM has enrolled with, other than `except`. If
    /// there is none yet, sees to it that the VM has a good token, and is to be
    /// called again a little later; it fails if that takes too long.
    ///
    /// The credential may be a pending one, and the machine may enrol once more
    /// after this, with a token that was on its way. Whoever verifies the machine
    /// asks again for the newest, and for its agent with `Hub::agent_with`.
    ///
    /// The VM deletes a file that it does not like without a word, so only a
    /// missing enrolment tells that something is wrong.
    pub async fn enrolled(
        &self,
        job: &mut Running,
        except: Option<CredentialId>,
        new_data: bool,
    ) -> Result<Option<CredentialId>, StepError> {
        let found = systems::enrolled(&self.0.pool, job.system, except).await;
        if let Some((credential, _)) = found.map_err(internal)? {
            return Ok(Some(credential));
        }
        // Before it waits for long: what counts is asked in `deliver`.
        let is_let_in = systems::is_let_in(&self.0.pool, job.system, except).await;
        if !is_let_in.map_err(internal)? {
            return Err(shut_out());
        }
        let timing = self.0.machine_timing;
        if waited(job, "enrolment") >= timing.enrol {
            let reason = "the machine was started, but did not connect to this service";
            return Err(StepError::Fail(reason.into()));
        }
        let delivered: Option<DateTime<Utc>> = noted(job, "delivered");
        if delivered.is_none_or(|at| since(at) >= timing.token) {
            self.deliver(job, except, new_data).await?;
        }
        Ok(None)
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
    async fn deliver(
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

    /// Whether the workspace behind `agent` is up; `None` if there is no
    /// connection. If not, ask again a little later; it fails if that takes too
    /// long.
    pub async fn is_up(
        &self,
        job: &mut Running,
        agent: Option<&AgentClient>,
    ) -> Result<bool, StepError> {
        let healthy = match agent {
            Some(agent) => healthy(agent).await,
            None => Err("the machine is not connected".into()),
        };
        let Err(reason) = healthy else {
            return Ok(true);
        };
        if waited(job, "workspace") >= self.0.machine_timing.workspace {
            let reason = format!("the machine's workspace did not come up: {reason}");
            return Err(StepError::Fail(reason));
        }
        tracing::debug!("job {}: not up yet: {reason}", job.id.0);
        Ok(false)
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

/// There is nowhere left to go back to, so what fails is tried for ever. The jobs
/// layer logs a [`StepError::Fail`] then as an error, and the owner is shown
/// that somebody has to help: see [`needs_admin`].
async fn going_back(job: &mut Running, tried: Tried) -> Tried {
    let error = match tried {
        Ok(next) => {
            if needs_admin(job) {
                forget(job, NEEDS_ADMIN);
            }
            return Ok(next);
        }
        // Nobody should be in the way for so long.
        Err(StepError::Retry(reason)) if job.step_age() >= STUCK => StepError::Fail(reason),
        Err(error) => error,
    };
    if matches!(error, StepError::Fail(_)) && !needs_admin(job) {
        note(job, NEEDS_ADMIN, &true);
        // The error would forget it. If this fails, the next try notes it.
        let _ = job.save().await;
    }
    Err(error)
}

/// The owner, or an administrator, wants no machine to get in as this system.
pub(super) fn shut_out() -> StepError {
    StepError::Fail("the system was disconnected before it was ready".into())
}

/// Whether the job can only go back once an admin has helped.
pub fn needs_admin(job: &Job) -> bool {
    job.phase == Phase::Back && noted(job, NEEDS_ADMIN) == Some(true)
}

/// What the owner is told then, and when a VM was left. `error` is why the
/// machine was to be removed.
pub fn left(error: Option<&str>) -> String {
    format!(
        "{}; its machine cannot be removed: an administrator has to look at it",
        error.unwrap_or("the machine could not be made")
    )
}

/// Whether people can work there: the agent speaks our protocol, commands run
/// as the user they should, and home and workspace can be written. The error is
/// for the user, and quotes nothing that the machine said.
pub async fn healthy(agent: &AgentClient) -> Result<(), String> {
    let health = agent.health().await.map_err(|error| error.to_string())?;
    if health.protocol != AGENT_PROTOCOL {
        return Err("its agent speaks another version of the protocol".into());
    }
    let id = run(agent, &["id", "-u"]).await?;
    if id.0 != 0 || id.1.trim_ascii() != b"1000" {
        return Err("commands do not run as the user they should".into());
    }
    const CAN_WRITE: &str = r#"for d in /workspace /home/claude; do f=$(mktemp "$d/.triple-c.XXXXXX") && rm "$f" || exit 1; done"#;
    match run(agent, &["sh", "-c", CAN_WRITE]).await?.0 {
        0 => Ok(()),
        _ => Err("its home or its workspace cannot be written".into()),
    }
}

/// Runs a command as the owner would, and gives its exit code and output.
pub(super) async fn run(agent: &AgentClient, command: &[&str]) -> Result<(i64, Vec<u8>), String> {
    let spec = ExecSpec {
        cmd: command.iter().map(|word| word.to_string()).collect(),
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    };
    let done = agent.exec(&spec, MAX_SMALL).await;
    let done = done.map_err(|error| error.to_string())?;
    Ok((done.exit_code, done.stdout))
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

/// Counts a failure that will hardly pass by itself. The step is tried again a
/// few times, and then the job goes back.
pub async fn failed(job: &mut Running, reason: String) -> StepError {
    match is_enough(job, "refusals").await {
        Ok(false) => StepError::Retry(reason),
        Ok(true) => StepError::Fail(reason),
        Err(error) => error,
    }
}

/// Counts a failure of this step under `what`, and says whether there were too
/// many. Each thing that is decided by it has a count of its own.
pub(super) async fn is_enough(job: &mut Running, what: &str) -> Result<bool, StepError> {
    let before: Option<(String, u32)> = noted(job, what);
    let here = format!("{:?} {}", job.phase, job.step);
    let count = 1 + before.map_or(0, |(step, count)| if step == here { count } else { 0 });
    note(job, what, &(here, count));
    // An error would forget it otherwise.
    job.save().await?;
    Ok(count >= MOST_REFUSALS)
}

/// Why is in the log only.
pub fn internal(error: impl Into<ApiError>) -> StepError {
    match error.into() {
        ApiError::Internal(cause) => tracing::error!("a job: {cause:#}"),
        other => tracing::error!("a job: {other:?}"),
    }
    StepError::Retry("internal error".into())
}

/// Keeps something in `job.data` for the steps that follow. Never a secret. An
/// error of the step forgets it, unless [`Running::save`] was called.
pub fn note(job: &mut Running, key: &str, value: &impl Serialize) {
    let value = serde_json::to_value(value).expect("notes are plain data");
    match job.data.as_object_mut() {
        Some(data) => {
            data.insert(key.into(), value);
        }
        None => job.data = json!({ key: value }),
    }
}

/// What was noted, if it was.
pub fn noted<T: DeserializeOwned>(job: &Job, key: &str) -> Option<T> {
    let value = job.data.get(key).filter(|value| !value.is_null())?;
    serde_json::from_value(value.clone()).ok()
}

pub fn forget(job: &mut Running, key: &str) {
    note(job, key, &Value::Null);
}

/// How long the step has waited for `what`: since this was first asked in it,
/// across tries, without the time that the service was down.
pub fn waited(job: &mut Running, what: &str) -> Duration {
    let key = format!("waits for {what}");
    let here = format!("{:?} {}", job.phase, job.step);
    let age = job.step_age();
    match noted::<(String, Duration)>(job, &key) {
        Some((step, begun)) if step == here => age.saturating_sub(begun),
        _ => {
            note(job, &key, &(here, age));
            Duration::ZERO
        }
    }
}

fn since(at: DateTime<Utc>) -> Duration {
    (Utc::now() - at).to_std().unwrap_or_default()
}
