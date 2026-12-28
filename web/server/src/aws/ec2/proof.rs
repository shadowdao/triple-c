//! Whether an instance is this service's. An [`OwnedInstance`] is made here and nowhere else,
//! and without one nothing starts, stops or ends an instance.

use std::fmt;
use std::time::Duration;

use tokio::time::Instant;
use uuid::Uuid;

use super::types::{AccountId, Instance, InstanceId, InstanceState};
use super::{Ec2, Ec2Error, Place};
use crate::systems::SystemId;

/// How long after it was begun a proof is good for.
pub const PROOF_VALID: Duration = Duration::from_secs(10);

/// What is made by this service or for it: [`OF_SYSTEM`] at whatever belongs to a system.
pub const SERVICE_TAG: &str = "triple-c";
pub const OF_SYSTEM: &str = "system";
/// Also what the policy of the key asks for.
pub const INSTALLATION_TAG: &str = "triple-c-installation";
pub const SYSTEM_TAG: &str = "triple-c-system";

/// The tags of the instance that is `system`, and of its disks and network card.
pub fn marks(installation: Uuid, system: SystemId) -> [(&'static str, String); 3] {
    [
        (SERVICE_TAG, OF_SYSTEM.into()),
        (INSTALLATION_TAG, installation.to_string()),
        (SYSTEM_TAG, system.0.to_string()),
    ]
}

/// The instance that the database says is `system`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedInstance {
    pub account: AccountId,
    pub instance: InstanceId,
    pub installation: Uuid,
    pub system: SystemId,
}

/// Why an instance was left alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotOurs {
    /// AWS does not list it. **That alone does not say that it is gone**: a new one is not
    /// listed at first, and the key may be one of another account.
    Unseen,
    /// There is one, but it is somebody else's. The text completes "the machine was left
    /// alone: ".
    Foreign(&'static str),
    /// Our tags are not there, or not all, and nothing else speaks against it. **That says
    /// neither that it is ours nor that it is not**: AWS promises nothing on when it shows the
    /// tags of a new one, and takes them away from one that has ended. In any other state it is
    /// to be looked at again.
    Untagged(InstanceState),
    /// The look at it was too long ago, or took too long. It is to be looked at again.
    TooOld,
    Ec2(Ec2Error),
}

impl From<Ec2Error> for NotOurs {
    fn from(error: Ec2Error) -> NotOurs {
        NotOurs::Ec2(error)
    }
}

