//! Whether systems can work on a platform, asked of its Proxmox. Nothing is
//! changed there.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration;

use futures_util::{stream, StreamExt};
use sha2::{Digest, Sha256};
use url::{Host, Url};
use uuid::Uuid;

use super::network::Addressing;
use crate::platforms::{Finding, Level, ProxmoxPlatform};
use crate::proxmox::{
    Bridge, BridgeName, Listed, Net0, Number, Permissions, Proxmox, PveError, VmConfig, Vmid,
};

/// Older ones have other privileges.
const OLDEST: u32 = 9;
/// What the description of the template says, on a line of its own.
const TEMPLATE_VERSION: &str = "Triple-C template version 1";
/// At most so many VMIDs are asked for, the first ones: one call each.
const MAX_ASKED: u32 = 100;
/// At most so many are named in one text.
const MAX_NAMED: usize = 10;
/// A proxy before the service would give up on the request soon after.
const TIMEOUT: Duration = Duration::from_secs(45);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// The privileges the token needs on `/pool/<pool>`. [`ANY_AGENT`] will do
/// instead of those on the guest agent.
pub const REQUIRED_ON_POOL: [&str; 13] = [
    "Pool.Audit",
    "VM.Allocate",
    "VM.Audit",
    "VM.Clone",
    "VM.Config.CPU",
    "VM.Config.Cloudinit",
    "VM.Config.Disk",
    "VM.Config.Memory",
    "VM.Config.Network",
    "VM.Config.Options",
    "VM.PowerMgmt",
    "VM.GuestAgent.Audit",
    "VM.GuestAgent.FileWrite",
];
/// Also there, but only for snapshots: platforms from before them go on without it.
pub const FOR_SNAPSHOTS: &str = "VM.Snapshot";
const AGENT: &str = "VM.GuestAgent.";
const ANY_AGENT: &str = "VM.GuestAgent.Unrestricted";
/// On `/storage/<storage>`.
pub const REQUIRED_ON_STORAGE: [&str; 2] = ["Datastore.Audit", "Datastore.AllocateSpace"];
/// On the bridge's path, see [`bridge_path`].
pub const REQUIRED_ON_BRIDGE: [&str; 1] = ["SDN.Use"];

/// Only a new system finds that out.
pub const REACHES_API: &str = "a system could reach the Proxmox API: the firewall of Proxmox is \
                               off or does not apply to systems";

#[derive(Default)]
pub(in crate::platforms) struct Findings(pub Vec<Finding>);

impl Findings {
    pub fn add(&mut self, level: Level, text: impl Into<String>) {
        self.0.push(Finding::new(level, text));
    }

    /// `begin` and the first of `items`, then `end`. Should another of them change that the
    /// text does not name, it is another finding all the same.
    fn listing(&mut self, level: Level, begin: String, items: &[String], end: &str) {
        let mut finding = Finding::new(level, format!("{begin}{}{end}", named(items)));
        if items.len() > MAX_NAMED {
            let mut all = items.to_vec();
            all.sort();
            finding.digest = Some(
                Sha256::digest(all.join("\n"))
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            );
        }
        self.0.push(finding);
    }

    /// A warning that something could not be looked at.
    pub fn unsure(&mut self, text: impl Into<String>) {
        let mut finding = Finding::new(Level::Warning, text);
        finding.is_unsure = true;
        self.0.push(finding);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.add(Level::Error, text);
    }

    pub fn warning(&mut self, text: impl Into<String>) {
        self.add(Level::Warning, text);
    }

    pub fn ok(&mut self, text: impl Into<String>) {
        self.add(Level::Ok, text);
    }
}

/// `connect_url` is where the platform's systems will call. `all` are this service's platforms.
pub async fn check(
    proxmox: &Proxmox,
    platform: &ProxmoxPlatform,
    all: &[ProxmoxPlatform],
    installation: Uuid,
    connect_url: &Url,
) -> Vec<Finding> {
    let look = look(proxmox, platform, all, installation, connect_url);
    match tokio::time::timeout(TIMEOUT, look).await {
        Ok(findings) => findings,
        Err(_) => vec![Finding::new(
            Level::Error,
            "Proxmox took too long to answer all that was asked",
        )],
    }
}

