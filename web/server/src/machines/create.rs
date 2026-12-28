//! Makes the machine of a new system, and says what became of it if that fails. The VM is
//! made in [`super::on_proxmox`].

use std::time::Duration;

use anyhow::Context;

use super::work::{internal, left, MachineWork, Tried};
use super::Power;
use crate::jobs::{Job, Next, Phase, Running, To};
use crate::systems;

pub(super) const RESERVE: &str = "reserve";
pub(super) const VERIFY: &str = "verify";
pub(super) const REMOVE: &str = "remove";

/// What going back leaves in Proxmox.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    /// Somebody else may have the VMID and the address.
    Nothing,
    /// A VM that was not seen to be gone, and whether it was seen to be off.
    Vm { is_off: bool },
}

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

impl MachineWork {
    pub(super) fn again(&self) -> Tried {
        Ok(To::Again(self.state().machine_timing.look).into())
    }

    /// The end.
    pub(super) async fn removed(&self, job: &mut Running, what: Left) -> Tried {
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
}
