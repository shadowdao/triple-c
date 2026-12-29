//! What makes a platform one of AWS: a network of its own in one region of an account, which an
//! admin has set up with `web/aws/setup.sh`.

use std::fmt;

use anyhow::{Context, Result};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, Row};
use uuid::Uuid;

use super::{AwsPlatform, Level};
use crate::aws::ec2::{
    AccountId, AsWhom, Ec2, GroupId, ImageId, InstanceType, Launch, RootDevice, SubnetId,
};
use crate::aws::{AccessKey, Region};
use crate::crypto::Sealer;
use crate::error::ApiError;
use crate::systems::SystemId;
use crate::AppState;

pub mod check;

/// Whether a check of the settings and sizes as they are now has found no error. Without that no
/// platform is opened and no system is made there. Whose the account is only a check can say, and
/// nothing is started or ended without knowing that.
pub fn is_in_order(platform: &AwsPlatform) -> bool {
    let mut findings = platform.findings.iter();
    platform.place.account.is_some()
        && platform.checked_at.is_some()
        && !findings.any(|finding| finding.level == Level::Error)
}

/// What a type of machine has: cores, and memory in MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Type {
    pub name: &'static str,
    pub cores: i32,
    pub memory_mib: i32,
}

/// The types that the policy in `web/aws/policy.json` allows, the one to begin with first.
pub const TYPES: [Type; 4] = [
    of_two_cores("m7i-flex.large", 8),
    of_two_cores("c7i-flex.large", 4),
    of_two_cores("t3.large", 8),
    of_two_cores("t3.medium", 4),
];

const fn of_two_cores(name: &'static str, gib: i32) -> Type {
    Type {
        name,
        cores: 2,
        memory_mib: gib * 1024,
    }
}

/// The largest data disk that the policy allows.
pub const MOST_DATA_GIB: i32 = 200;
/// The first disk of every system, which is as large as that of the image.
pub const SYSTEM_GIB: u32 = 20;
/// The most subnets that a platform has: one for each zone that it may use.
pub const MOST_SUBNETS: usize = 6;
/// The most that `max_systems` can be. More is certainly a mistake.
pub const MOST_SYSTEMS: i32 = 100;
/// Under this tag `setup.sh` and `build-image.sh` make everything: see `web/aws/README.md`.
pub const TAG: &str = "triple-c";
/// What the tag says of a VPC, a subnet and a security group.
pub const NETWORK: &str = "network";
/// What it says of an image.
pub const IMAGE: &str = "image";

pub fn type_of(name: &str) -> Option<Type> {
    TYPES.into_iter().find(|one| one.name == name)
}

/// For so many systems at a time: cores, and memory in MiB. Each type has as many cores, so it
/// is these that count.
pub fn running(systems: i32) -> (i32, i32) {
    let most = |of: fn(&Type) -> i32| TYPES.iter().map(of).max().unwrap_or_default();
    (
        systems * most(|one| one.cores),
        systems * most(|one| one.memory_mib),
    )
}

/// An access key as it is stored, bound to its platform.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedKey(Vec<u8>);

impl SealedKey {
    /// `given` is what [`AccessKey::parse`] has taken.
    pub fn seal(sealer: &Sealer, platform: Uuid, given: &str) -> SealedKey {
        SealedKey(sealer.seal(&context(platform), given.as_bytes()))
    }

    pub fn sealed(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SealedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealedKey(<redacted>)")
    }
}

/// Another one than for the token of a Proxmox: neither opens as the other.
fn context(platform: Uuid) -> String {
    format!("platform:{platform}:aws")
}

/// The settings that only a platform at AWS has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwsPlace {
    pub region: Region,
    /// Whose it is. `None` until a check has learnt it. From then on no other is taken.
    pub account: Option<AccountId>,
    /// `None` if this service signs in with the role that it has itself at AWS.
    pub key: Option<SealedKey>,
    pub image_id: ImageId,
    /// At least one, in the order in which they are tried.
    pub subnets: Vec<SubnetId>,
    pub group: GroupId,
    /// How many systems may run at a time.
    pub max_systems: i32,
    /// Whether only admins get systems there.
    pub admins_only: bool,
}