async fn look(
    proxmox: &Proxmox,
    platform: &ProxmoxPlatform,
    all: &[ProxmoxPlatform],
    installation: Uuid,
    connect_url: &Url,
) -> Vec<Finding> {
    let mut findings = Findings::default();
    match proxmox.version().await {
        Ok(version) if version.major >= OLDEST => {
            findings.ok(format!("Proxmox VE {} answers", version.text));
        }
        Ok(version) => findings.error(format!(
            "this is Proxmox VE {}; version {OLDEST} or later is needed",
            version.text
        )),
        // Nothing else would get an answer.
        Err(error) => {
            let hint = match error {
                PveError::Unreachable => {
                    "; check the URL, and that the CA is that of its certificate"
                }
                _ => "",
            };
            findings.error(format!("{error}{hint}"));
            network(&mut findings, platform, connect_url).await;
            return findings.0;
        }
    }
    let mut found = None;
    match proxmox.guests().await {
        Ok(guests) => {
            privileges_elsewhere(&mut findings, proxmox, platform, &guests).await;
            found = template(&mut findings, proxmox, platform, &guests).await;
            tags(&mut findings, proxmox, &guests).await;
            numbers(&mut findings, proxmox, platform, installation, &guests).await;
            others(&mut findings, platform, all, installation, &guests);
        }
        Err(error) => findings.error(format!("the guests cannot be listed: {error}")),
    }
    storage(&mut findings, proxmox, platform).await;
    privileges(&mut findings, proxmox, platform, found.as_ref()).await;
    network(&mut findings, platform, connect_url).await;
    findings.0
}

/// What the token must be allowed for its systems, also where their template
/// is: a clone has the disks and the network card of that first.
async fn privileges(
    findings: &mut Findings,
    proxmox: &Proxmox,
    platform: &ProxmoxPlatform,
    template: Option<&VmConfig>,
) {
    let pool = format!("/pool/{}", platform.pool);
    let mut paths: Vec<(String, &[&str])> = vec![
        (pool.clone(), &REQUIRED_ON_POOL),
        (
            format!("/storage/{}", platform.storage),
            &REQUIRED_ON_STORAGE,
        ),
    ];
    if let Some(template) = template {
        let others: BTreeSet<&str> = template
            .disks
            .values()
            .filter(|disk| {
                disk.options
                    .get("media")
                    .is_none_or(|media| media != "cdrom")
            })
            .filter_map(|disk| disk.volume.as_ref()?.as_str().split(':').next())
            .filter(|storage| *storage != platform.storage.as_str())
            .collect();
        for storage in others {
            findings.warning(format!(
                "the template {} has disks on the storage {storage}, so the systems' OS disks go \
                 there and not to {}",
                platform.template_vmid, platform.storage
            ));
            let path = format!("/storage/{storage}");
            paths.push((path, &REQUIRED_ON_STORAGE[1..]));
        }
    }
    let mut is_complete = true;
    // A network card keeps the VLAN that the template's has.
    let card = template.and_then(|template| template.net0.as_ref());
    let first = card.and_then(|card| card.bridge.as_ref());
    let bridges = [
        Some(&platform.bridge),
        first.filter(|b| **b != platform.bridge),
    ];
    for bridge in bridges.into_iter().flatten() {
        match proxmox.bridge(&platform.node, bridge).await {
            Ok(kind) => {
                if kind == Bridge::Missing {
                    findings.error(format!(
                        "{} has no bridge {bridge} that the token may see; for a VNet it needs \
                         SDN.Use on /sdn/zones/<its zone>/{bridge}",
                        platform.node
                    ));
                    is_complete = false;
                } else {
                    findings.ok(format!("the bridge {bridge} is there"));
                }
                if let Some(path) = bridge_path(&kind, bridge, card) {
                    paths.push((path, &REQUIRED_ON_BRIDGE));
                }
            }
            Err(error) => {
                findings.error(format!(
                    "the bridges of {} cannot be listed: {error}",
                    platform.node
                ));
                is_complete = false;
                break;
            }
        }
    }
    for (path, required) in paths {
        let granted = match proxmox.permissions_on(&path).await {
            Ok(granted) => granted,
            Err(error) => {
                findings.error(format!("the privileges on {path} cannot be read: {error}"));
                is_complete = false;
                continue;
            }
        };
        let is_granted = |name: &str| {
            granted.contains(name) || name.starts_with(AGENT) && granted.contains(ANY_AGENT)
        };
        for missing in required.iter().filter(|name| !is_granted(name)) {
            findings.error(format!("the token lacks the privilege {missing} on {path}"));
            is_complete = false;
        }
        if path == pool && !granted.contains(FOR_SNAPSHOTS) {
            findings.warning(format!(
                "the token lacks the privilege {FOR_SNAPSHOTS} on {path}, so nobody can take \
                 snapshots; everything else works. With the role from this service's instructions, \
                 this on a server of Proxmox grants it: pveum role modify TripleCVMs --append 1 \
                 --privs \"{FOR_SNAPSHOTS}\""
            ));
        }
    }
    if is_complete {
        findings.ok("the token has every privilege it needs");
    }
}

