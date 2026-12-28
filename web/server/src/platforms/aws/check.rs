//! Whether systems could work on a platform at AWS, asked of AWS. Nothing is made or changed
//! there, and no key and no address gets into a text or the log.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use futures_util::future::join_all;
use url::Url;
use uuid::Uuid;

use super::{launch, IMAGE, NETWORK, SYSTEM_GIB, TAG, TYPES};
use crate::aws::ec2::{
    AccountId, AsWhom, DryRun, Ec2, Ec2Error, Image, InstanceType, Launch, RootDevice, Subnet,
    SubnetId, Tagged,
};
use crate::aws::{For, Identity, Refusal, Region, Sts};
use crate::platforms::proxmox::check::{lookup, Findings};
use crate::platforms::{AwsPlatform, Finding, Level, Size};
use crate::systems::SystemId;

/// A proxy before the service would give up on the request soon after.
const TIMEOUT: Duration = Duration::from_secs(45);
/// What the description of the image says, on a line of its own.
pub(super) const TEMPLATE_VERSION: &str = "Triple-C template version 1";
/// What is tried out as long as the platform has no size.
const DATA_GIB: u32 = 20;
const AGAIN: &str = "run setup.sh access again";
/// AWS takes five launches at once and then two in a second, from everybody in the account and
/// also if they are only tried out. So often a check waits for a second, all in all.
const PAUSES: usize = 10;

/// How AWS is asked.
pub struct Asks<'a> {
    pub sts: &'a Sts,
    pub ec2: &'a Ec2,
    pub who: &'a AsWhom,
}

/// What came of it.
pub struct Checked {
    pub findings: Vec<Finding>,
    /// Whose the credentials are, if AWS said that and it is no other than before.
    pub account: Option<AccountId>,
}

/// Whose credentials these are, or what an admin has to do. `whose` is the platform, or
/// whoever adds one.
pub async fn sign_in(
    sts: &Sts,
    region: &Region,
    who: &AsWhom,
    whose: Uuid,
) -> Result<Identity, String> {
    let whose = For {
        person: whose,
        backend: whose,
    };
    let (is_key, at) = (matches!(who, AsWhom::Key(_)), region.as_str());
    let refusal = match sts.identity(region, who, whose).await {
        Ok(identity) => return Ok(identity),
        Err(refusal) => refusal,
    };
    Err(match refusal {
        Refusal::KeyUnknown if is_key => format!(
            "AWS does not accept the access key: it was removed or turned off, or is mistyped, or \
             the account has not turned on the region {at}. Look at the user in AWS, under \
             Security credentials, and enter a key anew"
        ),
        Refusal::KeyUnknown => "AWS does not accept the role that this service has there any \
                                more. Check again in a minute"
            .into(),
        Refusal::NoIdentity => "this service has no role of its own at AWS: it does not run \
                                there, or was given none. Give its instance or task a role, or \
                                choose an access key"
            .into(),
        Refusal::Clock => "the clock of this service is wrong, so AWS refuses whatever it asks. \
                           Set the time of its server"
            .into(),
        Refusal::RegionOff => format!(
            "the account has not turned on the region {at}. Turn it on in AWS, under Account"
        ),
        Refusal::Unreachable => format!(
            "AWS cannot be reached. Look whether there is a region {at}, and whether the server of \
             this service may connect to {} and {}",
            region.sts_host(),
            region.ec2_host()
        ),
        Refusal::RoleRefused | Refusal::NotAllowed | Refusal::PolicyTooLarge | Refusal::Other => {
            "AWS does not say whose the credentials are. The log of this service has its answer"
                .into()
        }
    })
}

/// What it means that AWS refuses everything to credentials that it knows.
pub fn all_refused(who: &AsWhom) -> String {
    let what = match who {
        AsWhom::Key(_) => "access key",
        AsWhom::Service(_) => "role of this service",
    };
    format!(
        "AWS knows the {what}, and refuses everything that is asked with it. If it may only be \
         used from the public address of this service, that address may have changed, as many \
         do from time to time: {AGAIN}, with the present one after --from. The same helps if its \
         policy is missing, or is for another region"
    )
}

