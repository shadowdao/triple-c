//! What an update asks of Proxmox about a VM that gives no sign.

use crate::jobs::{Running, StepError};
use crate::machines::work::{forget, is_enough, MachineWork, Off};
use crate::machines::Machine;
use crate::proxmox::{Marks, NotOurs};

/// How often in a row Proxmox had no such VM.
const MISSING: &str = "missing";

impl MachineWork {
    /// Whether Proxmox says for certain, some times in a row, that there is no such VM. Then
    /// nothing can be installing in it.
    pub(in crate::machines) async fn is_gone(
        &self,
        job: &mut Running,
        machine: &Machine,
    ) -> Result<bool, StepError> {
        // An error here would forget since when it is silent.
        let Ok(place) = self.place(machine).await else {
            return Ok(false);
        };
        match place.proxmox.prove(&place.expected, Marks::Tags).await {
            Err(NotOurs::Gone) => is_enough(job, MISSING).await,
            _ => {
                forget(job, MISSING);
                Ok(false)
            }
        }
    }

    /// Whether the VM itself gives a sign, whatever is with its connection. `None` if nobody
    /// can say.
    pub(in crate::machines) async fn answers(
        &self,
        job: &mut Running,
        machine: &Machine,
    ) -> Option<bool> {
        let proven = self.prove(job, machine, Marks::Tags).await.ok()?;
        proven.proxmox.agent_ping(&proven.owned).await.ok()
    }

    pub(in crate::machines) async fn is_switched_off(
        &self,
        job: &mut Running,
        machine: &Machine,
    ) -> Result<(), StepError> {
        let how = Off::Gently(self.state().machine_timing.shutdown);
        while self.power_off(job, machine, Marks::Tags, how).await? {
            // Whether it is off shows at the next look.
        }
        // It did not say goodbye if its plug was pulled.
        self.state().hub.disconnect_system(job.system);
        Ok(())
    }
}