/// Where Proxmox looks for the privilege to use a bridge. `None` for a VNet
/// whose zone the token cannot see: that it sees the VNet at all means that it
/// may use it.
fn bridge_path(kind: &Bridge, bridge: &BridgeName, card: Option<&Net0>) -> Option<String> {
    let zone = match kind {
        Bridge::Vnet(zone) => zone.as_deref()?,
        Bridge::Local | Bridge::Missing => "localnetwork",
    };
    let tag = card.and_then(|card| card.tag);
    let tag = tag.map_or_else(String::new, |tag| format!("/{tag}"));
    Some(format!("/sdn/zones/{zone}/{bridge}{tag}"))
}

async fn privileges_elsewhere(
    findings: &mut Findings,
    proxmox: &Proxmox,
    platform: &ProxmoxPlatform,
    guests: &[Listed],
) {
    let permissions = match proxmox.permissions().await {
        Ok(permissions) => permissions,
        Err(error) => {
            findings.unsure(format!("the token's privileges cannot be listed: {error}"));
            return;
        }
    };
    let storages = permissions.0.iter();
    let storages = storages.filter(|(_, names)| names.contains("Datastore.Allocate"));
    let storages: Vec<String> = storages.map(|(path, _)| path.clone()).collect();
    if !storages.is_empty() {
        findings.listing(
            Level::Warning,
            "the token has Datastore.Allocate on ".into(),
            &storages,
            ": it could delete the volumes of any guest there, and does not need it",
        );
    }
    let elsewhere = with_vm_privileges(&permissions, platform, guests);
    if !elsewhere.is_empty() {
        findings.listing(
            Level::Warning,
            format!(
                "the token has privileges on VMs outside the pool {}, on ",
                platform.pool
            ),
            &elsewhere,
            ": it could change or delete them",
        );
    }
}

/// The paths outside the pool with any privilege on VMs. The pool's guests have
/// paths of their own, and what the token may do there comes from the pool.
fn with_vm_privileges(
    permissions: &Permissions,
    platform: &ProxmoxPlatform,
    guests: &[Listed],
) -> Vec<String> {
    let pool = format!("/pool/{}", platform.pool);
    let ours: BTreeSet<String> = guests
        .iter()
        .filter(|guest| guest.pool.as_ref() == Some(&platform.pool))
        .map(|guest| format!("/vms/{}", guest.vmid))
        .collect();
    let paths = permissions.0.iter().filter(|(path, privileges)| {
        let is_ours = **path == pool || ours.contains(*path);
        !is_ours && privileges.iter().any(|name| name.starts_with("VM."))
    });
    paths.map(|(path, _)| path.clone()).collect()
}