/// `connect_url` is where the platform's systems will call.
pub async fn check(
    asks: Asks<'_>,
    platform: &AwsPlatform,
    sizes: &[Size],
    installation: Uuid,
    connect_url: &Url,
) -> Checked {
    let look = look(asks, platform, sizes, installation, connect_url);
    match tokio::time::timeout(TIMEOUT, look).await {
        Ok(checked) => checked,
        Err(_) => Checked {
            findings: vec![Finding {
                level: Level::Error,
                text: "AWS took too long to answer all that was asked. Check again".into(),
            }],
            account: None,
        },
    }
}

async fn look(
    asks: Asks<'_>,
    platform: &AwsPlatform,
    sizes: &[Size],
    installation: Uuid,
    connect_url: &Url,
) -> Checked {
    let mut findings = Findings::default();
    let place = &platform.place;
    let account = match sign_in(asks.sts, &place.region, asks.who, platform.id).await {
        Ok(identity) => signed_in(&mut findings, platform, &identity),
        Err(why) => {
            findings.error(why);
            None
        }
    };
    if let Some(account) = &account {
        at_aws(
            &mut findings,
            &asks,
            platform,
            sizes,
            (installation, account),
        )
        .await;
    }
    connects(&mut findings, connect_url).await;
    Checked {
        findings: findings.0,
        account,
    }
}

/// The account, if it is the right one: nothing else is asked of another.
fn signed_in(
    findings: &mut Findings,
    platform: &AwsPlatform,
    identity: &Identity,
) -> Option<AccountId> {
    let account = &identity.account;
    if let Some(before) = platform.place.account.as_ref() {
        if before != account {
            findings.error(format!(
                "this signs in to the AWS account {account}, and the platform is in {before}. \
                 Nothing else was asked. Enter a key of {before}; for another account add another \
                 platform"
            ));
            return None;
        }
    }
    if identity.is_root() {
        findings.error(format!(
            "the access key is that of the root user of the account {account}, which nothing can \
             limit. Delete it in AWS, and make one for the user of setup.sh access"
        ));
    } else {
        findings.ok(format!(
            "this service is signed in to the AWS account {account} as {}",
            identity.name
        ));
    }
    Some(account.clone())
}

async fn at_aws(
    findings: &mut Findings,
    asks: &Asks<'_>,
    platform: &AwsPlatform,
    sizes: &[Size],
    (installation, account): (Uuid, &AccountId),
) {
    let (ec2, place) = (asks.ec2, &platform.place);
    let subnets = join_all(place.subnets.iter().map(|id| ec2.subnet(id)));
    let (subnets, group, images) = tokio::join!(
        subnets,
        ec2.security_group(&place.group),
        ec2.images_tagged((TAG, IMAGE)),
    );
    let refused = [group.as_ref().err(), images.as_ref().err()]
        .into_iter()
        .chain(subnets.iter().map(|subnet| subnet.as_ref().err()));
    if refused
        .into_iter()
        .all(|error| error == Some(&Ec2Error::Denied))
    {
        // Nothing else would get another answer.
        findings.error(all_refused(asks.who));
        return;
    }
    let mut zones = BTreeMap::new();
    let mut networks = BTreeSet::new();
    for (id, subnet) in place.subnets.iter().zip(subnets) {
        if let Some(subnet) = is_ours(findings, id, subnet, account) {
            networks.insert(subnet.vpc);
            zones.insert(id.clone(), subnet.zone);
        }
    }
    if networks.len() > 1 {
        findings.error("the subnets are in different networks. Take those of one");
    }
    match group {
        Ok(Some(group)) => {
            let ours = (&group.account, &group.tags);
            of_network(
                findings,
                &format!("the security group {}", place.group),
                ours,
                account,
            );
            if group.lets_in {
                findings.error(format!(
                    "the security group {} lets somebody in. Systems need no rule for that: remove \
                     every inbound rule in AWS",
                    place.group
                ));
            } else {
                findings.ok(format!("the security group {} lets nobody in", place.group));
            }
            if !networks.is_empty() && !networks.contains(&group.vpc) {
                findings.error(
                    "the security group is in another network than the subnets. Take those that \
                     setup.sh network has named together",
                );
            }
        }
        Ok(None) => findings.error(not_there(
            "security group",
            &place.group,
            "setup.sh network",
        )),
        Err(error) => findings.error(format!("the security group cannot be looked at: {error}")),
    }
    let device = match images {
        Ok(images) => {
            let ours = images
                .into_iter()
                .find(|one| one.id == place.image_id.as_str());
            match ours {
                Some(ours) => {
                    let device = image(findings, platform, &ours.image, account);
                    if !ours
                        .description
                        .lines()
                        .any(|line| line.trim() == TEMPLATE_VERSION)
                    {
                        findings.error(format!(
                            "the image {} is not described as {TEMPLATE_VERSION:?}. Make one with \
                             the build-image.sh of this version",
                            place.image_id
                        ));
                    }
                    device
                }
                // Why it is not among them.
                None => match ec2.image(&place.image_id).await {
                    Ok(Some(other)) => image(findings, platform, &other, account),
                    Ok(None) => {
                        findings.error(not_there("image", &place.image_id, "build-image.sh"));
                        None
                    }
                    Err(error) => {
                        findings.error(format!("the image cannot be looked at: {error}"));
                        None
                    }
                },
            }
        }
        Err(error) => {
            findings.error(format!("the images cannot be listed: {error}"));
            None
        }
    };
    let tried = to_try(findings, sizes);
    let types: Vec<InstanceType> = tried.iter().map(|(one, _)| one.clone()).collect();
    offered(findings, ec2, &types, &zones).await;
    // Or AWS would name the first thing that is not there once more.
    if let (Some(device), false) = (device, zones.is_empty()) {
        try_out(
            findings,
            asks,
            platform,
            (installation, device),
            &tried,
            &zones,
        )
        .await;
    }
}