impl fmt::Display for NotOurs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotOurs::Unseen => f.write_str("AWS does not show the machine, or not yet"),
            NotOurs::Foreign(reason) => write!(f, "the machine was left alone: {reason}"),
            NotOurs::Untagged(_) => f.write_str("AWS does not show the machine's tags, or not yet"),
            NotOurs::TooOld => f.write_str("what AWS showed of the machine is too old by now"),
            NotOurs::Ec2(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for NotOurs {}

/// An instance that was ours a moment ago, and what it was like then. It may have ended
/// already: see [`Instance::state`].
#[derive(Debug)]
pub struct OwnedInstance {
    /// Where, and as whom, it was looked at.
    at: Place,
    expected: ExpectedInstance,
    instance: Instance,
    /// Before the question was asked.
    since: Instant,
}

impl OwnedInstance {
    pub fn expected(&self) -> &ExpectedInstance {
        &self.expected
    }

    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    /// Its ID, if `ec2` may still act on it.
    pub(super) fn check(&self, ec2: &Ec2) -> Result<&InstanceId, NotOurs> {
        if self.at != ec2.place() {
            return Err(NotOurs::Foreign("it was looked at on another platform"));
        }
        if self.since.elapsed() > PROOF_VALID {
            return Err(NotOurs::TooOld);
        }
        Ok(&self.expected.instance)
    }
}

impl Ec2 {
    /// Looks at the instance once, and says whether it is ours: whether it has the ID, is in
    /// the account, and carries the three tags. The account is that which AWS names with the
    /// instance, so it is the same proof for a key and for the service's own role.
    pub async fn prove(&self, expected: &ExpectedInstance) -> Result<OwnedInstance, NotOurs> {
        let since = Instant::now();
        let instance = self.instance(&expected.instance).await?;
        let instance = instance.ok_or(NotOurs::Unseen)?;
        if let Some(refusal) = refusal(&instance, expected) {
            return Err(refusal);
        }
        if since.elapsed() > PROOF_VALID {
            return Err(NotOurs::TooOld);
        }
        Ok(OwnedInstance {
            at: self.place(),
            expected: expected.clone(),
            instance,
            since,
        })
    }
}

impl ExpectedInstance {
    /// What a list says of the instance: [`Ec2::prove`] without the question. It proves nothing
    /// that could be acted on.
    pub fn is(&self, instance: &Instance) -> Result<(), NotOurs> {
        refusal(instance, self).map_or(Ok(()), Err)
    }
}

/// Why it is not `expected`, if it is not.
fn refusal(instance: &Instance, expected: &ExpectedInstance) -> Option<NotOurs> {
    let foreign = |reason| Some(NotOurs::Foreign(reason));
    // AWS was asked for this one, but whoever ends a machine does not rely on that.
    if instance.id != expected.instance {
        return foreign("it is another one than was asked for");
    }
    if instance.account != expected.account {
        return foreign("it is in another account");
    }
    let marks = marks(expected.installation, expected.system);
    let found = marks
        .each_ref()
        .map(|(key, ours)| instance.tags.get(*key).map(|value| value == ours));
    match found {
        [Some(true), Some(true), Some(true)] => None,
        [_, Some(false), _] => foreign("its tags name another installation"),
        [_, _, Some(false)] => foreign("its tags name another system"),
        [Some(false), _, _] => foreign("it does not carry this service's tags"),
        // Also if it has others: `Name` is ours too, and AWS does not say in which order they
        // come and go.
        _ => Some(NotOurs::Untagged(instance.state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_of_the_five_is_needed() {
        let (installation, system) = (Uuid::from_u128(1), SystemId(Uuid::from_u128(2)));
        let expected = ExpectedInstance {
            account: AccountId::parse("123456789012").unwrap(),
            instance: InstanceId::parse("i-1234567890abcdef0").unwrap(),
            installation,
            system,
        };
        let tags = marks(installation, system).map(|(key, value)| (key.to_owned(), value));
        let ours = Instance {
            id: expected.instance.clone(),
            account: expected.account.clone(),
            state: InstanceState::Running,
            reason: None,
            instance_type: "t3.large".into(),
            client_token: None,
            launched: None,
            disks: Vec::new(),
            tags: tags.into(),
        };
        assert_eq!(refusal(&ours, &expected), None);

        let mut other = ours.clone();
        other.id = InstanceId::parse("i-1234567890abcdef1").unwrap();
        let another = NotOurs::Foreign("it is another one than was asked for");
        assert_eq!(refusal(&other, &expected), Some(another));
        let mut other = ours.clone();
        other.account = AccountId::parse("210987654321").unwrap();
        let elsewhere = NotOurs::Foreign("it is in another account");
        assert_eq!(refusal(&other, &expected), Some(elsewhere));
        for (key, says) in [
            (SERVICE_TAG, "it does not carry this service's tags"),
            (INSTALLATION_TAG, "its tags name another installation"),
            (SYSTEM_TAG, "its tags name another system"),
        ] {
            let mut other = ours.clone();
            other.tags.remove(key).unwrap();
            let untagged = NotOurs::Untagged(InstanceState::Running);
            assert_eq!(refusal(&other, &expected), Some(untagged), "{key}");
            other.tags.insert(key.into(), Uuid::nil().to_string());
            let foreign = NotOurs::Foreign(says);
            assert_eq!(refusal(&other, &expected), Some(foreign), "{key}");
        }
        // None of the three is not the same as those of somebody else.
        let mut other = ours.clone();
        other.tags.clear();
        other.state = InstanceState::Terminated;
        let untagged = NotOurs::Untagged(InstanceState::Terminated);
        assert_eq!(refusal(&other, &expected), Some(untagged.clone()));
        other.tags.insert("Name".into(), "tc-00000000".into());
        assert_eq!(refusal(&other, &expected), Some(untagged));
    }
}
