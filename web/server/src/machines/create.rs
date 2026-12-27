//! Makes the VM of a new system, and takes it apart again if that fails.
//!
//! **Which volumes going back may destroy.** Destroying a VM destroys every
//! volume in its configuration, so each must be known to be this job's. The
//! database has both as soon as they can be known: the OS disk when the clone is
//! first proven, before anything else is done to it, and the data disk when it
//! is first seen. A crash or a lost answer can come before either is saved, so
//! what is about to be asked for is noted in the job first, with the call's
//! [`Running::act_now`]. Going back then takes `scsi0` for the OS disk only if
//! this job asked for the clone and saw none yet, and `scsi1` for the data disk
//! only if it asked for one and saw none yet; both must carry this VMID in their
//! names, which only Proxmox gives. Neither can hold anything of value then: the
//! VM is started only after both are saved. Any other disk was put there by
//! somebody else, and nothing at all is destroyed.
//!
//! **Which VMIDs are ours.** One that was reserved is a wish and not more. A
//! guest that has it is touched only once it is proven to be ours.

use std::time::Duration;

use anyhow::Context;
use chrono::Utc;
use sqlx::{Postgres, Transaction};

use super::set_up::SET_UP;
use super::work::{
    failed, forget, internal, is_enough, is_of, is_unlocked, left, note, noted, refused, run,
    shut_out, unknown_disk, waited, MachineWork, Proven, Tried,
};
use super::{Machine, Power};
use crate::agent::AgentClient;
use crate::jobs::{Job, Next, Phase, Running, StepError, To};
use crate::platforms::{Addressing, Platform};
use crate::proxmox::{
    self, Change, IpConfig, Marks, NotOurs, Number, Proxmox, PveError, TaskState, Upid, VmConfig,
    Vmid, VolumeId,
};
use crate::systems::{self, SystemId};

const RESERVE: &str = "reserve";
const CLONE: &str = "clone";
const CONFIGURE: &str = "configure";
const DATA_DISK: &str = "data_disk";
const FIREWALL: &str = "firewall";
const START: &str = "start";
const ENROL: &str = "enrol";
const VERIFY: &str = "verify";
const REMOVE: &str = "remove";

// What is noted in the job.
/// The VMID that a clone was asked for with.
const ASKED: &str = "clone_asked";
/// The tasks that may be that clone's.
const CLONES: &str = "clone_tasks";
/// Whether Proxmox gave an error of its own as the answer, and may be at it all the same.
const NOT_LISTED: &str = "clone_not_listed";
/// The VMIDs that were given up, since something else has them.
const GIVEN_UP: &str = "given_up";
/// Whether a data disk was asked for.
const DATA_ASKED: &str = "data_disk_asked";
/// Whether the VM was off when it was last seen, while going back.
const SEEN_OFF: &str = "seen_off";

/// What [`waited`] is told that a VM lacks that is not as it should be.
const UNPROVEN: &str = "proof";

/// What going back leaves in Proxmox.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    /// Somebody else may have the VMID and the address.
    Nothing,
    /// A VM that was not seen to be gone, and whether it was seen to be off.
    Vm { is_off: bool },
}

/// How many VMIDs a job tries. More than one is rare.
const MOST_VMIDS: usize = 5;

pub(super) fn first(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => RESERVE,
        Phase::Back => REMOVE,
    }
}

pub(super) fn limit(job: &Job) -> Option<Duration> {
    let minutes = |minutes: u64| Some(Duration::from_secs(60 * minutes));
    match job.step.as_str() {
        REMOVE => None,
        // The image is pulled then.
        VERIFY => minutes(20),
        _ => minutes(10),
    }
}

/// What the VMID of a new clone is about.
enum Clone {
    Ours(Box<Proven>),
    /// No guest has it.
    None,
    /// It may still become ours.
    Coming,
    /// Some other guest has it, or what is left of a clone that was killed.
    NotOurs,
}

