//! Starts and stops the instance of a system. Its disks stay, and cost money also while it is
//! off. Its address is another one after each start.

use std::time::Duration;

use super::work::{not_shown, Place, Seen};
use super::OnEc2;
use crate::aws::ec2::{Ec2Error, InstanceState, OwnedInstance};
use crate::jobs::{Next, Running, StepError, To};
use crate::machines::power::{END, PROVE, START, START_CALLED, STOP};
use crate::machines::work::{failed, forget, note, noted, waited, Tried};
use crate::machines::{Machine, Power};

/// Whether AWS has agreed to what this job wants.
const ASKED: &str = "asked";
/// Whether the instance was seen on its way to run.
const PENDING: &str = "pending";
/// What [`waited`] is told until AWS shows what it has agreed to.
const CHANGE: &str = "its change";

impl OnEc2<'_> {
    pub(super) async fn start_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            PROVE => self.may_start(job).await,
            START => self.turn_on(job).await,
            END => self.0.end_start(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    pub(super) async fn stop_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            STOP => self.turn_off(job).await,
            END => Ok(self.0.end()),
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    async fn may_start(&self, job: &mut Running) -> Tried {
        let machine = self.0.machine(job.system).await?;
        if !machine.data_ready {
            return Err(StepError::Fail("the system was never ready".into()));
        }
        let (_, owned) = self.find(job, &machine).await?;
        is_there(&owned)?;
        Ok(To::Step(START).into())
    }

    /// The instance, proven right now.
    async fn find(
        &self,
        job: &mut Running,
        machine: &Machine,
    ) -> Result<(Place, Box<OwnedInstance>), StepError> {
        let Some(instance) = &machine.instance else {
            return Err(StepError::Fail("the system has no machine".into()));
        };
        let place = self.place(machine).await?;
        match self.look(job, machine, &place, instance).await? {
            Seen::Ours(owned) => Ok((place, owned)),
            // The step's limit ends this.
            Seen::Unsure(None) => Err(not_shown()),
            Seen::Unsure(Some(_)) => Err(StepError::Retry(
                "AWS does not show the machine's tags, or not yet".into(),
            )),
            Seen::Foreign(what) => {
                Err(failed(job, format!("the machine was left alone: {what}")).await)
            }
        }
    }

    /// Done once AWS says that it runs. Its connector then calls by itself, with the credential
    /// that it has.
    async fn turn_on(&self, job: &mut Running) -> Tried {
        let machine = self.0.machine(job.system).await?;
        let (place, owned) = self.find(job, &machine).await?;
        is_there(&owned)?;
        match owned.instance().state {
            InstanceState::Running => {
                let tx = self.0.saved(job.system, Power::Running).await?;
                return Ok(Next {
                    tx: Some(tx),
                    ..To::Done.into()
                });
            }
            InstanceState::Stopped => {}
            state => {
                if state == InstanceState::Pending {
                    note(job, PENDING, &true);
                }
                return self.0.again();
            }
        }
        if noted(job, ASKED) == Some(true) {
            let has_run = noted(job, PENDING) == Some(true);
            if !has_run && waited(job, CHANGE) < self.state().machine_timing.settles {
                // AWS shows it as it was before.
                return self.0.again();
            }
            let reason = "the machine was started, but turned off again";
            return Err(failed(job, reason.into()).await);
        }
        let was_called = noted(job, START_CALLED) == Some(true);
        // Saved right before the call.
        note(job, START_CALLED, &true);
        match self.act(job, place.ec2.start(&owned)).await? {
            Ok(_) => {
                note(job, ASKED, &true);
                Ok(To::Again(Duration::ZERO).into())
            }
            Err(error) => {
                if error.is_answer() && !was_called {
                    // It is certainly off still, so going back can give its room to others.
                    forget(job, START_CALLED);
                    job.save().await?;
                }
                Err(not_started(job, error).await)
            }
        }
    }

    async fn turn_off(&self, job: &mut Running) -> Tried {
        let machine = self.0.machine(job.system).await?;
        if machine.instance.is_none() {
            return Ok(To::Done.into());
        }
        let (place, owned) = self.find(job, &machine).await?;
        match owned.instance().state {
            InstanceState::Stopped => {
                let tx = self.0.saved(job.system, Power::Stopped).await?;
                let (hub, system) = (self.state().hub.clone(), job.system);
                return Ok(Next {
                    to: To::Done,
                    tx: Some(tx),
                    after: Some(Box::new(move || hub.disconnect_system(system))),
                });
            }
            InstanceState::Running => {}
            // One that is only starting cannot be stopped yet.
            InstanceState::Pending | InstanceState::Stopping | InstanceState::Unknown => {
                return self.0.again()
            }
            InstanceState::ShuttingDown | InstanceState::Terminated => {
                is_there(&owned)?;
            }
        }
        if noted(job, ASKED) == Some(true)
            && waited(job, CHANGE) < self.state().machine_timing.settles
        {
            return self.0.again();
        }
        match self.act(job, place.ec2.stop(&owned)).await? {
            Ok(_) => {
                note(job, ASKED, &true);
                Ok(To::Again(Duration::ZERO).into())
            }
            Err(error) if error.is_transient() => Err(StepError::Retry(error.to_string())),
            Err(error) => {
                let reason = format!("AWS did not stop the machine: {error}. It costs money still");
                Err(failed(job, reason).await)
            }
        }
    }
}

/// Fails if it has been ended: the next look at the platform saves that.
fn is_there(owned: &OwnedInstance) -> Result<(), StepError> {
    match owned.instance().state.is_ended() {
        true => Err(StepError::Fail(
            "the machine was ended at AWS, with all that was on it".into(),
        )),
        false => Ok(()),
    }
}

/// What of these passes by itself takes longer than anybody waits for it here.
async fn not_started(job: &mut Running, error: Ec2Error) -> StepError {
    match error {
        Ec2Error::NoCapacity => StepError::Fail(
            "AWS has no machine of this size left at the moment, so the system stays off with all \
             its files: try again later"
                .into(),
        ),
        Ec2Error::Quota | Ec2Error::NotOnThisPlan => StepError::Fail(format!(
            "{error}, so the system stays off with all its files: ask an administrator"
        )),
        error if error.is_transient() => StepError::Retry(error.to_string()),
        error => failed(job, format!("AWS did not start the machine: {error}")).await,
    }
}
