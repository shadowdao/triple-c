//! Finds the instances of a system at AWS and ends them, with their disks and all that is on
//! them.
//!
//! **What may be ended.** An instance that is proven to be the system's right before. Which ones
//! are looked at: the one in the machine's row, and whatever its launch has made, by the job
//! that AWS knows it by. An instance that somebody else has given our tags is neither.
//!
//! **When one is over.** When AWS says that it is `terminated`, with our tags or after it has
//! agreed to end it. One that is only not listed any more was not seen to end: see
//! [`OnEc2::is_gone`]. When a creation goes back it stays known, with its ID.

use anyhow::Context;

use super::work::{
    looks_anew, not_shown, refused, was_ended, was_shown, Gone, Place, Seen, ANOTHER_ACCOUNT,
    ENDED, STUCK,
};
use super::OnEc2;
use crate::aws::ec2::{Ec2Error, InstanceId, InstanceState};
use crate::jobs::{Running, StepError, To};
use crate::machines::delete::{CHECK, KEEP};
use crate::machines::work::{
    failed, forget, internal, is_enough, note, noted, waited, Tried, IN_THE_WAY,
};
use crate::machines::{self, Machine, Power};

const FORGET: &str = "forget";

/// All instances that this job has seen of the system.
const FOUND: &str = "instances";
/// Under what an instance that is not the system's is counted.
const UNPROVEN: &str = "unproven";
/// What [`waited`] is told of a launch that AWS shows nothing of.
const ANY: &str = "any machine";

/// What came of ending the instances of a system.
pub(super) enum End {
    /// None is left.
    Over,
    /// Ask again a little later.
    NotYet,
    /// AWS has made one, or may have, and has shown none for long. It was not seen to end.
    NeverSeen,
    /// The same, but AWS shows nothing else of ours either, so that this proves nothing.
    NotProven,
    /// At least one is not proven to be the system's, for long, and was not touched.
    LeftAlone(String),
}