fn not_there(what: &str, id: impl std::fmt::Display, script: &str) -> String {
    format!(
        "there is no {what} {id} in this region and account. Choose the one that {script} has made"
    )
}

/// Whether it belongs to the account and was made for systems.
fn of_network(
    findings: &mut Findings,
    what: &str,
    (owner, tags): (&AccountId, &BTreeMap<String, String>),
    account: &AccountId,
) {
    if owner != account {
        findings.error(format!("{what} belongs to another account, {owner}"));
    } else if tags.get(TAG).map(String::as_str) != Some(NETWORK) {
        findings.error(format!(
            "{what} has not the tag {TAG}={NETWORK}, so it was not made for systems alone. Take what \
             setup.sh network has made"
        ));
    }
}

fn is_ours(
    findings: &mut Findings,
    id: &SubnetId,
    subnet: Result<Option<Subnet>, Ec2Error>,
    account: &AccountId,
) -> Option<Subnet> {
    let subnet = match subnet {
        Ok(Some(subnet)) => subnet,
        Ok(None) => {
            findings.error(not_there("subnet", id, "setup.sh network"));
            return None;
        }
        Err(error) => {
            findings.error(format!("the subnet {id} cannot be looked at: {error}"));
            return None;
        }
    };
    let before = findings.0.len();
    let ours = (&subnet.account, &subnet.tags);
    of_network(findings, &format!("the subnet {id}"), ours, account);
    if !subnet.is_available {
        findings.error(format!(
            "the subnet {id} is not ready yet. Check again in a minute"
        ));
    }
    if subnet.free_addresses == 0 {
        findings.error(format!("the subnet {id} has no address left for a system"));
    }
    if findings.0.len() == before {
        findings.ok(format!("the subnet {id} in {} can be used", subnet.zone));
    }
    Some(subnet)
}