impl<'r> FromRow<'r, PgRow> for AwsPlace {
    fn from_row(row: &'r PgRow) -> sqlx::Result<AwsPlace> {
        fn checked<T>(column: &str, value: Option<T>) -> sqlx::Result<T> {
            value.ok_or_else(|| sqlx::Error::Decode(format!("{column} is odd").into()))
        }
        let text = |column| row.try_get::<String, _>(column);
        let account: Option<String> = row.try_get("account")?;
        let subnets: Vec<String> = row.try_get("subnets")?;
        let subnets = subnets.iter().map(|id| SubnetId::parse(id)).collect();
        Ok(AwsPlace {
            region: checked("region", Region::parse(&text("region")?))?,
            account: account
                .map(|account| checked("account", AccountId::parse(&account)))
                .transpose()?,
            key: row.try_get::<Option<_>, _>("sealed")?.map(SealedKey),
            image_id: checked("image_id", ImageId::parse(&text("image_id")?))?,
            subnets: checked("subnets", subnets)?,
            group: checked("security_group", GroupId::parse(&text("security_group")?))?,
            max_systems: row.try_get("max_systems")?,
            admins_only: row.try_get("admins_only")?,
        })
    }
}

/// As whom AWS is asked.
pub fn who(state: &AppState, platform: &AwsPlatform) -> Result<AsWhom, ApiError> {
    let id = platform.id;
    let Some(key) = &platform.place.key else {
        return Ok(AsWhom::Service(state.sts.clone()));
    };
    let opened = state
        .sealer
        .open(&context(id), &key.0)
        .with_context(|| format!("cannot open the access key of platform {id}"))?;
    let key = std::str::from_utf8(&opened)
        .ok()
        .and_then(|key| AccessKey::parse(key).ok())
        .with_context(|| format!("the access key of platform {id} is damaged"))?;
    Ok(AsWhom::Key(key))
}

/// EC2 in this region. Nothing is asked of it yet.
pub fn ec2(state: &AppState, region: &Region, who: AsWhom) -> Result<Ec2, ApiError> {
    Ok(Ec2::new(region, who, state.ec2_elsewhere.clone())?)
}

/// What a new system on this platform is made with, in one of its subnets. **The check tries
/// out just this**, so whoever makes systems uses it too.
pub fn launch(
    (installation, platform): (Uuid, &AwsPlatform),
    (job, system): (Uuid, SystemId),
    (instance_type, data_gib): (InstanceType, u32),
    subnet: SubnetId,
    root_device: RootDevice,
) -> Launch {
    Launch {
        job,
        installation,
        system: system.0,
        image: platform.place.image_id.clone(),
        root_device,
        instance_type,
        subnet,
        group: platform.place.group.clone(),
        system_gib: SYSTEM_GIB,
        data_gib,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn the_types_and_disks_are_those_of_the_policy() {
        let policy = include_str!("../../../aws/policy.json");
        let policy: Value = serde_json::from_str(policy).unwrap();
        let of = |sid: &str| {
            let all = policy["Statement"].as_array().unwrap();
            all.iter().find(|one| one["Sid"] == sid).unwrap()["Condition"].clone()
        };
        let allowed = of("RunOnlyMarkedSmallInstances")["StringEquals"]["ec2:InstanceType"].clone();
        let mut allowed: Vec<String> = serde_json::from_value(allowed).unwrap();
        allowed.sort();
        let mut ours = TYPES.map(|one| one.name.to_owned());
        ours.sort();
        assert_eq!(allowed, ours);
        let disk = of("RunOnlyWithSmallEncryptedDisks")["NumericLessThanEquals"].clone();
        assert_eq!(disk["ec2:VolumeSize"], MOST_DATA_GIB.to_string());
        for one in TYPES {
            assert!(InstanceType::parse(one.name).is_some());
        }
    }

    #[test]
    fn a_key_opens_only_as_that_of_its_platform() {
        let sealer = Sealer::new(&[7; 32]);
        let id = Uuid::new_v4();
        let key = SealedKey::seal(&sealer, id, "AKIAFAKE:fake");
        let opens = |context: &str| sealer.open(context, key.sealed()).is_ok();
        assert!(opens(&format!("platform:{id}:aws")));
        // That of the token of a Proxmox.
        assert!(!opens(&format!("platform:{id}")));
        assert!(!opens(&context(Uuid::new_v4())));
    }

    #[test]
    fn an_image_is_described_and_as_large_as_the_script_makes_it() {
        let script = include_str!("../../../aws/build-image.sh");
        let version = check::TEMPLATE_VERSION;
        for line in [
            format!("DESCRIPTION=\"{version}\""),
            format!("DISK_GB={SYSTEM_GIB}"),
        ] {
            assert!(script.lines().any(|one| one == line), "{line}");
        }
    }

    #[test]
    fn so_many_systems_fit_and_no_more_whatever_their_type() {
        let (cores, memory) = running(4);
        for one in TYPES {
            assert!(4 * one.cores <= cores && 4 * one.memory_mib <= memory);
            assert!(5 * one.cores > cores);
        }
    }
}
