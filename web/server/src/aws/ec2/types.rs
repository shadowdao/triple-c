//! What EC2 has, as far as this service looks at it. Whatever has an ID that is not one makes
//! the whole answer odd: left out, it would count as gone.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::super::{is_account, is_made_of};
use super::xml::{Answer, Odd, Part};

/// A text that is checked wherever it comes from, also from the database.
macro_rules! checked {
    ($(#[$doc:meta])* $name:ident, $is_good:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn parse(given: &str) -> Option<$name> {
                let is_good: fn(&str) -> bool = $is_good;
                is_good(given).then(|| $name(given.into()))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(given: String) -> Result<$name, &'static str> {
                $name::parse(&given).ok_or(concat!("no ", stringify!($name)))
            }
        }

        impl From<$name> for String {
            fn from(of: $name) -> String {
                of.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

/// `prefix` and what AWS makes up: 17 digits today, 8 in old ones.
fn is_id(text: &str, prefix: &str) -> bool {
    text.strip_prefix(prefix).is_some_and(|rest| {
        let is_digit = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
        (8..=40).contains(&rest.len()) && rest.bytes().all(is_digit)
    })
}

checked!(
    /// The 12 digits of an account.
    AccountId,
    is_account
);
checked!(InstanceId, |text| is_id(text, "i-"));
checked!(ImageId, |text| is_id(text, "ami-"));
checked!(SubnetId, |text| is_id(text, "subnet-"));
checked!(
    /// Of a security group.
    GroupId,
    |text| is_id(text, "sg-")
);
checked!(
    /// Such as `m7i-flex.large`.
    InstanceType,
    |text| {
        let is_part = |part: &str| {
            let is_good = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
            is_made_of(part, "-") && part.bytes().all(|byte| byte == b'-' || is_good(byte))
        };
        text.len() <= 40
            && text
                .split_once('.')
                .is_some_and(|(family, size)| is_part(family) && is_part(size))
    }
);
checked!(
    /// What an image calls its first disk, such as `/dev/sda1`. Never the name under which the
    /// data disk is attached: there would be only one disk.
    RootDevice,
    |text| {
        text.len() <= 40
            && !["/dev/sdf", "/dev/xvdf"].contains(&text)
            && text
                .strip_prefix("/dev/")
                .is_some_and(|name| is_made_of(name, ""))
    }
);

impl InstanceType {
    /// Whether it has credits for its speed, which cost extra unless that is turned off.
    pub(super) fn has_credits(&self) -> bool {
        let mut signs = self.0.bytes();
        signs.next() == Some(b't') && signs.next().is_some_and(|sign| sign.is_ascii_digit())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceState {
    Pending,
    Running,
    Stopping,
    Stopped,
    ShuttingDown,
    Terminated,
    /// One that did not exist when this was written. Nothing follows from it.
    Unknown,
}

impl InstanceState {
    /// In the words of AWS.
    fn of(name: &str) -> InstanceState {
        match name {
            "pending" => InstanceState::Pending,
            "running" => InstanceState::Running,
            "stopping" => InstanceState::Stopping,
            "stopped" => InstanceState::Stopped,
            "shutting-down" => InstanceState::ShuttingDown,
            "terminated" => InstanceState::Terminated,
            _ => InstanceState::Unknown,
        }
    }

    pub(super) fn read(of: Part<'_>, name: &str) -> Result<InstanceState, Odd> {
        let name = of.must(name)?.text("name")?.ok_or(Odd)?;
        Ok(InstanceState::of(&name))
    }

    /// Whether it does not run, or not for long any more.
    pub fn is_off(self) -> bool {
        matches!(self, InstanceState::Stopping | InstanceState::Stopped) || self.is_ended()
    }

    /// Whether it is terminated or will be. There is no way back.
    pub fn is_ended(self) -> bool {
        matches!(
            self,
            InstanceState::ShuttingDown | InstanceState::Terminated
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attached {
    pub device: String,
    /// Whether it goes when the instance does. If not, it costs money afterwards.
    pub goes_with_it: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub id: InstanceId,
    /// Whose it is.
    pub account: AccountId,
    pub state: InstanceState,
    /// Why it is in that state, such as `Client.VolumeLimitExceeded`.
    pub reason: Option<String>,
    pub instance_type: String,
    pub client_token: Option<String>,
    pub launched: Option<DateTime<Utc>>,
    /// None yet in the answer that made it.
    pub disks: Vec<Attached>,
    pub tags: BTreeMap<String, String>,
}

fn number(text: &str) -> Option<u32> {
    text.parse().ok()
}

fn tags(of: Part<'_>) -> Result<BTreeMap<String, String>, Odd> {
    let mut tags = BTreeMap::new();
    for tag in of.items_of("tagSet")? {
        let key = tag.text("key")?.ok_or(Odd)?;
        let value = tag.text("value")?.unwrap_or_default();
        if tags.insert(key, value).is_some() {
            return Err(Odd);
        }
    }
    Ok(tags)
}

/// Of a list of disks those that are kept somewhere, with their names.
fn disks(of: Part<'_>) -> Result<Vec<(String, Part<'_>)>, Odd> {
    let mut disks = Vec::new();
    for disk in of.items_of("blockDeviceMapping")? {
        if let Some(ebs) = disk.may("ebs")? {
            disks.push((disk.text("deviceName")?.ok_or(Odd)?, ebs));
        }
    }
    Ok(disks)
}

fn not_empty(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

impl Instance {
    /// All instances of a reservation.
    pub(super) fn read_all(reservation: Part<'_>) -> Result<Vec<Instance>, Odd> {
        let account = reservation.read("ownerId", AccountId::parse)?;
        let instances = reservation.must("instancesSet")?.items()?.into_iter();
        instances.map(|one| Instance::read(one, &account)).collect()
    }

    fn read(of: Part<'_>, account: &AccountId) -> Result<Instance, Odd> {
        let reason = match of.may("stateReason")? {
            Some(reason) => reason.text("code")?,
            None => None,
        };
        let disks = disks(of)?.into_iter().map(|(device, ebs)| {
            // Not said is not promised. It must not keep anybody from ending the instance.
            let goes = ebs.text("deleteOnTermination")?;
            Ok(Attached {
                device,
                goes_with_it: goes.as_deref() == Some("true"),
            })
        });
        Ok(Instance {
            id: of.read("instanceId", InstanceId::parse)?,
            account: account.clone(),
            state: InstanceState::read(of, "instanceState")?,
            reason: not_empty(reason),
            instance_type: of.text("instanceType")?.ok_or(Odd)?,
            client_token: not_empty(of.text("clientToken")?),
            launched: of.text("launchTime")?.and_then(|time| time.parse().ok()),
            disks: disks.collect::<Result<_, Odd>>()?,
            tags: tags(of)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subnet {
    pub account: AccountId,
    pub vpc: String,
    pub zone: String,
    pub is_available: bool,
    pub free_addresses: u32,
    pub tags: BTreeMap<String, String>,
}

impl Subnet {
    pub(super) fn read(of: Part<'_>) -> Result<(String, Subnet), Odd> {
        let text = |name| of.text(name)?.ok_or(Odd);
        let subnet = Subnet {
            account: of.read("ownerId", AccountId::parse)?,
            vpc: text("vpcId")?,
            zone: text("availabilityZone")?,
            is_available: text("state")? == "available",
            free_addresses: of.read("availableIpAddressCount", number)?,
            tags: tags(of)?,
        };
        Ok((text("subnetId")?, subnet))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityGroup {
    pub account: AccountId,
    pub vpc: String,
    /// Whether any rule lets somebody in.
    pub lets_in: bool,
    pub tags: BTreeMap<String, String>,
}

impl SecurityGroup {
    pub(super) fn read(of: Part<'_>) -> Result<(String, SecurityGroup), Odd> {
        let group = SecurityGroup {
            account: of.read("ownerId", AccountId::parse)?,
            vpc: of.text("vpcId")?.ok_or(Odd)?,
            // It has to be said that there is none.
            lets_in: !of.must("ipPermissions")?.items()?.is_empty(),
            tags: tags(of)?,
        };
        Ok((of.text("groupId")?.ok_or(Odd)?, group))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageDisk {
    pub device: String,
    pub gib: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub account: AccountId,
    pub is_available: bool,
    /// Such as `x86_64`.
    pub architecture: String,
    pub root_device: String,
    /// **An instance gets each of them**, also those that a launch does not name, and as the
    /// image says: one beside the first could stay when the instance goes.
    pub disks: Vec<ImageDisk>,
    pub tags: BTreeMap<String, String>,
}

impl Image {
    pub(super) fn read(of: Part<'_>) -> Result<(String, Image), Odd> {
        let text = |name| of.text(name)?.ok_or(Odd);
        // AWS's documentation shows both names.
        let account = match of.text("imageOwnerId")? {
            Some(account) => account,
            None => text("ownerId")?,
        };
        let disks = disks(of)?.into_iter().map(|(device, ebs)| {
            let gib = ebs.text("volumeSize")?;
            Ok(ImageDisk {
                device,
                gib: gib.map(|gib| number(&gib).ok_or(Odd)).transpose()?,
            })
        });
        let image = Image {
            account: AccountId::parse(&account).ok_or(Odd)?,
            is_available: text("imageState")? == "available",
            architecture: text("architecture")?,
            root_device: of.text("rootDeviceName")?.unwrap_or_default(),
            disks: disks.collect::<Result<_, Odd>>()?,
            tags: tags(of)?,
        };
        Ok((text("imageId")?, image))
    }
}

/// The new state of the one instance that was to change.
pub(super) fn changed(text: &str, action: &str, id: &InstanceId) -> Result<InstanceState, Odd> {
    let answer = Answer::parse(text)?;
    let changed = answer.root(&format!("{action}Response"))?;
    match changed.must("instancesSet")?.items()?[..] {
        [one] if one.text("instanceId")?.as_deref() == Some(id.as_str()) => {
            InstanceState::read(one, "currentState")
        }
        _ => Err(Odd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_aws_would_make_is_an_id() {
        assert!(InstanceId::parse("i-1234567890abcdef0").is_some());
        assert!(InstanceId::parse("i-1a2b3c4d").is_some());
        for odd in [
            "",
            "i-",
            "i-1234",
            "ami-1a2b3c4d",
            "i-1A2B3C4D",
            "i-1a2b3c4d ",
        ] {
            assert!(InstanceId::parse(odd).is_none(), "{odd}");
        }
        assert!(serde_json::from_str::<InstanceId>("\"i-*\"").is_err());
        assert!(GroupId::parse("sg-1a2b3c4d").is_some());
        assert!(AccountId::parse("12345678901").is_none());
    }

    #[test]
    fn a_type_and_the_name_of_a_disk_are_checked() {
        for (name, has_credits) in [("m7i-flex.large", false), ("t3.medium", true)] {
            let of = InstanceType::parse(name).unwrap();
            assert_eq!(of.has_credits(), has_credits, "{name}");
        }
        assert!(!InstanceType::parse("trn1.2xlarge").unwrap().has_credits());
        for odd in ["", "large", "t3.", ".large", "T3.large", "t3.large&x"] {
            assert!(InstanceType::parse(odd).is_none(), "{odd}");
        }
        assert!(RootDevice::parse("/dev/sda1").is_some());
        for odd in ["sda1", "/dev/", "/dev/sdf", "/dev/xvdf", "/dev/../x"] {
            assert!(RootDevice::parse(odd).is_none(), "{odd}");
        }
    }
}