/// The template's configuration, if it is one.
async fn template(
    findings: &mut Findings,
    proxmox: &Proxmox,
    platform: &ProxmoxPlatform,
    guests: &[Listed],
) -> Option<VmConfig> {
    let vmid = platform.template_vmid;
    let found = guests
        .iter()
        .find(|guest| guest.vmid == vmid)
        .filter(|guest| guest.pool.as_ref() == Some(&platform.pool));
    let Some(found) = found else {
        findings.error(format!(
            "the pool {} has no guest {vmid}, which should be the template",
            platform.pool
        ));
        return None;
    };
    if found.node != platform.node {
        findings.error(format!(
            "the template {vmid} is not on the node {}",
            platform.node
        ));
        return None;
    }
    if found.is_container {
        findings.error(format!("the guest {vmid} is not a template of a VM"));
        return None;
    }
    let config = match proxmox.config(&platform.node, vmid).await {
        Ok(config) => config,
        Err(error) => {
            findings.error(format!("the template {vmid} cannot be read: {error}"));
            return None;
        }
    };
    if !config.is_template {
        findings.error(format!("the guest {vmid} is not a template of a VM"));
        return None;
    }
    let mut lines = config.description.lines();
    let problems = [
        (
            !lines.any(|line| line.trim() == TEMPLATE_VERSION),
            "was not made by this version's build-template.sh",
        ),
        (!config.has_agent, "does not have the guest agent enabled"),
        (config.volume("scsi0").is_none(), "has no OS disk at scsi0"),
    ];
    let problems = problems.into_iter().filter(|(is_so, _)| *is_so);
    let mut problems: Vec<String> = problems.map(|(_, problem)| problem.into()).collect();
    // Every system would get a copy, and is given up with a disk that is not
    // known. Unused volumes are not copied.
    let mut cloud_inits = 0;
    for (slot, disk) in &config.disks {
        cloud_inits += u32::from(disk.is_cloud_init);
        let is_cd = disk.options.get("media").is_some_and(|m| m == "cdrom");
        let is_known = match &disk.volume {
            None => is_cd,
            Some(_) if disk.is_cloud_init => cloud_inits == 1,
            Some(_) => slot == "scsi0",
        };
        if slot.split(' ').next() == Some("scsi1") {
            problems.push("has a disk at scsi1, where the systems' data disks go".into());
        } else if !is_known {
            problems.push(format!(
                "has a disk at {slot}, and may have none but its OS disk and one cloud-init drive"
            ));
        }
    }
    for extra in &config.extras {
        problems.push(format!("has {extra} set, and every system would get that"));
    }
    let is_good = problems.is_empty();
    for problem in problems {
        findings.error(format!("the template {vmid} {problem}"));
    }
    if is_good {
        findings.ok(format!("the template {vmid} can be used"));
    }
    Some(config)
}

/// Whether systems can be marked as ours, which takes tags that no guest has
/// yet.
async fn tags(findings: &mut Findings, proxmox: &Proxmox, guests: &[Listed]) {
    let asked = tokio::try_join!(proxmox.tag_rules(), proxmox.permissions_on("/"));
    let (rules, granted) = match asked {
        Ok(asked) => asked,
        Err(error) => {
            findings.error(format!("the rules for tags cannot be read: {error}"));
            return;
        }
    };
    if granted.contains("Sys.Modify") {
        return;
    }
    let rule = rules.user_allow.as_deref().unwrap_or("free");
    if rule != "free" {
        findings.error(format!(
            "the datacenter has user-tag-access with user-allow={rule}, so the token cannot set \
             the tags of systems; it has to be free"
        ));
        return;
    }
    // Who is not told the rules can still see that tags of its guests are not
    // among those that may be set.
    let is_told = granted.contains("Sys.Audit");
    let mut tags = guests.iter().flat_map(|guest| &guest.tags);
    if !is_told && tags.any(|tag| !rules.allowed.contains(tag)) {
        findings.warning(
            "the datacenter does not let the token set some tags of the guests it sees: \
             user-tag-access must have user-allow=free, or no system can be created",
        );
    }
}

