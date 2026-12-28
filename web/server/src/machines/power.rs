//! Starts and stops the VM of a system. Neither changes a disk, and there is
//! hardly anything to undo: only a start that never reached Proxmox gives the
//! room back that was taken for it.
//!
//! Whoever asks for a start has the platform's limits applied and sets
//! `wanted` in the same transaction. After that `wanted` and `power` are saved
//! together, with what Proxmox said, here or by [`crate::reconcile`].

use std::time::Duration;

use anyhow::Context;
use sqlx::{Postgres, Transaction};

use super::work::{failed, internal, note, noted, MachineWork, Off, Tried, Unused};
use super::{Machine, Power, Wanted};
use crate::auth::terminal;
use crate::jobs::{Job, Next, Phase, Running, StepError, To};
use crate::ports;
use crate::proxmox::Marks;
use crate::systems::{self, SystemId};
use crate::updates::door;

const PROVE: &str = "prove";
const START: &str = "start";
const STOP: &str = "stop";
/// Going back.
const END: &str = "end";

/// Whether this job has started the VM already.
const STARTED: &str = "started";
/// Whether Proxmox may have been asked to start the VM, with or without an
/// answer. Noted by [`MachineWork::runs`].
pub(super) const START_CALLED: &str = "start called";

pub(super) fn first_of_start(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => PROVE,
        Phase::Back => END,
    }
}

pub(super) fn first_of_stop(phase: Phase) -> &'static str {
    match phase {
        Phase::Forward => STOP,
        Phase::Back => END,
    }
}

pub(super) fn limit(job: &Job) -> Option<Duration> {
    (job.step != END).then_some(Duration::from_secs(10 * 60))
}

/// What shows that a VM is this system's. One that a failed creation left may
/// not have got its tags.
pub(super) fn marks(machine: &Machine) -> Marks {
    match machine.data_ready {
        true => Marks::Tags,
        false => Marks::TagsOrDescription,
    }
}

impl MachineWork {
    pub(super) async fn start_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            PROVE => self.may_start(job).await,
            START => self.turn_on(job).await,
            END => self.end_start(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    pub(super) async fn stop_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            STOP => self.turn_off(job).await,
            END => Ok(self.end()),
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    /// Nothing has changed at Proxmox but perhaps the power, which the next
    /// look at the platform finds out.
    pub(super) fn end(&self) -> Next {
        let wake = self.state().wake_reconcile.clone();
        Next {
            after: Some(Box::new(move || wake.notify_one())),
            ..To::Done.into()
        }
    }

    /// Without a call the VM does what it did before, which nobody may be able to
    /// see now. After one, only Proxmox can say whether it runs.
    async fn end_start(&self, job: &mut Running) -> Tried {
        if noted(job, START_CALLED) == Some(true) {
            return Ok(self.end());
        }
        let mut tx = self.begin().await?;
        let locked = systems::lock(&mut tx, job.system).await;
        locked.map_err(internal)?;
        let machine = super::find(&mut *tx, job.system).await;
        let power = machine.map_err(internal)?.and_then(|machine| machine.power);
        if power != Some(Power::Running) {
            sqlx::query("UPDATE machines SET wanted = 'stopped' WHERE system_id = $1")
                .bind(job.system)
                .execute(&mut *tx)
                .await
                .context("cannot save that a machine was not started")
                .map_err(internal)?;
        }
        Ok(Next {
            tx: Some(tx),
            ..self.end()
        })
    }

    async fn may_start(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        if !machine.data_ready {
            return Err(StepError::Fail("the system was never ready".into()));
        }
        self.look(job, &machine, Marks::Tags).await?;
        Ok(To::Step(START).into())
    }

    /// Done once Proxmox says that it runs. Its connector then calls by itself,
    /// with the credential that it has.
    async fn turn_on(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        let os = machine.os_volume.as_ref();
        let os = os.ok_or_else(|| StepError::Fail("the machine has no OS disk".into()))?;
        if self.runs(job, &machine, os, Unused::Any).await? {
            let tx = self.saved(job.system, Power::Running).await?;
            return Ok(Next {
                tx: Some(tx),
                ..To::Done.into()
            });
        }
        // It was off, and was started just now, so look once more. One that is
        // off again each time is not started for ever.
        if noted(job, STARTED) == Some(true) {
            let reason = "the machine was started, but turned off again";
            return Err(failed(job, reason.into()).await);
        }
        note(job, STARTED, &true);
        Ok(To::Again(Duration::ZERO).into())
    }

    async fn turn_off(&self, job: &mut Running) -> Tried {
        let machine = self.machine(job.system).await?;
        if machine.vmid.is_none() {
            return Ok(To::Done.into());
        }
        let how = Off::Gently(self.state().machine_timing.shutdown);
        if self.power_off(job, &machine, marks(&machine), how).await? {
            // Whether it is off shows at the next look.
            return Ok(To::Again(Duration::ZERO).into());
        }
        let tx = self.saved(job.system, Power::Stopped).await?;
        // The machine did not say goodbye if its plug was pulled.
        let (hub, system) = (self.state().hub.clone(), job.system);
        Ok(Next {
            to: To::Done,
            tx: Some(tx),
            after: Some(Box::new(move || hub.disconnect_system(system))),
        })
    }

    pub(super) async fn saved(
        &self,
        system: SystemId,
        power: Power,
    ) -> Result<Transaction<'static, Postgres>, StepError> {
        let mut tx = self.begin().await?;
        let locked = systems::lock(&mut tx, system).await;
        locked.map_err(internal)?;
        let saved = save(&mut tx, system, power).await;
        saved.map_err(internal)?;
        Ok(tx)
    }
}

/// What is wanted of a machine that does this. One that somebody has turned off,
/// in it or at Proxmox, leaves its room to others. What a failed creation left
/// is never wanted, whether it runs or not.
pub(crate) fn wanted(data_ready: bool, power: Power) -> Wanted {
    match power {
        Power::Running if data_ready => Wanted::Running,
        _ => Wanted::Stopped,
    }
}

/// Saves what Proxmox said, and what is [`wanted`] then. The caller has locked
/// the system.
pub(crate) async fn save(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    power: Power,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE machines SET power = $2,
             power_since = CASE WHEN power IS DISTINCT FROM $2 THEN now() ELSE power_since END,
             wanted = CASE WHEN data_ready THEN $3 ELSE $4 END
         WHERE system_id = $1",
    )
    .bind(system)
    .bind(power)
    .bind(wanted(true, power))
    .bind(wanted(false, power))
    .execute(&mut **tx)
    .await
    .context("cannot save whether a machine runs")?;
    if power == Power::Stopped {
        end_use(tx, system).await?;
    }
    Ok(())
}

/// The machine was turned off, and is to run again. What is wanted stays, and so its room
/// is not given to others. The caller has locked the system.
pub(super) async fn pause(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE machines SET power = 'stopped',
             power_since = CASE WHEN power IS DISTINCT FROM 'stopped' THEN now()
                                ELSE power_since END
         WHERE system_id = $1",
    )
    .bind(system)
    .execute(&mut **tx)
    .await
    .context("cannot save that a machine is off for a while")?;
    end_use(tx, system).await
}

async fn end_use(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> anyhow::Result<()> {
    // It may be updated before anybody gets in again.
    door::was_off(&mut **tx, system).await?;
    // No terminal outlives that.
    terminal::withdraw_all(&mut **tx, system).await?;
    // Nor does anybody who was let in at one of its ports.
    ports::end_all(tx, system).await
}
