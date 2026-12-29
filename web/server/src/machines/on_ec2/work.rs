//! What the steps have in common at AWS: where a machine is, the proof that it is ours, one
//! change at a time, and when an instance counts as gone.
//!
//! **AWS shows a change late.** A new instance is not listed at first, or without its tags, and
//! one that was changed may be shown as it was. So whatever is not there is looked at again,
//! and nothing follows from one look.

use std::future::Future;
use std::time::Duration;

use super::OnEc2;
use crate::aws::ec2::{
    AccountId, Ec2, Ec2Error, ExpectedInstance, InstanceId, InstanceState, NotOurs, OwnedInstance,
};
use crate::jobs::{Running, StepError};
use crate::machines::work::{failed, forget, internal, note, noted, waited};
use crate::machines::Machine;
use crate::platforms::{self, AwsPlatform};
use crate::reconcile::LOOKS;
use crate::AppState;

/// The instances that AWS has agreed to end for this job. Each was proven right before.
pub(super) const ENDED: &str = "ended";

/// Where a machine is, and whose the account is.
pub(super) struct Place {
    pub(super) ec2: Ec2,
    pub(super) platform: AwsPlatform,
    pub(super) account: AccountId,
}

/// From when on somebody has to see to a machine that does not end.
pub(super) const STUCK: Duration = Duration::from_secs(10 * 60);
/// What [`waited`] is told of the platform's own network.
const NETWORK: &str = "the platform's network";

/// Whether something that AWS does not show is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Gone {
    NotYet,
    /// It was not shown for long, though AWS shows what else is ours.
    Yes,
    /// AWS shows nothing at all of ours, for long. No look can prove anything.
    Nobody,
}

/// What a look at one instance came to.
pub(super) enum Seen {
    Ours(Box<OwnedInstance>),
    /// It may be ours: AWS does not show it, or not its tags. In what state it is, if it is
    /// there.
    Unsure(Option<InstanceState>),
    /// The text completes "the machine was left alone: ".
    Foreign(&'static str),
}

impl OnEc2<'_> {
    pub(super) fn state(&self) -> &AppState {
        self.0.state()
    }

    pub(super) async fn place(&self, machine: &Machine) -> Result<Place, StepError> {
        let platform = platforms::find(&self.state().pool, machine.platform).await;
        let platform = platform.and_then(|platform| platform.on_aws());
        let platform = platform.map_err(internal)?;
        let account = platform.place.account.clone().ok_or_else(|| {
            StepError::Fail(
                "nobody knows yet which AWS account the platform is in: an administrator has to \
                 check it first"
                    .into(),
            )
        })?;
        let who = platforms::aws::who(self.state(), &platform).map_err(internal)?;
        let ec2 = platforms::aws::ec2(self.state(), &platform.place.region, who);
        Ok(Place {
            ec2: ec2.map_err(internal)?,
            platform,
            account,
        })
    }

    pub(super) fn expected(
        &self,
        machine: &Machine,
        place: &Place,
        instance: &InstanceId,
    ) -> ExpectedInstance {
        ExpectedInstance {
            account: place.account.clone(),
            instance: instance.clone(),
            installation: self.state().installation,
            system: machine.system,
        }
    }

    /// Looks at the instance. **Every change begins with this**, and uses the proof up.
    pub(super) async fn look(
        &self,
        job: &mut Running,
        machine: &Machine,
        place: &Place,
        instance: &InstanceId,
    ) -> Result<Seen, StepError> {
        let expected = self.expected(machine, place, instance);
        match place.ec2.prove(&expected).await {
            Ok(owned) => Ok(Seen::Ours(Box::new(owned))),
            Err(NotOurs::Unseen) => Ok(Seen::Unsure(None)),
            Err(NotOurs::Untagged(state)) => Ok(Seen::Unsure(Some(state))),
            Err(NotOurs::Foreign(what)) => Ok(Seen::Foreign(what)),
            Err(error @ NotOurs::TooOld) => Err(StepError::Retry(error.to_string())),
            Err(NotOurs::Ec2(error)) => {
                looks_anew(job).await?;
                Err(refused(job, error).await)
            }
        }
    }