fn is_ours(guest: &Listed, installation: Uuid) -> bool {
    guest.tags.contains(&format!("tci-{installation}"))
}

/// Whether others use the VMIDs that systems get. The token sees only its
/// pool's guests, and no list has the others, so each number is asked for.
async fn numbers(
    findings: &mut Findings,
    proxmox: &Proxmox,
    platform: &ProxmoxPlatform,
    installation: Uuid,
    guests: &[Listed],
) {
    let (first, last) = (platform.vmid_first.get(), platform.vmid_last.get());
    let last_asked = last.min(first.saturating_add(MAX_ASKED - 1));
    let is_listed = |number: u32| guests.iter().find(|guest| guest.vmid.get() == number);
    let unlisted = (first..=last_asked).filter(|number| is_listed(*number).is_none());
    let asked: Vec<(u32, Result<Number, PveError>)> = stream::iter(unlisted)
        .filter_map(async |number| Vmid::new(number.into()).ok())
        .map(async |vmid| (vmid.get(), proxmox.number(vmid).await))
        .buffered(4)
        .collect()
        .await;
    if let Some(error) = asked.iter().find_map(|(_, answer)| answer.as_ref().err()) {
        findings.error(format!("it cannot be asked which VMIDs are free: {error}"));
        return;
    }
    let that_are = |state: Number| {
        let asked = asked.iter().filter(move |(_, answer)| *answer == Ok(state));
        asked.map(|(number, _)| *number)
    };
    let in_range = guests
        .iter()
        .filter(|guest| (first..=last).contains(&guest.vmid.get()));
    let seen = in_range.filter(|guest| !is_ours(guest, installation));
    let taken: BTreeSet<u32> = seen
        .map(|guest| guest.vmid.get())
        .chain(that_are(Number::Taken))
        .collect();
    let rest = match last_asked < last {
        true => format!(
            "; of those from {} to {last}, only guests that the token sees were looked for",
            last_asked + 1
        ),
        false => String::new(),
    };
    let numbers = |numbers: &mut dyn Iterator<Item = u32>| -> Vec<String> {
        numbers.map(|number| number.to_string()).collect()
    };
    let forbidden = numbers(&mut that_are(Number::Forbidden));
    if !taken.is_empty() {
        let taken = named(&numbers(&mut taken.into_iter()));
        findings.error(format!(
            "of the VMIDs from {first} to {last}, others use {taken}{rest}"
        ));
    } else if forbidden.is_empty() {
        findings.ok(format!(
            "the VMIDs from {first} to {last_asked} are free or ours{rest}"
        ));
    }
    if !forbidden.is_empty() {
        let is_none_left = that_are(Number::Free).next().is_none();
        let level = if is_none_left {
            Level::Error
        } else {
            Level::Warning
        };
        findings.listing(
            level,
            "Proxmox gives out no more the VMIDs ".into(),
            &forbidden,
            &format!(
                ": by the datacenter's next-id they were used before or are out of range{rest}"
            ),
        );
    }
}

/// Whether a guest is the template of one of these. Another platform can be another cluster,
/// where the same number is somebody else's, so it has to have the same API or the guest's node.
fn is_template_of(all: &[ProxmoxPlatform], platform: &ProxmoxPlatform, guest: &Listed) -> bool {
    all.iter().any(|other| {
        guest.vmid == other.template_vmid
            && guest.pool.as_ref() == Some(&other.pool)
            && (other.url == platform.url || other.node == guest.node)
    })
}

fn others(
    findings: &mut Findings,
    platform: &ProxmoxPlatform,
    all: &[ProxmoxPlatform],
    installation: Uuid,
    guests: &[Listed],
) {
    let others: Vec<String> = guests
        .iter()
        .filter(|guest| guest.pool.as_ref() == Some(&platform.pool))
        .filter(|guest| guest.vmid != platform.template_vmid && !is_ours(guest, installation))
        .filter(|guest| !is_template_of(all, platform, guest))
        .map(|guest| guest.vmid.to_string())
        .collect();
    if !others.is_empty() {
        findings.listing(
            Level::Warning,
            format!(
                "the pool {} has guests that are not this service's, and this token can delete \
                 them: ",
                platform.pool
            ),
            &others,
            "",
        );
    }
}