/// What the image calls its first disk, if systems can start from it.
fn image(
    findings: &mut Findings,
    platform: &AwsPlatform,
    image: &Image,
    account: &AccountId,
) -> Option<RootDevice> {
    let id = &platform.place.image_id;
    let before = findings.0.len();
    if image.account != *account {
        findings.error(format!(
            "the image {id} belongs to another account, {}",
            image.account
        ));
    }
    if image.tags.get(TAG).map(String::as_str) != Some(IMAGE) {
        findings.error(format!(
            "the image {id} has not the tag {TAG}={IMAGE}. Take one that build-image.sh has made"
        ));
    }
    if !image.is_available {
        findings.error(format!(
            "the image {id} is not finished. Wait until build-image.sh has ended; if it failed, run \
             it again"
        ));
    }
    if image.architecture != "x86_64" {
        findings.error(format!(
            "the image {id} is for {}, and systems are x86_64",
            image.architecture
        ));
    }
    let of_first = |device: &str| device == image.root_device;
    if image.disks.iter().any(|disk| !of_first(&disk.device)) {
        findings.error(format!(
            "the image {id} has more than one disk, and each would cost money after a system is \
             deleted. Take one that build-image.sh has made"
        ));
    }
    let mut first = image.disks.iter().filter(|disk| of_first(&disk.device));
    if first.any(|disk| disk.gib.is_some_and(|gib| gib > SYSTEM_GIB)) {
        findings.error(format!(
            "the disk of the image {id} is larger than the {SYSTEM_GIB} GB that systems get for it"
        ));
    }
    let device = RootDevice::parse(&image.root_device);
    if device.is_none() {
        findings.error(format!(
            "the image {id} does not say which disk it starts from"
        ));
    }
    if findings.0.len() == before {
        findings.ok(format!("the image {id} is there and ours"));
    }
    device
}

/// Each type of the sizes, with the largest data disk that one has.
fn to_try(findings: &mut Findings, sizes: &[Size]) -> Vec<(InstanceType, u32)> {
    let mut all: BTreeMap<InstanceType, u32> = BTreeMap::new();
    for size in sizes {
        let name = size.instance_type.as_deref().and_then(InstanceType::parse);
        if let (Some(name), Ok(gib)) = (name, u32::try_from(size.data_gib)) {
            let most = all.entry(name).or_default();
            *most = gib.max(*most);
        }
    }
    if all.is_empty() {
        let first = TYPES[0].name;
        findings.warning(format!(
            "there is no size to choose from yet. {first} with {DATA_GIB} GB was tried out: check \
             again after you have added sizes"
        ));
        all.extend(InstanceType::parse(first).map(|one| (one, DATA_GIB)));
    }
    all.into_iter().collect()
}

/// Not every zone has every type.
async fn offered(
    findings: &mut Findings,
    ec2: &Ec2,
    types: &[InstanceType],
    zones: &BTreeMap<SubnetId, String>,
) {
    let zones: BTreeSet<&str> = zones.values().map(String::as_str).collect();
    if zones.is_empty() {
        return;
    }
    let all = match ec2.offered(types).await {
        Ok(all) => all,
        // Of a policy from before this was asked. It is no reason for a system not to start.
        Err(Ec2Error::Denied) => {
            findings.warning(format!(
                "the policy does not let this service see which types a zone has: {AGAIN}, which \
                 adds that"
            ));
            return;
        }
        Err(error) => {
            findings.warning(format!("AWS does not say which types a zone has: {error}"));
            return;
        }
    };
    let mut is_everywhere = true;
    for one in types {
        let has = |zone: &&str| all.iter().any(|(of, at)| of == one.as_str() && at == zone);
        let without: Vec<&str> = zones.iter().copied().filter(|zone| !has(zone)).collect();
        if without.is_empty() {
            continue;
        }
        is_everywhere = false;
        let where_not = without.join(" and ");
        if without.len() == zones.len() {
            findings.error(format!(
                "AWS does not offer {one} in {where_not}. Delete the sizes with it, and add some \
                 with another type"
            ));
        } else {
            findings.warning(format!(
                "AWS does not offer {one} in {where_not}: such systems have only the other zones"
            ));
        }
    }
    if is_everywhere {
        let types: Vec<&str> = types.iter().map(InstanceType::as_str).collect();
        let zones: Vec<&str> = zones.into_iter().collect();
        findings.ok(format!(
            "AWS offers {} in {}",
            types.join(" and "),
            zones.join(" and ")
        ));
    }
}