impl OnEc2<'_> {
    pub(super) async fn delete_system(&self, job: &mut Running) -> Tried {
        match job.step.as_str() {
            CHECK => {
                let tried = self.end_system(job).await;
                tried.map_err(|error| told(job, error))
            }
            FORGET => self.0.forget_system(job).await,
            KEEP => self.0.keep(job).await,
            step => Err(StepError::Fail(format!("there is no step \"{step}\""))),
        }
    }

    async fn end_system(&self, job: &mut Running) -> Tried {
        let machine = machines::find(&self.state().pool, job.system).await;
        let Some(machine) = machine.map_err(internal)?.filter(Machine::is_made) else {
            return Ok(To::Step(FORGET).into());
        };
        match self.end(job, &machine).await? {
            End::Over => Ok(To::Step(FORGET).into()),
            End::NotYet => self.0.again(),
            End::NeverSeen => {
                tracing::warn!(
                    "system {} is forgotten: AWS does not show its machine {}, and its deletion \
                     has not seen it end. One that appears later is shown on the page for \
                     administrators",
                    job.system.0,
                    machine
                        .instance
                        .as_ref()
                        .map_or("(ID not known)", |id| id.as_str())
                );
                Ok(To::Step(FORGET).into())
            }
            // It stays, and can be forgotten.
            End::NotProven => Err(StepError::Fail(format!(
                "{ANOTHER_ACCOUNT}. So nobody can say whether the system's machine is gone. Enter \
                 a subnet that is there in the platform's settings, or the right key, and delete \
                 the system again; or look at AWS that it has no machine there any more, and have \
                 the system forgotten"
            ))),
            End::LeftAlone(what) => {
                tracing::error!(
                    "platform {:?}: the machine of system {} was not ended: {what}",
                    machine.platform_name,
                    job.system.0
                );
                Err(StepError::Fail(format!(
                    "the machine was left alone: {what}"
                )))
            }
        }
    }

    /// One look at each instance of the system, and at most one change to each.
    pub(super) async fn end(&self, job: &mut Running, machine: &Machine) -> Result<End, StepError> {
        let place = self.place(machine).await?;
        let instances = self.all_of(job, machine, &place).await?;
        if instances.is_empty() {
            return unseen_for_long(self.is_gone(job, &place, ANY).await?);
        }
        let (mut is_over, mut left_alone, mut unseen) = (true, None, None);
        for instance in &instances {
            match self.end_one(job, machine, &place, instance).await? {
                End::Over => {}
                End::LeftAlone(what) => left_alone = Some(what),
                End::NotYet => is_over = false,
                End::NotProven => unseen = Some(End::NotProven),
                End::NeverSeen => unseen = unseen.or(Some(End::NeverSeen)),
            }
        }
        Ok(match left_alone {
            _ if !is_over => End::NotYet,
            Some(what) => End::LeftAlone(what),
            None => unseen.unwrap_or(End::Over),
        })
    }

    /// The one in the row, and what the launch has made, also if that is only seen now.
    async fn all_of(
        &self,
        job: &mut Running,
        machine: &Machine,
        place: &Place,
    ) -> Result<Vec<InstanceId>, StepError> {
        let mut all: Vec<InstanceId> = noted(job, FOUND).unwrap_or_default();
        let before = all.len();
        let mut found: Vec<InstanceId> = machine.instance.iter().cloned().collect();
        if let Some(launch) = machine.launch_job {
            match place.ec2.instances_of_job(launch).await {
                Ok(made) => found.extend(made.into_iter().map(|one| one.id)),
                Err(error) => {
                    looks_anew(job).await?;
                    return Err(refused(job, error).await);
                }
            }
        }
        for one in found {
            if !all.contains(&one) {
                all.push(one);
            }
        }
        if all.len() > before {
            note(job, FOUND, &all);
            job.save().await?;
        }
        if let (None, Some(first)) = (&machine.instance, all.first()) {
            // The next job knows it too, if this one ends without having ended it.
            sqlx::query(
                "UPDATE machines SET instance_id = $2
                 WHERE system_id = $1 AND instance_id IS NULL AND launch_job = $3",
            )
            .bind(machine.system)
            .bind(first.as_str())
            .bind(machine.launch_job)
            .execute(&self.state().pool)
            .await
            .context("cannot save an instance")
            .map_err(internal)?;
        }
        Ok(all)
    }

    async fn end_one(
        &self,
        job: &mut Running,
        machine: &Machine,
        place: &Place,
        instance: &InstanceId,
    ) -> Result<End, StepError> {
        let (unseen, untagged) = (instance.to_string(), format!("tags of {instance}"));
        let timing = self.state().machine_timing;
        let owned = match self.look(job, machine, place, instance).await? {
            Seen::Ours(owned) => owned,
            // The looks at the platform have waited already. They may have seen it end, or only
            // not seen it.
            Seen::Unsure(None) if machine.power == Some(Power::Missing) => {
                return unseen_for_long(self.is_proven_gone(job, place).await?)
            }
            Seen::Unsure(None) => {
                return match self.is_gone(job, place, &unseen).await? {
                    // AWS has agreed to end it.
                    Gone::Yes if was_ended(job, instance) => Ok(End::Over),
                    gone => unseen_for_long(gone),
                };
            }
            Seen::Unsure(Some(InstanceState::Terminated)) if was_ended(job, instance) => {
                return Ok(End::Over)
            }
            Seen::Unsure(Some(state)) => {
                let has_waited = waited(job, &untagged) >= timing.unproven;
                job.save().await?;
                return match has_waited {
                    // Whoever has ended it, it does not come back.
                    true if state == InstanceState::Terminated => Ok(End::Over),
                    true => Ok(End::LeftAlone(
                        "AWS shows it without the tags of this service, so nobody can say that it \
                         is this system's"
                            .into(),
                    )),
                    false => Err(StepError::Retry(
                        "AWS does not show the machine's tags, or not yet".into(),
                    )),
                };
            }
            // A listing can be wrong for a moment.
            Seen::Foreign(what) => {
                return match is_enough(job, UNPROVEN).await? {
                    true => Ok(End::LeftAlone(what.into())),
                    false => Err(StepError::Retry(format!(
                        "the machine was left alone: {what}"
                    ))),
                }
            }
        };
        // Whatever was missing is counted anew.
        for what in [&unseen, &untagged] {
            was_shown(job, what);
        }
        forget(job, UNPROVEN);
        match owned.instance().state {
            InstanceState::Terminated => return Ok(End::Over),
            InstanceState::ShuttingDown if job.step_age() >= STUCK => {
                return Err(StepError::Retry("AWS is still ending the machine".into()))
            }
            InstanceState::ShuttingDown => return Ok(End::NotYet),
            _ => {}
        }
        if was_ended(job, instance) && waited(job, &format!("end of {instance}")) < timing.settles {
            // AWS shows it as it was before.
            return Ok(End::NotYet);
        }
        match self.act(job, place.ec2.terminate(&owned)).await? {
            Ok(_) => {
                let mut ended: Vec<InstanceId> = noted(job, ENDED).unwrap_or_default();
                if !ended.contains(instance) {
                    ended.push(instance.clone());
                }
                note(job, ENDED, &ended);
                // What was agreed to is not forgotten with an error about another one.
                job.save().await?;
                Ok(End::NotYet)
            }
            Err(error) if error.is_transient() => Err(StepError::Retry(error.to_string())),
            Err(error) => {
                let why = no_end(&error);
                note(job, IN_THE_WAY, &why);
                Err(failed(job, why).await)
            }
        }
    }
}

fn unseen_for_long(gone: Gone) -> Result<End, StepError> {
    match gone {
        Gone::Yes => Ok(End::NeverSeen),
        Gone::Nobody => Ok(End::NotProven),
        Gone::NotYet => Err(not_shown()),
    }
}

/// Why AWS does not end it, and what helps.
fn no_end(error: &Ec2Error) -> String {
    let what_helps = match error {
        Ec2Error::Refused(code) if code == "OperationNotPermitted" => {
            "somebody has switched on its termination protection, which has to be switched off in \
             the AWS console"
        }
        Ec2Error::Denied => "the policy that setup.sh access makes has to be there again",
        _ => "the platform's check says more",
    };
    format!("AWS did not end the machine: {error}; {what_helps}. It runs on and costs money")
}

/// What the owner is told of an error of a deletion.
fn told(job: &Running, error: StepError) -> StepError {
    match error {
        StepError::Retry(reason) if job.step_age() >= STUCK => {
            tracing::error!("job {}: still trying to end a machine: {reason}", job.id.0);
            StepError::Retry(format!(
                "{reason}; the machine is not ended so far, and may cost money: an administrator \
                 has to look at AWS"
            ))
        }
        StepError::Retry(reason) => StepError::Retry(format!(
            "the deletion waits and goes on by itself: {reason}"
        )),
        StepError::Fail(reason) => StepError::Fail(format!(
            "{reason}; an administrator has to look at AWS, and then the system can be deleted \
             again"
        )),
    }
}