impl MachineWork {
    pub(super) async fn create(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            RESERVE => self.reserve(job).await,
            CLONE => self.clone_template(job).await,
            CONFIGURE => self.configure(job).await,
            DATA_DISK => self.data_disk(job).await,
            FIREWALL => self.firewall(job).await,
            START => self.start(job).await,
            ENROL => self.enrol(job).await,
            VERIFY => self.verify(job).await,
            SET_UP => self.set_up(job, To::Done).await,
            REMOVE => self.remove(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    pub(super) fn again(&self) -> Tried {
        Ok(To::Again(self.state().machine_timing.look).into())
    }

    /// Finds a VMID and saves it.
    async fn reserve(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        if machine.vmid.is_some() {
            return Ok(To::Step(CLONE).into());
        }
        let platform = self.platform(&machine).await?;
        let proxmox = self.proxmox(&platform)?;
        let taken: Vec<i32> = sqlx::query_scalar(
            "SELECT vmid FROM machines WHERE platform_id = $1 AND vmid IS NOT NULL",
        )
        .bind(platform.id)
        .fetch_all(&self.state().pool)
        .await
        .context("cannot look up VMIDs")
        .map_err(internal)?;
        let given_up: Vec<i32> = noted(job, GIVEN_UP).unwrap_or_default();
        for number in platform.vmid_first.as_i32()..=platform.vmid_last.as_i32() {
            if taken.contains(&number) || given_up.contains(&number) {
                continue;
            }
            let vmid =
                Vmid::new(number.into()).map_err(|error| internal(anyhow::anyhow!(error)))?;
            match proxmox.number(vmid).await {
                Ok(Number::Free) => return self.take(job, vmid).await,
                Ok(Number::Taken | Number::Forbidden) => {}
                Err(error) => return Err(refused(job, error.into()).await),
            }
        }
        Err(StepError::Fail(
            "the platform has no VMID left for another system".into(),
        ))
    }

    async fn take(&self, job: &Running, vmid: Vmid) -> Tried {
        let mut tx = self.begin().await?;
        let saved = sqlx::query("UPDATE machines SET vmid = $2 WHERE system_id = $1")
            .bind(job.system)
            .bind(vmid.as_i32())
            .execute(&mut *tx)
            .await;
        match saved {
            Ok(_) => Ok(Next {
                tx: Some(tx),
                ..To::Step(CLONE).into()
            }),
            // Another system took it just now: look again.
            Err(error) if is_taken(&error) => Ok(To::Again(Duration::ZERO).into()),
            Err(error) => {
                let error = anyhow::Error::new(error).context("cannot save a VMID");
                Err(internal(error))
            }
        }
    }

    async fn clone_template(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let Some(vmid) = machine.vmid else {
            return Ok(To::Step(RESERVE).into());
        };
        let platform = self.platform(&machine).await?;
        let proxmox = self.proxmox(&platform)?;
        match self.find_clone(job, &machine, &platform, vmid).await? {
            Clone::Ours(proven) => {
                is_unlocked(proven.config())?;
                let os = os_disk(proven.config(), vmid).ok_or_else(|| {
                    StepError::Fail("the new machine does not have the template's disk".into())
                })?;
                let mut tx = self.begin().await?;
                save_volumes(&mut tx, job.system, Some(os), None).await?;
                Ok(Next {
                    tx: Some(tx),
                    ..To::Step(CONFIGURE).into()
                })
            }
            Clone::Coming => self.again(),
            Clone::None => {
                self.ask_for_clone(job, &platform, &proxmox, vmid).await?;
                self.again()
            }
            Clone::NotOurs => self.give_up(job, &platform, vmid).await,
        }
    }

    /// Looks what has the VMID.
    ///
    /// A clone is a task of the template, and out of sight until it ends. So the
    /// tasks that may be ours are looked at first: if none is left and the guest
    /// is still out of sight afterwards, it is not coming.
    async fn find_clone(
        &self,
        job: &mut Running,
        machine: &Machine,
        platform: &Platform,
        vmid: Vmid,
    ) -> Result<Clone, StepError> {
        let proxmox = self.proxmox(platform)?;
        let asked = noted(job, ASKED) == Some(vmid.as_i32());
        let is_under_way = asked && self.is_cloning(job, platform, &proxmox).await?;
        let expected = self.expected(machine, platform, vmid);
        self.settle(job, &proxmox, &expected).await?;
        match proxmox.prove(&expected, Marks::TagsOrDescription).await {
            Ok(owned) => Ok(Clone::Ours(Box::new(Proven { proxmox, owned }))),
            Err(NotOurs::Gone) => Ok(Clone::None),
            Err(NotOurs::Hidden)
                if (is_under_way || asked && noted(job, NOT_LISTED) == Some(true))
                    && waited(job, "clone") < self.state().machine_timing.clone =>
            {
                Ok(Clone::Coming)
            }
            Err(NotOurs::Hidden | NotOurs::Foreign(_)) => Ok(Clone::NotOurs),
            Err(error) => Err(refused(job, error).await),
        }
    }

    /// Whether a task runs that may be our clone. Without the answer to the call
    /// it may be any that the template has at the first look, but none that
    /// begins later: whatever a call does has begun by the time that a job goes
    /// on.
    async fn is_cloning(
        &self,
        job: &mut Running,
        platform: &Platform,
        proxmox: &Proxmox,
    ) -> Result<bool, StepError> {
        let node = &platform.node;
        let tasks: Vec<Upid> = match noted(job, CLONES) {
            Some(tasks) => tasks,
            None => match proxmox.running_tasks(node, platform.template_vmid).await {
                Ok(tasks) => tasks,
                Err(error) => return Err(refused(job, error.into()).await),
            },
        };
        let mut running = Vec::new();
        let (mut has_failed, mut was_in_the_way) = (false, false);
        for task in tasks {
            match proxmox.task(node, &task).await {
                Ok(TaskState::Running) => running.push(task),
                Ok(TaskState::Ok) => {}
                Ok(TaskState::Failed { why }) if why.is_transient() => was_in_the_way = true,
                Ok(TaskState::Failed { .. }) => has_failed = true,
                Err(error) => return Err(refused(job, error.into()).await),
            }
        }
        note(job, CLONES, &running);
        job.save().await?;
        if has_failed {
            return Err(failed(job, "copying the template failed at Proxmox".into()).await);
        }
        if was_in_the_way {
            return Err(StepError::Retry(PveError::TimedOut.to_string()));
        }
        Ok(!running.is_empty())
    }

    async fn ask_for_clone(
        &self,
        job: &mut Running,
        platform: &Platform,
        proxmox: &Proxmox,
        vmid: Vmid,
    ) -> Result<(), StepError> {
        note(job, ASKED, &vmid.as_i32());
        forget(job, CLONES);
        forget(job, NOT_LISTED);
        forget(job, "waits for clone");
        let (id, installation) = (job.system.0.simple().to_string(), self.state().installation);
        let name = format!("tc-{}", &id[..8]);
        let description = proxmox::description(installation, job.system);
        let call = proxmox.clone_template(
            platform.template_vmid,
            vmid,
            &name,
            &description,
            &platform.pool,
        );
        // The call is not made before this.
        let mut end = None;
        let call = async {
            let answer = call.await;
            end = answer.as_ref().err().copied();
            answer
        };
        match self.call(job, call).await {
            Ok(task) => {
                note(job, CLONES, &[&task]);
                Ok(())
            }
            Err(error) => {
                if matches!(end, Some(NotOurs::Pve(PveError::Refused(500..=599)))) {
                    note(job, NOT_LISTED, &true);
                    job.save().await?;
                }
                Err(error)
            }
        }
    }

    /// Lets go of a VMID that something else has, and takes another.
    async fn give_up(&self, job: &mut Running, platform: &Platform, vmid: Vmid) -> Tried {
        let name = &platform.name;
        if noted(job, ASKED) == Some(vmid.as_i32()) {
            // Not for a mistake of the moment: a good clone would be left there.
            if !is_enough(job, "missing_clone").await? {
                let reason = "the copy of the template did not appear";
                return Err(StepError::Retry(reason.into()));
            }
            tracing::error!(
                "platform {name:?}: the copy of the template with VMID {vmid} did not appear in \
                 time, and another VMID is used. An interrupted copy is left there locked and in \
                 no pool, and one that was only slow may still appear, turned off: look at VMID \
                 {vmid} in Proxmox. It is such a copy only if its description names system {}",
                job.system.0
            );
        } else {
            tracing::warn!("platform {name:?}: VMID {vmid} was taken by somebody else");
        }
        let mut given_up: Vec<i32> = noted(job, GIVEN_UP).unwrap_or_default();
        given_up.push(vmid.as_i32());
        note(job, GIVEN_UP, &given_up);
        for key in [ASKED, CLONES, NOT_LISTED, "missing_clone", "refusals"] {
            forget(job, key);
        }
        if given_up.len() >= MOST_VMIDS {
            // Going back then leaves this one alone too.
            job.save().await?;
            let reason = "the machine could not be made: its VMID was taken each time";
            return Err(StepError::Fail(reason.into()));
        }
        let mut tx = self.begin().await?;
        sqlx::query("UPDATE machines SET vmid = NULL WHERE system_id = $1")
            .bind(job.system)
            .execute(&mut *tx)
            .await
            .context("cannot give up a VMID")
            .map_err(internal)?;
        Ok(Next {
            tx: Some(tx),
            ..To::Step(RESERVE).into()
        })
    }

    /// Everything that is no disk. The VM is off, so what an earlier try left
    /// pending is made with the next change.
    async fn configure(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let platform = self.platform(&machine).await?;
        let proven = self.look(job, &machine, Marks::TagsOrDescription).await?;
        has_no_odd_disk(&machine, proven.config())?;
        // First and alone: from then on the VM is known by them.
        let tags = proxmox::tags(self.state().installation, job.system);
        if !tags.iter().all(|tag| proven.config().tags.contains(tag)) {
            self.change(job, &proven, &[Change::Tags]).await?;
            return Ok(To::Again(Duration::ZERO).into());
        }
        // A platform may be used without a check.
        if let Some(extra) = proven.config().extras.first() {
            return Err(StepError::Fail(format!(
                "the platform's template has {extra} set, which no system may have"
            )));
        }
        let changes = settings(&machine, &platform, proven.config()).map_err(StepError::Fail)?;
        self.change(job, &proven, &changes).await?;
        Ok(To::Step(DATA_DISK).into())
    }

    async fn change(
        &self,
        job: &mut Running,
        proven: &Proven,
        changes: &[Change],
    ) -> Result<(), StepError> {
        let call = proven.proxmox.configure(&proven.owned, changes);
        self.act(job, "setting up the machine", proven, call).await
    }

    async fn data_disk(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let proven = self.look(job, &machine, Marks::Tags).await?;
        let config = proven.config();
        let mut found = machine.clone();
        self.recognise(job, &mut found, config);
        has_no_odd_disk(&found, config)?;
        if let (Some(volume), false) = (config.volume("scsi1"), config.has_pending_disk()) {
            let mut tx = self.begin().await?;
            save_volumes(&mut tx, job.system, None, Some(volume)).await?;
            return Ok(Next {
                tx: Some(tx),
                ..To::Step(FIREWALL).into()
            });
        }
        if config.has_pending_disk() {
            // It is ours, since it is not an odd one: any change completes it.
            self.change(job, &proven, &[Change::OnBoot(false)]).await?;
        } else {
            let platform = self.platform(&machine).await?;
            note(job, DATA_ASKED, &true);
            let disk = Change::NewDataDisk {
                storage: platform.storage,
                gib: machine.data_gib as u32,
            };
            self.change(job, &proven, &[disk]).await?;
        }
        Ok(To::Again(Duration::ZERO).into())
    }

    /// Before the first start, so that the VM never runs without it.
    async fn firewall(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let platform = self.platform(&machine).await?;
        let firewall = platform.network.firewall(machine.address);
        let proven = self.look(job, &machine, Marks::Tags).await?;
        let call = proven.proxmox.set_firewall(&proven.owned, &firewall);
        self.call(job, call).await?;
        Ok(To::Step(START).into())
    }

    async fn start(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let os = machine.os_volume.as_ref();
        let os = os.ok_or_else(|| StepError::Fail("the machine has no OS disk".into()))?;
        match self.boot(job, &machine, os, None).await? {
            true => Ok(To::Step(ENROL).into()),
            false => self.again(),
        }
    }

    async fn enrol(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        match self.enrolled(job, None, !machine.data_ready).await? {
            Some(_) => Ok(To::Step(VERIFY).into()),
            None => self.again(),
        }
    }

    /// Makes sure that the machine works, and makes its credential the active
    /// one.
    ///
    /// The machine may enrol once more at any time: a second token can have been
    /// on its way while it used the first. Its newest credential is then only a
    /// pending one, but the one that it has: there is no older machine here that
    /// is worth keeping.
    async fn verify(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let enrolled = systems::enrolled(&self.state().pool, job.system, None).await;
        let Some((credential, _)) = enrolled.map_err(internal)? else {
            return Err(shut_out());
        };
        let agent = self.state().hub.agent_with(credential).ok();
        if !self.is_up(job, agent.as_ref()).await? {
            return self.again();
        }
        let platform = self.platform(&machine).await?;
        let reaches = match &agent {
            Some(agent) => reaches_proxmox(agent, &platform).await,
            None => None,
        };
        let mut tx = self.begin().await?;
        sqlx::query(
            "UPDATE platforms SET api_reachable = coalesce($2, api_reachable) WHERE id = $1",
        )
        .bind(platform.id)
        .bind(reaches)
        .execute(&mut *tx)
        .await
        .context("cannot save what a system can reach")
        .map_err(internal)?;
        let locked = systems::lock(&mut tx, job.system).await;
        locked.map_err(internal)?;
        let newest = systems::enrolled(&mut *tx, job.system, None).await;
        if newest.map_err(internal)?.map(|(newest, _)| newest) != Some(credential) {
            // It was another that was found well.
            return self.again();
        }
        // Also if it is active already: a token that was not used must not be
        // good any more.
        let activated = systems::activate(&mut tx, credential).await;
        activated.map_err(internal)?;
        // From here on the disk may hold what somebody put there.
        sqlx::query(
            "UPDATE machines SET data_ready = true, power = $2, power_since = $3, failure = NULL
             WHERE system_id = $1",
        )
        .bind(job.system)
        .bind(Power::Running)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("cannot save that a machine is ready")
        .map_err(internal)?;
        let (hub, system) = (self.state().hub.clone(), job.system);
        Ok(Next {
            // It is ready, whatever comes of the rest.
            to: To::StepForGood(SET_UP),
            tx: Some(tx),
            after: Some(Box::new(move || hub.activate(system, credential))),
        })
    }

    // Going back.

    /// Destroys what the job has made, as far as it is proven to be that. One
    /// change at a time, each after a new look.
    async fn remove(&self, job: &mut Running) -> Tried {
        let machine = super::find(&self.state().pool, job.system).await;
        let Some(mut machine) = machine.map_err(internal)? else {
            if let Some(vmid) = noted::<i32>(job, ASKED) {
                tracing::error!(
                    "job {}: the machine of system {} is not in the database any more, so its VM \
                     with VMID {vmid} was left alone: look at it in Proxmox",
                    job.id.0,
                    job.system.0
                );
            }
            return Ok(To::Done.into());
        };
        if machine.data_ready {
            // It cannot come to this. If it does, the data counts for more.
            tracing::error!("job {}: a machine in use is not removed", job.id.0);
            return Ok(To::Done.into());
        }
        let Some(vmid) = machine.vmid else {
            return self.removed(job, Left::Nothing).await;
        };
        if noted(job, ASKED) != Some(vmid.as_i32()) {
            // Whatever has the VMID, it is not this job's.
            return self.removed(job, Left::Nothing).await;
        }
        let platform = self.platform(&machine).await?;
        match self.find_clone(job, &machine, &platform, vmid).await? {
            Clone::None => self.removed(job, Left::Nothing).await,
            Clone::Coming => self.again(),
            // Also what is left of a clone, or of destroying the VM, that did not
            // get to its end: it is out of sight, and may be anything.
            Clone::NotOurs => {
                self.has_waited(job).await?;
                self.leave(job, &platform, vmid).await
            }
            Clone::Ours(proven) => {
                if proven.config().lock.is_some() {
                    self.stop_waiting(job).await?;
                }
                is_unlocked(proven.config())?;
                if self.recognise(job, &mut machine, proven.config()) {
                    let (os, data) = (machine.os_volume.as_ref(), machine.data_volume.as_ref());
                    let mut tx = self.begin().await?;
                    save_volumes(&mut tx, job.system, os, data).await?;
                    let committed = tx.commit().await.context("cannot save volumes");
                    committed.map_err(internal)?;
                }
                if let Some(slot) = odd_disk(&machine, proven.config()) {
                    self.has_waited(job).await?;
                    tracing::error!("VMID {vmid} has a disk in {slot} that is not known");
                    self.see_power(job, &proven).await?;
                    return self.leave(job, &platform, vmid).await;
                }
                self.stop_waiting(job).await?;
                self.take_apart(job, &proven).await
            }
        }
    }

    /// The VM is ours, and so are all its disks. `proven` is from right before,
    /// and there is one question and one change until it is used up: a Proxmox
    /// that is slow to answer must not make it too old each time.
    async fn take_apart(&self, job: &mut Running, proven: &Proven) -> Tried {
        // There is nothing on it that is worth a shutdown.
        if !self.see_power(job, proven).await? {
            let call = proven.proxmox.stop(&proven.owned);
            self.act(job, "turning the machine off", proven, call)
                .await?;
        } else if proven.config().is_protected {
            self.change(job, proven, &[Change::Protection(false)])
                .await?;
        } else {
            // Each of them is known; Proxmox is asked once more whether there
            // are others.
            let volumes = proven.config().volumes();
            let call = proven.proxmox.destroy(&proven.owned, &volumes);
            self.act(job, "removing the machine", proven, call).await?;
        }
        Ok(To::Again(Duration::ZERO).into())
    }

    /// Says whether the VM is off, and notes it for [`MachineWork::leave`].
    async fn see_power(&self, job: &mut Running, proven: &Proven) -> Result<bool, StepError> {
        let is_off = self.power(job, proven).await? == proxmox::Power::Stopped;
        note(job, SEEN_OFF, &is_off);
        Ok(is_off)
    }

    /// Fails until the VM was not as it should be at every look for a long time:
    /// a wrong look, or a few, may be a mistake of the moment.
    pub(super) async fn has_waited(&self, job: &mut Running) -> Result<(), StepError> {
        let is_over = waited(job, UNPROVEN) >= self.state().machine_timing.unproven;
        // The error would forget since when.
        job.save().await?;
        match is_over {
            true => Ok(()),
            false => Err(StepError::Retry(
                "Proxmox does not show the machine as this service left it".into(),
            )),
        }
    }

    /// The VM is as it should be, so [`MachineWork::has_waited`] begins anew.
    pub(super) async fn stop_waiting(&self, job: &mut Running) -> Result<(), StepError> {
        let key = format!("waits for {UNPROVEN}");
        if noted::<serde_json::Value>(job, &key).is_some() {
            forget(job, &key);
            job.save().await?;
        }
        Ok(())
    }

    /// Ends the job without touching a guest that is not proven to be ours. It
    /// was not seen to be gone, so nobody else gets its VMID or its address, and
    /// the row keeps its disks. It also counts for what may run at a time, if it
    /// was not off when it was last seen.
    async fn leave(&self, job: &mut Running, platform: &Platform, vmid: Vmid) -> Tried {
        tracing::error!(
            "platform {:?}: VMID {vmid} was made for system {}, but cannot be proven to be \
             this service's as it is now, so it was left alone: look at it in Proxmox",
            platform.name,
            job.system.0
        );
        let is_off = noted(job, SEEN_OFF) == Some(true);
        self.removed(job, Left::Vm { is_off }).await
    }

    /// The end.
    async fn removed(&self, job: &mut Running, what: Left) -> Tried {
        let reason = job.error.as_deref();
        let (reason, power) = match what {
            Left::Nothing => (
                reason.unwrap_or("the machine could not be made").into(),
                None,
            ),
            Left::Vm { is_off } => (left(reason), is_off.then_some(Power::Stopped)),
        };
        let mut tx = self.begin().await?;
        let revoked = systems::revoke_all(&mut tx, job.system).await;
        revoked.map_err(internal)?;
        sqlx::query(
            "UPDATE machines SET failure = $2, wanted = 'stopped', power = $4,
                 power_since = CASE WHEN $4 IS NULL THEN NULL ELSE now() END,
                 vmid = CASE WHEN $3 THEN NULL ELSE vmid END,
                 address = CASE WHEN $3 THEN NULL ELSE address END,
                 os_volume = CASE WHEN $3 THEN NULL ELSE os_volume END,
                 data_volume = CASE WHEN $3 THEN NULL ELSE data_volume END
             WHERE system_id = $1",
        )
        .bind(job.system)
        .bind(reason)
        .bind(what == Left::Nothing)
        .bind(power)
        .execute(&mut *tx)
        .await
        .context("cannot save that a machine failed")
        .map_err(internal)?;
        let (hub, system) = (self.state().hub.clone(), job.system);
        Ok(Next {
            to: To::Done,
            tx: Some(tx),
            after: Some(Box::new(move || hub.disconnect_system(system))),
        })
    }

    /// Fills in the volumes that this job made and has not saved yet: see the
    /// top of this file. Says whether there were any.
    fn recognise(&self, job: &Job, machine: &mut Machine, config: &VmConfig) -> bool {
        let before = machine.clone();
        let Some(vmid) = machine.vmid else {
            return false;
        };
        if machine.os_volume.is_none() && noted(job, ASKED) == Some(vmid.as_i32()) {
            machine.os_volume = os_disk(config, vmid).cloned();
        }
        if machine.data_volume.is_none() && noted(job, DATA_ASKED) == Some(true) {
            let volume = config.volume("scsi1").or(config.volume("scsi1 (pending)"));
            machine.data_volume = volume.filter(|volume| is_of(volume, vmid)).cloned();
        }
        *machine != before
    }
}

fn is_taken(error: &sqlx::Error) -> bool {
    let error = error.as_database_error();
    error.is_some_and(|error| error.constraint() == Some("machines_vmid"))
}

fn os_disk(config: &VmConfig, vmid: Vmid) -> Option<&VolumeId> {
    config.volume("scsi0").filter(|volume| is_of(volume, vmid))
}

/// The slot of a disk that is neither saved nor recognised.
fn odd_disk(machine: &Machine, config: &VmConfig) -> Option<String> {
    unknown_disk(machine, machine.os_volume.as_ref(), None, config)
}

/// Somebody else was at work on the new VM. It is not finished then.
fn has_no_odd_disk(machine: &Machine, config: &VmConfig) -> Result<(), StepError> {
    match odd_disk(machine, config) {
        Some(slot) => Err(StepError::Fail(format!(
            "the machine was left alone: it has a disk in {slot} that this service did not make"
        ))),
        None => Ok(()),
    }
}

/// All settings of a new VM but its tags and disks.
fn settings(
    machine: &Machine,
    platform: &Platform,
    config: &VmConfig,
) -> Result<Vec<Change>, String> {
    let net0 = config.net0.as_ref();
    let mac = net0.map(|net0| net0.mac.clone());
    let mac = mac.ok_or("the template has no network card that this service understands")?;
    let mut changes = vec![
        Change::Cores(machine.cores as u32),
        Change::MemoryMib(machine.memory_mib as u32),
        Change::OnBoot(false),
        Change::Protection(true),
        Change::Net0 {
            mac,
            bridge: platform.bridge.clone(),
        },
    ];
    match (&platform.network.addressing, machine.address) {
        (Addressing::Dhcp, None) => changes.push(Change::IpConfig(IpConfig::Dhcp)),
        // It may have been moved elsewhere, and this address would not work there.
        (Addressing::Static(range), Some(address)) if range.reaches(address) => {
            changes.push(Change::IpConfig(IpConfig::Static {
                address,
                prefix: range.prefix,
                gateway: range.gateway,
            }));
            changes.push(Change::NameServer(range.dns.clone()));
        }
        _ => return Err("the platform's network was changed meanwhile; try again".into()),
    }
    Ok(changes)
}

async fn save_volumes(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    os: Option<&VolumeId>,
    data: Option<&VolumeId>,
) -> Result<(), StepError> {
    sqlx::query(
        "UPDATE machines SET os_volume = coalesce($2, os_volume),
             data_volume = coalesce($3, data_volume)
         WHERE system_id = $1",
    )
    .bind(system)
    .bind(os.map(VolumeId::as_str))
    .bind(data.map(VolumeId::as_str))
    .execute(&mut **tx)
    .await
    .context("cannot save volumes")
    .map_err(internal)?;
    Ok(())
}

/// Whether the workspace can connect to the Proxmox API, which it should not.
/// `None` if that cannot be told. The owner could falsify it, so it only
/// informs the admin.
async fn reaches_proxmox(agent: &AgentClient, platform: &Platform) -> Option<bool> {
    let host = platform.url.host()?.to_string();
    let host = host.trim_matches(['[', ']']);
    let port = platform.url.port_or_known_default()?.to_string();
    const TRY: &str = r#"exec 3<>"/dev/tcp/$0/$1""#;
    let command = ["timeout", "3", "bash", "-c", TRY, host, &port];
    match run(agent, &command).await.ok()?.0 {
        0 => Some(true),
        // Refused, or too late.
        1 | 124 => Some(false),
        _ => None,
    }
}