/// Asks for systems as they will be made, only to hear whether that would be allowed.
async fn try_out(
    findings: &mut Findings,
    asks: &Asks<'_>,
    platform: &AwsPlatform,
    (installation, device): (Uuid, RootDevice),
    tried: &[(InstanceType, u32)],
    zones: &BTreeMap<SubnetId, String>,
) {
    let mut launches = Vec::new();
    for (one, gib) in tried {
        // In the order of the platform.
        let there = platform.place.subnets.iter();
        for subnet in there.filter(|id| zones.contains_key(id)) {
            launches.push(launch(
                (installation, platform),
                // Nobody's: nothing is made.
                (Uuid::new_v4(), SystemId(Uuid::new_v4())),
                (one.clone(), *gib),
                subnet.clone(),
                device.clone(),
            ));
        }
    }
    let mut pauses = PAUSES;
    let mut is_allowed = true;
    // One by one, or a real launch might be refused because of this.
    for launch in &launches {
        let answer = dry_run(asks.ec2, launch, Tagged::Yes, &mut pauses).await;
        let what = format!(
            "a system of {} with {} GB in {}",
            launch.instance_type, launch.data_gib, launch.subnet
        );
        let why = match answer {
            Ok(DryRun::Allowed) => continue,
            Ok(DryRun::Denied) => format!(
                "the policy does not allow {what}: {AGAIN}, with --installation {installation}, in \
                 this region. It allows the subnets and the group of setup.sh network"
            ),
            Err(Ec2Error::NotOnThisPlan) => format!(
                "the account is on the free plan, which does not have {}. Upgrade the plan in \
                 AWS, under Billing, or take a size of m7i-flex.large or c7i-flex.large",
                launch.instance_type
            ),
            Err(Ec2Error::Quota) => format!(
                "the account may not have {what}: one of its quotas is reached. Ask for more in \
                 AWS, under Service Quotas"
            ),
            // That says nothing about the systems.
            Err(error @ Ec2Error::Throttled) => {
                findings.warning(format!(
                    "it is not known whether AWS would make all these systems: {error}. Check \
                     again in a minute"
                ));
                return;
            }
            Err(error) => format!("AWS would not make {what}: {error}"),
        };
        is_allowed = false;
        findings.error(why);
    }
    if is_allowed {
        findings.ok(
            "the policy allows systems of these sizes. Whether the quotas of the account and AWS \
             itself have room for one shows only when it is made",
        );
    }
    let Some(first) = launches.first() else {
        return;
    };
    match dry_run(asks.ec2, first, Tagged::No, &mut pauses).await {
        Ok(DryRun::Denied) => {
            findings.ok("machines without the tags of this service are refused, as they should be");
        }
        Ok(DryRun::Allowed) => findings.warning(format!(
            "AWS would also make machines without the tags of this service, so it may do more \
             there than it needs. Take the user or role of setup.sh access, and no other policy \
             for it; or {AGAIN}"
        )),
        Err(error) => findings.warning(format!(
            "it is not known whether machines without our tags are refused: {error}"
        )),
    }
}

/// Asks again after a pause if AWS gets too many requests, as long as there are `pauses` left.
async fn dry_run(
    ec2: &Ec2,
    launch: &Launch,
    tagged: Tagged,
    pauses: &mut usize,
) -> Result<DryRun, Ec2Error> {
    loop {
        match ec2.dry_run(launch, tagged).await {
            Err(Ec2Error::Throttled) if *pauses > 0 => {
                *pauses -= 1;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            answer => return answer,
        }
    }
}

/// Systems are on the internet, and reach nothing at home.
async fn connects(findings: &mut Findings, connect_url: &Url) {
    let port = connect_url.port_or_known_default().unwrap_or(443);
    let host = connect_url.host_str().unwrap_or_default();
    let addresses = lookup(connect_url, port).await;
    if addresses.is_empty() {
        findings.error(format!(
            "systems could not connect to this service: the address of {host} cannot be found"
        ));
    } else if addresses.iter().all(is_private) {
        // Names may lead elsewhere from outside.
        findings.warning(format!(
            "{host} leads to a private address, as seen from this service. Systems on AWS can only \
             connect if it leads to a public one from the internet; if it does not, enter another \
             address for connectors"
        ));
    } else {
        findings.ok(format!("systems may connect to {host}"));
    }
}

fn is_private(address: &IpAddr) -> bool {
    let is_shared = |v4: Ipv4Addr| v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]);
    match address.to_canonical() {
        IpAddr::V4(v4) => {
            v4.is_private() || v4.is_loopback() || v4.is_link_local() || is_shared(v4)
        }
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}