    /// Makes one change, if the job is still ours. `call` is a method of the place's `ec2`, not
    /// awaited, with a proof from right before.
    ///
    /// The error is AWS's own, so that a step can tell what it means there.
    pub(super) async fn act(
        &self,
        job: &mut Running,
        call: impl Future<Output = Result<InstanceState, NotOurs>>,
    ) -> Result<Result<InstanceState, Ec2Error>, StepError> {
        job.act_now().await?;
        match call.await {
            Ok(state) => {
                job.answered();
                Ok(Ok(state))
            }
            Err(NotOurs::Ec2(error)) => {
                if error.is_answer() {
                    job.answered();
                }
                Ok(Err(error))
            }
            // It was not made.
            Err(error) => {
                job.answered();
                Err(StepError::Retry(error.to_string()))
            }
        }
    }

    /// Whether an instance that AWS does not list is gone: only if that is so for a long time
    /// and in several answers in a row, and the platform's own subnet is still there **in the
    /// same account**. A key of another account does not see any of our machines, and they would
    /// all run on unnoticed. An answer that fails in between begins it anew ([`looks_anew`]):
    /// after a disturbance AWS may show what is old.
    ///
    /// Until then it is to be asked again: [`not_shown`] makes the pauses grow.
    pub(super) async fn is_gone(
        &self,
        job: &mut Running,
        place: &Place,
        what: &str,
    ) -> Result<Gone, StepError> {
        let has_waited = waited(job, what) >= self.state().machine_timing.unproven;
        let looks = 1 + noted::<u32>(job, &looks_for(what)).unwrap_or(0);
        note(job, &looks_for(what), &looks);
        // An error would forget since when.
        job.save().await?;
        if !has_waited || looks < LOOKS {
            return Ok(Gone::NotYet);
        }
        self.is_proven_gone(job, place).await
    }

    /// The last question for something that was not shown for long. If the answer stays that this
    /// is not our account, waiting does not help: somebody has to change something first.
    pub(super) async fn is_proven_gone(
        &self,
        job: &mut Running,
        place: &Place,
    ) -> Result<Gone, StepError> {
        if self.sees_its_own(job, place).await? {
            return Ok(Gone::Yes);
        }
        let is_stuck = waited(job, NETWORK) >= STUCK;
        job.save().await?;
        match is_stuck {
            true => Ok(Gone::Nobody),
            false => Err(StepError::Retry(ANOTHER_ACCOUNT.into())),
        }
    }

    /// Whether what AWS shows is that of the platform's account.
    pub(super) async fn sees_its_own(
        &self,
        job: &mut Running,
        place: &Place,
    ) -> Result<bool, StepError> {
        for subnet in &place.platform.place.subnets {
            match place.ec2.subnet(subnet).await {
                Ok(Some(found)) if found.account == place.account => return Ok(true),
                Ok(_) => {}
                Err(error) => return Err(refused(job, error).await),
            }
        }
        Ok(false)
    }
}

const LOOKS_FOR: &str = "looks for ";

fn looks_for(what: &str) -> String {
    format!("{LOOKS_FOR}{what}")
}

/// AWS gave no answer about instances, so whatever it did not show before counts no more.
pub(super) async fn looks_anew(job: &mut Running) -> Result<(), StepError> {
    let noted = job.data.as_object().into_iter().flatten();
    let noted = noted.filter(|(_, value)| !value.is_null());
    let unseen = noted.filter_map(|(key, _)| key.strip_prefix(LOOKS_FOR));
    let unseen: Vec<String> = unseen.map(str::to_owned).collect();
    if unseen.is_empty() {
        return Ok(());
    }
    for what in &unseen {
        was_shown(job, what);
    }
    // The error would forget it.
    job.save().await
}

pub(super) fn was_shown(job: &mut Running, what: &str) {
    forget(job, &looks_for(what));
    forget(job, &format!("waits for {what}"));
}

pub(super) const ANOTHER_ACCOUNT: &str =
    "AWS does not show the platform's own network: its key may be of another account, or the \
     network was removed";

pub(super) fn not_shown() -> StepError {
    StepError::Retry("AWS does not show the machine, or not yet".into())
}

/// What a step makes of an error from AWS: another try if it may pass by itself, and otherwise
/// a few and then the end.
pub(super) async fn refused(job: &mut Running, error: Ec2Error) -> StepError {
    match error.is_transient() {
        true => StepError::Retry(error.to_string()),
        false => failed(job, error.to_string()).await,
    }
}

/// Whether AWS has agreed to end it, for this job.
pub(super) fn was_ended(job: &Running, instance: &InstanceId) -> bool {
    let ended: Vec<InstanceId> = noted(job, ENDED).unwrap_or_default();
    ended.contains(instance)
}
