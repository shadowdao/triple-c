//! What may be changed about a guest that is ours, and how Proxmox is told.

use std::net::Ipv4Addr;

use ipnet::IpNet;

use super::proof::{self, Owned};
use super::types::{BridgeName, Mac, StorageId, VmConfig, Vmid, VolumeId};

/// The slot of the OS disk, which is thrown away with every rebuild.
const OS: &str = "scsi0";
/// The slot of the data disk. Nothing here names it but [`Change::NewDataDisk`].
const DATA: &str = "scsi1";

/// One change to a VM's configuration. There is one for each thing that is
/// needed, and none that takes the name of a setting. One to a disk is refused
/// together with others, and while another to a disk is pending; one to the OS
/// disk also unless the VM is off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// This service's tags for the system that the VM was proven to be.
    Tags,
    Cores(u32),
    MemoryMib(u32),
    /// The first network card, always with Proxmox's firewall, and in the VLANs
    /// that it is in already.
    Net0 {
        mac: Mac,
        bridge: BridgeName,
    },
    IpConfig(IpConfig),
    NameServer(Vec<Ipv4Addr>),
    /// Whether it starts with its node.
    OnBoot(bool),
    /// Whether Proxmox refuses to destroy the VM and its volumes.
    Protection(bool),
    /// An empty data disk. Refused if there is one, or any volume that might
    /// have been one.
    NewDataDisk {
        storage: StorageId,
        gib: u32,
    },
    /// Replaces the OS disk by a copy of that of a template in the same pool:
    /// `template` is what that has as `scsi0`. Proxmox keeps the old one, as
    /// unused.
    OsFromTemplate {
        storage: StorageId,
        template: VolumeId,
    },
    /// Puts an unused volume back as the OS disk.
    OsVolume(VolumeId),
    /// Destroys an unused volume. Refused unless `slot` holds just that.
    DropUnused {
        slot: String,
        volume: VolumeId,
    },
    /// Takes back a change of the OS disk or of an unused volume that is
    /// pending. The disk that was to come is unused then.
    Revert(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpConfig {
    Dhcp,
    Static {
        address: Ipv4Addr,
        prefix: u8,
        gateway: Ipv4Addr,
    },
}

impl Change {
    fn is_about_a_disk(&self) -> bool {
        matches!(
            self,
            Change::NewDataDisk { .. }
                | Change::OsFromTemplate { .. }
                | Change::OsVolume(_)
                | Change::DropUnused { .. }
                | Change::Revert(_)
        )
    }

    /// Whether another OS disk may be there afterwards. Proxmox would pull the
    /// one of a running VM out.
    pub(super) fn is_about_the_os(&self) -> bool {
        match self {
            Change::OsFromTemplate { .. } | Change::OsVolume(_) => true,
            Change::Revert(slot) => slot == OS,
            _ => false,
        }
    }

    /// The template that `volume` would be copied from, by the volume's name.
    pub(super) fn template(volume: &VolumeId) -> Option<Vmid> {
        let name = volume.as_str().rsplit([':', '/']).next()?;
        let (vmid, _) = name.strip_prefix("base-")?.split_once('-')?;
        Vmid::new(vmid.parse().ok()?).ok()
    }
}

/// The parameters for `changes`, or why the VM, as it was read, is not fit for
/// them.
pub(super) fn parameters(
    owned: &Owned,
    changes: &[Change],
) -> Result<Vec<(&'static str, String)>, &'static str> {
    let config = owned.config();
    let mut parameters: Vec<(&'static str, String)> = Vec::new();
    if changes.iter().any(Change::is_about_a_disk) {
        // Proxmox makes several changes one by one, and may not get to the end.
        if changes.len() > 1 {
            return Err("a change to a disk has to be made by itself");
        }
        let is_revert = matches!(changes, [Change::Revert(_)]);
        if config.has_pending_disk() && !is_revert {
            return Err("one of its disks has a change that is still pending");
        }
    }
    for change in changes {
        let parameter = match change {
            Change::Tags => {
                let expected = owned.expected();
                let tags = proof::tags(expected.installation, expected.system);
                ("tags", tags.join(";"))
            }
            Change::Cores(cores) => ("cores", cores.to_string()),
            Change::MemoryMib(mib) => ("memory", mib.to_string()),
            Change::Net0 { mac, bridge } => {
                if config.has_odd_net0 {
                    return Err("its network card has settings that would be lost");
                }
                let mut card = format!("virtio={mac},bridge={bridge},firewall=1");
                let old = config.net0.as_ref();
                if let Some(tag) = old.and_then(|old| old.tag) {
                    card += &format!(",tag={tag}");
                }
                if let Some(trunks) = old.and_then(|old| old.trunks.as_ref()) {
                    card += &format!(",trunks={trunks}");
                }
                ("net0", card)
            }
            Change::IpConfig(IpConfig::Dhcp) => ("ipconfig0", "ip=dhcp".into()),
            Change::IpConfig(IpConfig::Static {
                address,
                prefix,
                gateway,
            }) => ("ipconfig0", format!("ip={address}/{prefix},gw={gateway}")),
            Change::NameServer(servers) => {
                let servers: Vec<String> = servers.iter().map(Ipv4Addr::to_string).collect();
                ("nameserver", servers.join(" "))
            }
            Change::OnBoot(on) => ("onboot", u8::from(*on).to_string()),
            Change::Protection(on) => ("protection", u8::from(*on).to_string()),
            Change::NewDataDisk { storage, gib } => {
                let is_there = config.disks.keys().any(|slot| is_slot(slot, DATA));
                if is_there || !config.unused.is_empty() {
                    return Err("it already has a data disk, or an unused one that may be it");
                }
                (DATA, format!("{storage}:{gib}{}", options(config)))
            }
            Change::OsFromTemplate { storage, template } => {
                let copied = format!("{storage}:0,import-from={template}{}", options(config));
                (OS, copied)
            }
            Change::OsVolume(volume) => {
                let is_unused = config.unused.values().any(|unused| unused == volume);
                if !is_unused || is_in_use(config, volume) {
                    return Err("the volume for its OS disk is not an unused one");
                }
                (OS, format!("{volume}{}", options(config)))
            }
            Change::DropUnused { slot, volume } => {
                if config.unused.get(slot) != Some(volume) || is_in_use(config, volume) {
                    return Err("the volume to destroy is not in the unused slot it should be in");
                }
                ("delete", slot.clone())
            }
            Change::Revert(slot) => {
                let may_be = slot == OS || slot.starts_with("unused");
                if !may_be || !config.pending.contains(slot) {
                    return Err("there is no pending change of that disk to take back");
                }
                ("revert", slot.clone())
            }
        };
        if parameters.iter().any(|(name, _)| *name == parameter.0) {
            return Err("two changes at once are about the same thing");
        }
        parameters.push(parameter);
    }
    Ok(parameters)
}

/// Whether `name` is `slot`, now or once a pending change is made.
fn is_slot(name: &str, slot: &str) -> bool {
    name.split(' ').next() == Some(slot)
}

fn is_in_use(config: &VmConfig, volume: &VolumeId) -> bool {
    let mut disks = config.disks.values();
    disks.any(|disk| disk.volume.as_ref() == Some(volume))
}

/// How the template's author wants disks to be attached, from the OS disk.
fn options(config: &VmConfig) -> String {
    let Some(disk) = config.disks.get(OS) else {
        return String::new();
    };
    let is_plain = |value: &str| value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    ["aio", "cache", "discard", "iothread", "ssd"]
        .into_iter()
        .filter_map(|name| Some((name, disk.options.get(name)?)))
        .filter(|(_, value)| is_plain(value))
        .map(|(name, value)| format!(",{name}={value}"))
        .collect()
}

/// A destination that stays open inside a blocked network, for TCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowed {
    pub net: IpNet,
    pub port: u16,
}

/// What a VM may send and receive. Nothing comes in. What goes out may go
/// anywhere but to `blocked` and by IPv6; port 53 of `dns` and what is
/// `allowed` come before that. Without an `address` DHCP is an exception to all
/// of this: see [`Firewall::options`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firewall {
    /// The only address the VM may send from. `None` if it asks a DHCP server,
    /// and may then use any.
    pub address: Option<Ipv4Addr>,
    /// `None` if nobody named them: port 53 is then no exception, and is reached
    /// where everything is.
    pub dns: Option<Vec<Ipv4Addr>>,
    pub allowed: Vec<Allowed>,
    pub blocked: Vec<IpNet>,
}

type Parameters = Vec<(&'static str, String)>;

impl Firewall {
    /// The options. Without `is_open` nothing goes out that no rule accepts.
    ///
    /// With `dhcp` Proxmox lets DHCP through before it looks at any rule: UDP
    /// from port 68 to port 67 of every IPv4 address, not only the DHCP
    /// server's and also in a blocked network, and DHCPv6 (546 to 547) although
    /// IPv6 is dropped; and the answers to both. A VM with an address of its own
    /// does not need it, and has it off.
    pub(super) fn options(&self, is_open: bool) -> Parameters {
        let flag = |on: bool| u8::from(on).to_string();
        vec![
            ("enable", flag(true)),
            ("policy_in", "DROP".into()),
            ("policy_out", if is_open { "ACCEPT" } else { "DROP" }.into()),
            ("macfilter", flag(true)),
            ("ipfilter", flag(self.address.is_some())),
            // On if it is not said.
            ("dhcp", flag(self.address.is_none())),
            ("ndp", flag(false)),
            ("radv", flag(false)),
        ]
    }

    /// The rules for what goes out. The first that fits counts.
    pub(super) fn rules(&self) -> Vec<Parameters> {
        let rule = |action: &str, dest: String, port: Option<(&str, u16)>| {
            let mut rule = vec![
                ("type", "out".to_owned()),
                ("action", action.to_owned()),
                ("enable", "1".to_owned()),
                ("dest", dest),
            ];
            if let Some((protocol, port)) = port {
                rule.push(("proto", protocol.to_owned()));
                rule.push(("dport", port.to_string()));
            }
            rule
        };
        let dns = self.dns.iter().flatten();
        let dns = dns
            .flat_map(|server| ["udp", "tcp"].map(|protocol| (server, protocol)))
            .map(|(server, protocol)| rule("ACCEPT", server.to_string(), Some((protocol, 53))));
        let allowed = self
            .allowed
            .iter()
            .map(|to| rule("ACCEPT", to.net.to_string(), Some(("tcp", to.port))));
        let blocked = self
            .blocked
            .iter()
            .map(|net| rule("DROP", net.to_string(), None));
        dns.chain(allowed)
            .chain(blocked)
            .chain([rule("DROP", "::/0".into(), None)])
            .collect()
    }
}
