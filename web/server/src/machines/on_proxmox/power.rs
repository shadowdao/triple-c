//! Starts and stops the VM of a system at Proxmox. Neither changes a disk.

use std::time::Duration;

use super::work::Unused;
use crate::jobs::{Next, Running, StepError, To};
use crate::machines::power::{END, PROVE, START, STOP};
use crate::machines::work::{failed, note, noted, MachineWork, Off, Tried};
use crate::machines::{Machine, Power};
use crate::proxmox::Marks;

/// Whether this job has started the VM already.
const STARTED: &str = "started";

/// What shows that a VM is this system's. One that a failed creation left may
/// not have got its tags.
pub(super) fn marks(machine: &Machine) -> Marks {
    match machine.data_ready {
        true => Marks::Tags,
        false => Marks::TagsOrDescription,
    }
}

impl MachineWork {
    pub(in crate::machines) async fn start_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            PROVE => self.may_start(job).await,
            START => self.turn_on(job).await,
            END => self.end_start(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    pub(in crate::machines) async fn stop_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            STOP => self.turn_off(job).await,
            END => Ok(self.end()),
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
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
}
