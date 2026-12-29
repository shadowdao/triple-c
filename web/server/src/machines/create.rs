//! Makes the machine of a new system, and says what became of it if that fails. The VM is
//! made in [`super::on_proxmox`], and the instance in [`super::on_ec2`].

use std::time::Duration;

use anyhow::Context;
use chrono::Utc;
use sqlx::{Postgres, Transaction};

use super::work::{internal, left, MachineWork, Tried};
use super::Power;
use crate::jobs::{Job, Next, Phase, Running, To};
use crate::systems::{self, CredentialId};

// The steps that every platform has. Each has others in between.
pub(super) const RESERVE: &str = "reserve";
pub(super) const START: &str = "start";
pub(super) const ENROL: &str = "enrol";
pub(super) const VERIFY: &str = "verify";
/// Going back.
pub(super) const REMOVE: &str = "remove";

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

/// What going back leaves on the platform.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    /// Somebody else may have the VMID and the address.
    Nothing,
    /// A VM that was not seen to be gone, and whether it was seen to be off.
    Vm { is_off: bool },
    /// AWS has made a machine, or never said whether it has, and shows none. The row keeps its
    /// ID and the job that has asked for it.
    Unseen { is_made: bool },
}

impl MachineWork {
    pub(super) fn again(&self) -> Tried {
        Ok(To::Again(self.state().machine_timing.look).into())
    }

    /// The end of the step that found the machine with this `credential` well: makes it
    /// the active one, unless it has enrolled once more since.
    pub(super) async fn verified(
        &self,
        job: &mut Running,
        mut tx: Transaction<'static, Postgres>,
        credential: CredentialId,
    ) -> Tried {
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
        // It is ready, whatever comes of the rest.
        self.goes_on_ready(job, tx, credential).await
    }

    /// The end.
    pub(super) async fn removed(&self, job: &mut Running, what: Left) -> Tried {
        let reason = job.error.as_deref();
        let (reason, power) = match what {
            Left::Nothing => (
                reason.unwrap_or("the machine could not be made").into(),
                None,
            ),
            Left::Unseen { is_made } => (
                format!(
                    "{}; AWS {} a machine all the same, which costs money, and shows none so far: \
                     an administrator has to look at AWS, or to delete this system, which looks \
                     for it once more",
                    reason.unwrap_or("the machine could not be made"),
                    if is_made { "has made" } else { "may have made" }
                ),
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
                 instance_id = CASE WHEN $3 THEN NULL ELSE instance_id END,
                 launch_job = CASE WHEN $3 THEN NULL ELSE launch_job END,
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
