//! What makes an instance: one request, for the instance with its disks, its network card and
//! their tags.
//!
//! **AWS makes a second instance of a second request, unless that is the same to the letter.**
//! So all that goes into it is in a value that a job notes before the first try, and nothing
//! else has a part in it.

use std::fmt;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::proof::marks;
use super::types::{GroupId, ImageId, InstanceType, RootDevice, SubnetId};
use super::Ec2Error;
use crate::systems::SystemId;

/// The most bytes of user data that AWS takes.
pub const MOST_USER_DATA: usize = 16 * 1024;
/// Under which name the data disk is attached.
pub const DATA_DEVICE: &str = "/dev/sdf";

/// What AWS takes anyway for a disk of the type gp3, and has in its price. The policy of the
/// key wants to see it, or a stolen key could make disks that cost a lot.
const DISK_IOPS: &str = "3000";
const DISK_THROUGHPUT: &str = "125";
/// Not on hardware of our own, which costs far more. The policy wants to see it too.
const TENANCY: &str = "default";

/// Everything but the user data, which is secret. It has nothing that is.
///
/// What is noted has to come to the same request after an update of this service too: whoever
/// changes [`Launch::parameters`] does it for jobs that have begun already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// By which AWS knows the request again. **It counts for the zone of the subnet, and in
    /// each zone by itself**: the same job with a subnet in another zone makes a second
    /// instance. So a launch keeps the subnet that it was noted with, and whoever wants to try
    /// another one makes a new job, once it is certain that this one made nothing.
    pub job: Uuid,
    pub installation: Uuid,
    pub system: Uuid,
    pub image: ImageId,
    /// As the image calls it.
    pub root_device: RootDevice,
    pub instance_type: InstanceType,
    pub subnet: SubnetId,
    pub group: GroupId,
    pub system_gib: u32,
    pub data_gib: u32,
}

/// What is known of all sendings of one [`Launch`] together. A job notes it: an error speaks of
/// the last sending alone, and that nothing came of that one says nothing of those before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SoFar {
    /// It was never sent, or AWS has certainly refused it each time.
    NothingMade,
    /// There may be an instance. No later refusal changes that.
    MaybeMade,
}

impl SoFar {
    pub(super) fn after(self, error: &Ec2Error) -> SoFar {
        match self {
            SoFar::NothingMade if error.is_certain_refusal() => SoFar::NothingMade,
            _ => SoFar::MaybeMade,
        }
    }
}

/// Why [`Ec2::run`](super::Ec2::run) gave no instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotMade {
    pub error: Ec2Error,
    /// With the sendings before. The job may only be given up at [`SoFar::NothingMade`].
    pub so_far: SoFar,
}

impl fmt::Display for NotMade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for NotMade {}

/// What an instance finds when it starts first. It has the enrolment token: whoever notes it
/// seals it.
#[derive(Clone)]
pub struct UserData(Zeroizing<String>);

impl UserData {
    /// `None` if it is more than AWS takes.
    pub fn new(text: Zeroizing<String>) -> Option<UserData> {
        (text.len() <= MOST_USER_DATA).then_some(UserData(text))
    }

    /// To seal it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub(super) fn encoded(&self) -> Zeroizing<String> {
        Zeroizing::new(STANDARD.encode(self.0.as_bytes()))
    }
}

impl fmt::Debug for UserData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UserData(<redacted>)")
    }
}

/// Whether what is tried out carries the tags of this service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tagged {
    Yes,
    /// Which AWS has to refuse, or the key may do too much.
    No,
}

impl Launch {
    /// The request but for `ClientToken` and `UserData`, always in this order.
    pub(super) fn parameters(&self, tagged: Tagged) -> Vec<(String, String)> {
        let mut all: Vec<(String, String)> = Vec::with_capacity(64);
        let mut add = |name: &str, value: &str| all.push((name.into(), value.into()));
        add("MinCount", "1");
        add("MaxCount", "1");
        add("ImageId", self.image.as_str());
        add("InstanceType", self.instance_type.as_str());
        // Whoever shuts it down from inside must not lose their data.
        add("InstanceInitiatedShutdownBehavior", "stop");
        // Containers on it are one hop further away.
        add("MetadataOptions.HttpTokens", "required");
        add("MetadataOptions.HttpPutResponseHopLimit", "1");
        add("MetadataOptions.HttpEndpoint", "enabled");
        add("MetadataOptions.InstanceMetadataTags", "disabled");
        add("Placement.Tenancy", TENANCY);
        // Or it takes a place that another project in this account has reserved and pays for.
        add(
            "CapacityReservationSpecification.CapacityReservationPreference",
            "none",
        );
        add("NetworkInterface.1.DeviceIndex", "0");
        add("NetworkInterface.1.SubnetId", self.subnet.as_str());
        add("NetworkInterface.1.SecurityGroupId.1", self.group.as_str());
        add("NetworkInterface.1.AssociatePublicIpAddress", "true");
        add("NetworkInterface.1.DeleteOnTermination", "true");
        for (number, device, gib) in [
            (1, self.root_device.as_str(), self.system_gib),
            (2, DATA_DEVICE, self.data_gib),
        ] {
            let disk = format!("BlockDeviceMapping.{number}");
            add(&format!("{disk}.DeviceName"), device);
            add(&format!("{disk}.Ebs.VolumeSize"), &gib.to_string());
            add(&format!("{disk}.Ebs.VolumeType"), "gp3");
            add(&format!("{disk}.Ebs.Iops"), DISK_IOPS);
            add(&format!("{disk}.Ebs.Throughput"), DISK_THROUGHPUT);
            add(&format!("{disk}.Ebs.Encrypted"), "true");
            // Without it AWS keeps every disk but the first, and it goes on costing money.
            add(&format!("{disk}.Ebs.DeleteOnTermination"), "true");
        }
        if self.instance_type.has_credits() {
            add("CreditSpecification.CpuCredits", "standard");
        }
        if tagged == Tagged::Yes {
            let id = self.system.simple().to_string();
            let name = ("Name", format!("tc-{}", &id[..8]));
            let marks = marks(self.installation, SystemId(self.system));
            for (number, kind) in ["instance", "volume", "network-interface"]
                .iter()
                .enumerate()
            {
                let of = format!("TagSpecification.{}", number + 1);
                add(&format!("{of}.ResourceType"), kind);
                for (number, (key, value)) in marks.iter().chain([&name]).enumerate() {
                    let tag = format!("{of}.Tag.{}", number + 1);
                    add(&format!("{tag}.Key"), key);
                    add(&format!("{tag}.Value"), value);
                }
            }
        }
        all
    }
}