async fn storage(findings: &mut Findings, proxmox: &Proxmox, platform: &ProxmoxPlatform) {
    let (node, storage) = (&platform.node, &platform.storage);
    match proxmox.storage(node, storage).await {
        Ok(state) if !state.is_active => {
            findings.error(format!("the storage {storage} is not active on {node}"));
        }
        Ok(state) if !state.holds_disks => {
            findings.error(format!("the storage {storage} does not take disks of VMs"));
        }
        Ok(_) => findings.ok(format!("the storage {storage} can be used")),
        Err(error) => findings.error(format!("the storage {storage} cannot be used: {error}")),
    }
}

/// What systems will and will not reach.
async fn network(findings: &mut Findings, platform: &ProxmoxPlatform, connect_url: &Url) {
    let port = connect_url.port_or_known_default().unwrap_or(443);
    let host = connect_url.host_str().unwrap_or_default();
    let addresses = lookup(connect_url, port).await;
    let v4: Vec<_> = addresses
        .iter()
        .filter_map(|address| match address {
            IpAddr::V4(address) => Some(*address),
            IpAddr::V6(_) => None,
        })
        .collect();
    let blocked = v4
        .iter()
        .find_map(|address| Some((address, platform.network.blocks(*address, port)?)));
    match blocked {
        _ if addresses.is_empty() => findings.error(format!(
            "systems could not connect to this service: the address of {host} cannot be found"
        )),
        _ if v4.is_empty() => findings.error(format!(
            "systems could not connect to this service: {host} has only IPv6 addresses, and \
             systems have none"
        )),
        Some((address, net)) => findings.error(format!(
            "systems could not connect to this service: {host} is {address}, which is in the \
             blocked network {net}; allow {address}/32 with port {port}"
        )),
        None => findings.ok(format!("systems may connect to {host}")),
    }
    let servers = match &platform.network.addressing {
        Addressing::Static(range) => &range.dns,
        Addressing::Dhcp => &platform.network.dns,
    };
    for server in servers {
        if let Some(net) = platform.network.blocks(*server, 53) {
            findings.warning(format!(
                "the DNS server {server} is in the blocked network {net}: systems reach port 53 \
                 there, and nothing else"
            ));
        }
    }
    if servers.is_empty() && !platform.network.blocked.is_empty() {
        findings.warning(
            "no DNS server is named: if the network's DHCP server gives out one in a blocked \
             network, it has to be named in dns of the network, or names will not resolve in \
             systems",
        );
    }
    match platform.api_reachable {
        Some(true) => findings.warning(REACHES_API),
        Some(false) => findings.ok("a system could not reach the Proxmox API"),
        None => {}
    }
}

/// The addresses of the URL's host, as this service sees them. None if they
/// cannot be found.
pub(in crate::platforms) async fn lookup(url: &Url, port: u16) -> Vec<IpAddr> {
    // A URL of another scheme than the web's keeps an address as a name.
    let name = match url.host() {
        Some(Host::Ipv4(address)) => return vec![address.into()],
        Some(Host::Ipv6(address)) => return vec![address.into()],
        Some(Host::Domain(name)) => name,
        None => return Vec::new(),
    };
    let found = tokio::time::timeout(LOOKUP_TIMEOUT, tokio::net::lookup_host((name, port))).await;
    match found {
        Ok(Ok(addresses)) => addresses.map(|address| address.ip()).collect(),
        _ => Vec::new(),
    }
}

/// The first of `items`, and how many more there are.
fn named(items: &[String]) -> String {
    let named = items[..items.len().min(MAX_NAMED)].join(", ");
    match items.len().checked_sub(MAX_NAMED) {
        None | Some(0) => named,
        Some(more) => format!("{named} and {more} more"),
    }
}
