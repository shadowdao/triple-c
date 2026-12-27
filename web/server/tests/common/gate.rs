//! What stands between the service and a real Proxmox in live tests: it lets
//! through only what the test may do there. Everything that it lets through is
//! on a list here, with each parameter and what that may be: see
//! [`Rules::check`]. It reads a call, and sends one of its own that says what it
//! has read, so nothing that Proxmox could read in another way gets there.
//!
//! It also puts the real API token in: the service has only a false one, so
//! the real one is in no database and no log.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::Ipv4Addr;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::ext::ReasonPhrase;
use ipnet::{IpNet, Ipv4Net};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use triple_c_web::proxmox::{BridgeName, NodeName, StorageId, Upid};
use url::Url;

use super::https::Https;
use super::journal::{Entry, Journal};

/// The file with [`Rules`], beside the API token. What is in it is about
/// somebody's own network, and so not in this repository.
pub const RULES: &str = "live-rules.json";
/// Whatever the file says: how many VMs a run may make in all, which is stricter
/// than at a time, and how many VMIDs and addresses can be for tests.
pub const MOST_VMS: usize = 2;
const MOST_VMIDS: u32 = 100;
const MOST_ADDRESSES: usize = 100;

/// What a run may do. Everything must be there.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub node: String,
    pub pool: String,
    /// The VMIDs for tests.
    pub vmid_first: u32,
    pub vmid_last: u32,
    /// Guests that are not even looked at. There must be some: whoever has a
    /// Proxmox has something on it that matters.
    pub forbidden_vmids: BTreeSet<u32>,
    #[serde(deserialize_with = "network")]
    pub network: Ipv4Net,
    /// Also the VMs' DNS server.
    pub gateway: Ipv4Addr,
    /// Those that VMs may have.
    pub addresses: BTreeSet<Ipv4Addr>,
    /// Those that others have.
    pub forbidden_addresses: BTreeSet<Ipv4Addr>,
    /// How many VMs a run may make in all.
    pub most_vms: usize,
    pub template_vmid: u32,
    /// Where the disks of the VMs go.
    pub storage: String,
    /// The network that the VMs are in, and no other.
    pub bridge: String,
}

fn network<'de, D: Deserializer<'de>>(from: D) -> Result<Ipv4Net, D::Error> {
    let text = String::deserialize(from)?;
    text.parse().map_err(serde::de::Error::custom)
}

impl Rules {
    /// Nothing was asked of Proxmox before. No error quotes the file.
    pub fn read(text: &str) -> Result<Rules, String> {
        let rules: Rules = serde_json::from_str(text)
            .map_err(|_| format!("{RULES} is not complete, or has something unknown"))?;
        match rules.contradiction() {
            Some(why) => Err(format!("{RULES}: {why}")),
            None => Ok(rules),
        }
    }

    fn contradiction(&self) -> Option<&'static str> {
        let vmids = self.vmids();
        let is_host = |address: &Ipv4Addr| {
            let network = &self.network;
            network.contains(address)
                && ![network.network(), network.broadcast(), self.gateway].contains(address)
        };
        let is_name = |name: &str| NodeName::new(name).is_ok();
        let rules = [
            (is_name(&self.node), "the node has no good name"),
            (is_name(&self.pool), "the pool has no good name"),
            (
                StorageId::new(&*self.storage).is_ok(),
                "the storage has no good name",
            ),
            (
                BridgeName::new(&*self.bridge).is_ok(),
                "the bridge has no good name",
            ),
            (
                self.vmid_first >= 100 && self.vmid_first <= self.vmid_last,
                "the range of VMIDs makes no sense",
            ),
            (
                self.vmid_last.saturating_sub(self.vmid_first) < MOST_VMIDS,
                "the range has more VMIDs than tests may have",
            ),
            (!self.forbidden_vmids.is_empty(), "no VMID is forbidden"),
            (
                !self.forbidden_vmids.iter().any(|v| vmids.contains(v)),
                "a forbidden VMID is in the range",
            ),
            (
                !vmids.contains(&self.template_vmid),
                "the template is in the range",
            ),
            (
                !self.forbidden_vmids.contains(&self.template_vmid),
                "the template is forbidden",
            ),
            (
                self.network.contains(&self.gateway),
                "the gateway is not in the network",
            ),
            (!self.addresses.is_empty(), "there is no address for VMs"),
            (
                self.addresses.len() <= MOST_ADDRESSES,
                "there are more addresses than tests may have",
            ),
            (
                !self.forbidden_addresses.is_empty(),
                "no address is forbidden",
            ),
            (
                self.addresses.is_disjoint(&self.forbidden_addresses),
                "an address is both allowed and forbidden",
            ),
            (
                self.addresses.iter().all(is_host),
                "an address is not one for a VM in the network",
            ),
            (
                (1..=MOST_VMS).contains(&self.most_vms),
                "that is not a number of VMs that tests may have",
            ),
        ];
        let broken = rules.into_iter().find(|(is_kept, _)| !is_kept);
        broken.map(|(_, why)| why)
    }

    pub fn vmids(&self) -> RangeInclusive<u32> {
        self.vmid_first..=self.vmid_last
    }

    /// The address that a VM may have, with the network's prefix and gateway.
    fn is_given_config(&self, config: &str) -> bool {
        let address = config
            .strip_prefix("ip=")
            .and_then(|rest| rest.split_once('/'));
        address.is_some_and(|(address, _)| {
            let (prefix, gateway) = (self.network.prefix_len(), self.gateway);
            self.is_given(address) && config == format!("ip={address}/{prefix},gw={gateway}")
        })
    }

    fn is_given(&self, address: &str) -> bool {
        let given = address.parse::<Ipv4Addr>();
        given.is_ok_and(|given| self.addresses.contains(&given) && given.to_string() == address)
    }

    /// A card in the network that was given, behind the firewall, and in no VLAN.
    fn is_given_card(&self, card: &str) -> bool {
        let parts: Vec<&str> = card.split(',').collect();
        let bridge = format!("bridge={}", self.bridge);
        let is_mac = |mac: &str| {
            let bytes: Vec<&str> = mac.split(':').collect();
            bytes.len() == 6 && bytes.iter().all(|byte| byte.len() == 2 && is_hex(byte))
        };
        parts.len() == 3
            && parts.contains(&&*bridge)
            && parts.contains(&"firewall=1")
            && parts
                .iter()
                .any(|part| part.strip_prefix("virtio=").is_some_and(is_mac))
    }

    /// `volume` is the storage's, and one that Proxmox made for `vmid`.
    fn is_volume_of(&self, volume: &str, vmid: u32) -> bool {
        let name = volume.strip_prefix(&format!("{}:", self.storage));
        // A linked clone is named after what it was cloned from.
        let name = name.map(|name| match name.split_once('/') {
            Some((base, own)) if self.is_base(base) => own,
            _ => name,
        });
        let number = name.and_then(|name| name.strip_prefix(&format!("vm-{vmid}-disk-")));
        number.is_some_and(is_number)
    }

    /// The name of a disk of the template.
    fn is_base(&self, name: &str) -> bool {
        let number = name.strip_prefix(&format!("base-{}-disk-", self.template_vmid));
        number.is_some_and(is_number)
    }

    /// The OS disk: a copy of the template's, or one that the VM has already.
    fn is_os_disk(&self, disk: &str, vmid: u32) -> bool {
        let Some((volume, options)) = with_options(disk) else {
            return false;
        };
        let copied = options
            .first()
            .and_then(|first| first.strip_prefix("import-from="));
        match copied {
            Some(source) => {
                let source = source.strip_prefix(&format!("{}:", self.storage));
                volume == format!("{}:0", self.storage)
                    && source.is_some_and(|name| self.is_base(name))
                    && are_plain(&options[1..])
            }
            None => self.is_volume_of(volume, vmid) && are_plain(&options),
        }
    }

    /// The data disk: a new one, and no larger than a test needs.
    fn is_data_disk(&self, disk: &str) -> bool {
        with_options(disk).is_some_and(|(volume, options)| {
            let gib = volume.strip_prefix(&format!("{}:", self.storage));
            gib.is_some_and(|gib| is_number_to(gib, MOST_GIB)) && are_plain(&options)
        })
    }

    /// Whether a VM with this configuration, in which every pending change is
    /// made, may run: it has the network that was given, only volumes of its own,
    /// and no setting that is not known here.
    fn may_start(&self, config: &Value, vmid: u32) -> Result<(), String> {
        // What the template has and a system keeps. None of it reaches the host or
        // another guest.
        const PLAIN: [&str; 18] = [
            "agent",
            "boot",
            "ciupgrade",
            "cores",
            "cpu",
            "description",
            "digest",
            "machine",
            "memory",
            "meta",
            "name",
            "ostype",
            "protection",
            "scsihw",
            "smbios1",
            "tags",
            "vga",
            "vmgenid",
        ];
        let settings = config.as_object().ok_or("it has no configuration")?;
        for (name, value) in settings {
            let value = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                _ => return Err(format!("its {name} is odd")),
            };
            let volume = value.split(',').next().unwrap_or_default();
            let is_good = match name.as_str() {
                "ipconfig0" => self.is_given_config(&value),
                "net0" => self.is_given_card(&value),
                "nameserver" => value == self.gateway.to_string(),
                "onboot" => value == "0",
                // The snapshot that it comes from.
                "parent" => is_snapshot(&value),
                "serial0" => value == "socket",
                "scsi0" | "scsi1" => self.is_volume_of(volume, vmid),
                "ide2" => {
                    let own = format!("{}:vm-{vmid}-cloudinit", self.storage);
                    volume == own && value.split(',').any(|option| option == "media=cdrom")
                }
                name if name.strip_prefix("unused").is_some_and(is_number) => {
                    self.is_volume_of(&value, vmid)
                }
                name => PLAIN.contains(&name),
            };
            if !is_good {
                return Err(format!("its {name} is not as it may be"));
            }
        }
        let needed = ["ipconfig0", "net0", "scsi0", "scsi1"];
        match needed.iter().find(|name| !settings.contains_key(**name)) {
            Some(name) => Err(format!("it has no {name}")),
            None => Ok(()),
        }
    }

    /// **The list.** A call that is not on it is refused, and so is one with a
    /// parameter that is not, or that has another value. The error says why.
    fn check(&self, made: &Made, call: &Asked) -> Result<Effect, String> {
        let path: Vec<&str> = call.path.iter().map(String::as_str).collect();
        let vmid = |text: &str| text.parse::<u32>().ok().filter(|v| v.to_string() == text);
        let is_readable = |text: &str| {
            vmid(text).is_some_and(|v| self.vmids().contains(&v) || v == self.template_vmid)
        };
        let is = |expected: &'static str| move |value: &str| value == expected;
        let (node, method) = (&*self.node, call.method.as_str());
        let fine = |checked: Result<(), String>| checked.map(|()| Effect::None);
        match (method, path.as_slice()) {
            ("GET", ["version"] | ["cluster", "options"] | ["cluster", "sdn", "vnets"]) => {
                fine(call.only(&[]))
            }
            ("GET", ["access", "permissions"]) => {
                let is_path = |path: &str| path.starts_with('/') && is_plain(path, "/._-");
                fine(call.only(&[Rule::may("path", &is_path)]))
            }
            ("GET", ["cluster", "resources"]) => fine(call.only(&[Rule::must("type", &is("vm"))])),
            ("GET", ["cluster", "nextid"]) => {
                let is_for_tests =
                    |text: &str| vmid(text).is_some_and(|v| self.vmids().contains(&v));
                fine(call.only(&[Rule::must("vmid", &is_for_tests)]))
            }
            ("GET", ["nodes", on, "storage", storage, "status"])
                if *on == node && *storage == self.storage =>
            {
                fine(call.only(&[]))
            }
            ("GET", ["nodes", on, "network"]) if *on == node => {
                fine(call.only(&[Rule::must("type", &is("any_bridge"))]))
            }
            ("GET", ["nodes", on, "tasks"]) if *on == node => fine(call.only(&[
                Rule::must("source", &is("active")),
                Rule::must("limit", &is_number),
                Rule::must("vmid", &is_readable),
            ])),
            // Its name was looked at when the path was read.
            ("GET", ["nodes", on, "tasks", _, "status"]) if *on == node => fine(call.only(&[])),
            ("GET", ["nodes", on, "qemu", guest, rest @ ..])
                if *on == node && is_readable(guest) =>
            {
                match rest {
                    ["config"] => fine(call.only(&[Rule::may("current", &is("1"))])),
                    // Only of a VM for tests: the list of them, and what one of the
                    // service's has kept.
                    ["snapshot"] if vmid(guest) != Some(self.template_vmid) => fine(call.only(&[])),
                    ["snapshot", name, "config"]
                        if vmid(guest) != Some(self.template_vmid) && is_snapshot(name) =>
                    {
                        fine(call.only(&[]))
                    }
                    ["feature"] if vmid(guest) != Some(self.template_vmid) => {
                        fine(call.only(&[Rule::must("feature", &is("snapshot"))]))
                    }
                    ["status", "current"] | ["firewall", "options" | "rules" | "ipset"] => {
                        fine(call.only(&[]))
                    }
                    _ => Err(NOT_LISTED.into()),
                }
            }
            ("POST", ["nodes", on, "qemu", guest, "clone"])
                if *on == node && vmid(guest) == Some(self.template_vmid) =>
            {
                self.check_clone(made, call)
            }
            ("POST" | "PUT" | "DELETE", ["nodes", on, "qemu", guest, rest @ ..]) if *on == node => {
                let guest = vmid(guest).unwrap_or(0);
                match made.vms.get(&guest) {
                    Some(entry) if !made.gone.contains(&guest) => {
                        self.check_change(call, entry, rest)
                    }
                    _ => Err("this run has not made this VM, or it is gone".into()),
                }
            }
            _ => Err(NOT_LISTED.into()),
        }
    }

    fn check_clone(&self, made: &Made, call: &Asked) -> Result<Effect, String> {
        let entry = |description: &str| Entry::described(description);
        call.only(&[
            Rule::must("newid", &|new| {
                let new = new.parse().ok().filter(|v: &u32| v.to_string() == new);
                new.is_some_and(|new| self.vmids().contains(&new))
            }),
            Rule::must("name", &|name| is_plain(name, "-")),
            // It is what proves later that the VM is this run's.
            Rule::must("description", &|text| entry(text).is_some()),
            Rule::must("pool", &|pool| pool == self.pool),
            Rule::must("full", &|full| full == "0"),
        ])?;
        let new = call.parameters["newid"].parse().map_err(|_| NOT_LISTED)?;
        let entry = entry(&call.parameters["description"]).ok_or(NOT_LISTED)?;
        if !made.may_clone {
            return Err("this run makes no VMs".into());
        }
        if made.vms.contains_key(&new) {
            return Err("this run has made this VM already".into());
        }
        let most = self.most_vms.min(MOST_VMS);
        if made.vms.len() >= most {
            return Err(format!("this run has made {most} VMs already"));
        }
        Ok(Effect::Made(Entry { vmid: new, ..entry }))
    }

    /// A change to a VM that this run has made.
    fn check_change(&self, call: &Asked, vm: &Entry, rest: &[&str]) -> Result<Effect, String> {
        let is = |expected: &'static str| move |value: &str| value == expected;
        let flag = |value: &str| ["0", "1"].contains(&value);
        let is_unused = |slot: &str| slot.strip_prefix("unused").is_some_and(is_number);
        let fine =
            |checked: Result<(), String>| checked.map(|()| Effect::Change(vm.clone(), false));
        match (call.method.as_str(), rest) {
            ("POST", ["config"]) => fine(call.only(&[
                Rule::must("digest", &|digest| digest.len() == 40 && is_hex(digest)),
                Rule::may("tags", &|tags| tags == vm.tags()),
                Rule::may("cores", &|cores| is_number_to(cores, MOST_CORES)),
                Rule::may("memory", &|mib| is_number_to(mib, MOST_MIB)),
                Rule::may("net0", &|card| self.is_given_card(card)),
                Rule::may("ipconfig0", &|config| self.is_given_config(config)),
                Rule::may("nameserver", &|server| server == self.gateway.to_string()),
                Rule::may("onboot", &is("0")),
                Rule::may("protection", &flag),
                Rule::may("scsi0", &|disk| self.is_os_disk(disk, vm.vmid)),
                Rule::may("scsi1", &|disk| self.is_data_disk(disk)),
                Rule::may("delete", &is_unused),
                Rule::may("revert", &|slot| slot == "scsi0" || is_unused(slot)),
            ])),
            ("POST", ["status", "start"]) => {
                call.only(&[]).map(|()| Effect::Change(vm.clone(), true))
            }
            ("POST", ["status", "stop"] | ["agent", "ping"]) => fine(call.only(&[])),
            ("POST", ["status", "shutdown"]) => {
                fine(call.only(&[Rule::must("timeout", &|time| is_number_to(time, 600))]))
            }
            ("POST", ["agent", "file-write"]) => fine(call.only(&[
                Rule::must("file", &is("/run/triple-c/enrol/enrol.json")),
                Rule::must("content", &|_| true),
                Rule::must("encode", &is("1")),
            ])),
            // Never with memory, and never started by Proxmox itself.
            ("POST", ["snapshot"]) => fine(call.only(&[
                Rule::must("snapname", &is_snapshot),
                Rule::must("vmstate", &is("0")),
                Rule::must("description", &|text| is_plain(text, " .-")),
            ])),
            ("POST", ["snapshot", name, "rollback"]) if is_snapshot(name) => fine(call.only(&[])),
            // What `force` needs besides is asked of Proxmox: see `look_first`.
            ("DELETE", ["snapshot", name]) if is_snapshot(name) => {
                fine(call.only(&[Rule::may("force", &is("1"))]))
            }
            // Proxmox refuses it with a body, so these are in the URL.
            ("DELETE", []) => fine(call.only(&[
                Rule::must("purge", &is("1")),
                Rule::must("destroy-unreferenced-disks", &is("0")),
            ])),
            ("PUT", ["firewall", "options"]) => {
                let is_policy = |policy: &str| ["ACCEPT", "DROP"].contains(&policy);
                fine(call.only(&[
                    Rule::must("enable", &is("1")),
                    Rule::must("policy_in", &is("DROP")),
                    Rule::must("policy_out", &is_policy),
                    Rule::must("macfilter", &is("1")),
                    Rule::must("ipfilter", &is("1")),
                    Rule::must("dhcp", &is("0")),
                    Rule::must("ndp", &is("0")),
                    Rule::must("radv", &is("0")),
                    Rule::must("digest", &is_hex),
                ]))
            }
            ("DELETE", ["firewall", "rules", "0"]) => {
                fine(call.only(&[Rule::must("digest", &is_hex)]))
            }
            ("POST", ["firewall", "rules"]) => fine(call.only(&[
                Rule::must("type", &is("out")),
                Rule::must("action", &|action| ["ACCEPT", "DROP"].contains(&action)),
                Rule::must("enable", &is("1")),
                Rule::must("dest", &|dest| {
                    dest.parse::<IpNet>().is_ok() || dest.parse::<Ipv4Addr>().is_ok()
                }),
                Rule::may("proto", &|name| ["tcp", "udp"].contains(&name)),
                Rule::may("dport", &|port| is_number_to(port, 65535)),
            ])),
            ("DELETE", ["firewall", "ipset", "ipfilter-net0"]) => {
                fine(call.only(&[Rule::must("force", &is("1"))]))
            }
            ("POST", ["firewall", "ipset"]) => {
                fine(call.only(&[Rule::must("name", &is("ipfilter-net0"))]))
            }
            ("POST", ["firewall", "ipset", "ipfilter-net0"]) => {
                fine(call.only(&[Rule::must("cidr", &|address| self.is_given(address))]))
            }
            _ => Err(NOT_LISTED.into()),
        }
    }
}

/// The volume in a slot of this configuration.
fn volume_in(config: &Value, slot: &str) -> Option<String> {
    let volume = config[slot].as_str()?.split(',').next()?;
    Some(volume.into())
}

/// Without the name of what a linked clone was cloned from: Proxmox takes a
/// volume with it and without it, for the same one.
fn bare(volume: &str) -> String {
    match volume.split_once(':') {
        Some((storage, name)) => {
            let own = name.rsplit('/').next().unwrap_or(name);
            format!("{storage}:{own}")
        }
        None => volume.into(),
    }
}

/// Whether the call leaves alone a data disk that the VM has already. A change to
/// any setting and a start make all that is pending, so the disk has to be in its
/// slot then, and `config` is what the VM has once that is made. Only destroying
/// the whole VM, which is for the end of a test, takes the disk too.
fn keeps_data(config: &Value, data: &str, is_start: bool, call: &Asked) -> Result<(), String> {
    let form = &call.parameters;
    if form.contains_key("scsi1") {
        return Err("it has a data disk already".into());
    }
    let is_config = call.path.last().is_some_and(|last| last == "config");
    if !is_start && !is_config {
        return Ok(());
    }
    let is_data = |volume: &str| bare(volume) == bare(data);
    if !volume_in(config, "scsi1").is_some_and(|volume| is_data(&volume)) {
        return Err("its data disk is not in its slot".into());
    }
    let os = form.get("scsi0").and_then(|disk| disk.split(',').next());
    let dropped = form.get("delete").and_then(|slot| volume_in(config, slot));
    match os.is_some_and(is_data) || dropped.is_some_and(|volume| is_data(&volume)) {
        true => Err("that is its data disk".into()),
        false => Ok(()),
    }
}

const NOT_LISTED: &str = "not among what tests may do";
/// The largest VM that a test needs.
const MOST_CORES: u32 = 4;
const MOST_MIB: u32 = 8192;
const MOST_GIB: u32 = 20;

fn is_number(text: &str) -> bool {
    text.len() <= 9 && !text.is_empty() && text.chars().all(|c| c.is_ascii_digit())
}

fn is_number_to(text: &str, most: u32) -> bool {
    is_number(text) && text.parse().is_ok_and(|n: u32| (1..=most).contains(&n))
}

fn is_hex(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// What the service calls a snapshot, and nobody else.
fn is_snapshot(name: &str) -> bool {
    let id = name.strip_prefix("tcw").unwrap_or_default();
    let is_digit = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
    id.len() == 32 && id.chars().all(is_digit)
}

/// Letters, digits and `others`, without two dots in a row.
fn is_plain(text: &str, others: &str) -> bool {
    let is_good = |c: char| c.is_ascii_alphanumeric() || others.contains(c);
    !text.is_empty() && text.chars().all(is_good) && !text.contains("..")
}

fn with_options(disk: &str) -> Option<(&str, Vec<&str>)> {
    let mut parts = disk.split(',');
    Some((parts.next()?, parts.collect()))
}

/// How a disk is attached, and nothing that names another.
fn are_plain(options: &[&str]) -> bool {
    options.iter().all(|option| {
        let known = ["aio", "cache", "discard", "iothread", "ssd"];
        option
            .split_once('=')
            .is_some_and(|(name, value)| known.contains(&name) && is_plain(value, "_"))
    })
}

/// A parameter that a call may have, and what it may be.
struct Rule<'a> {
    name: &'static str,
    is_needed: bool,
    is_good: &'a dyn Fn(&str) -> bool,
}

impl<'a> Rule<'a> {
    fn must(name: &'static str, is_good: &'a dyn Fn(&str) -> bool) -> Rule<'a> {
        let is_needed = true;
        Rule {
            name,
            is_needed,
            is_good,
        }
    }

    fn may(name: &'static str, is_good: &'a dyn Fn(&str) -> bool) -> Rule<'a> {
        let is_needed = false;
        Rule {
            name,
            is_needed,
            is_good,
        }
    }
}

/// A call as the gate has understood it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    method: Method,
    /// Without `/api2/json`, and decoded.
    path: Vec<String>,
    parameters: BTreeMap<String, String>,
}

impl Asked {
    /// The parameters are in the URL, or in the body of a POST or PUT, and never
    /// in both.
    fn read(method: &Method, url: &Url, headers: &HeaderMap, body: &[u8]) -> Result<Asked, String> {
        let has_body = [Method::POST, Method::PUT].contains(method);
        if !has_body && ![Method::GET, Method::DELETE].contains(method) {
            return Err("an odd method".into());
        }
        let query = url.query().unwrap_or_default();
        let form = match (has_body, query.is_empty(), body.is_empty()) {
            (true, true, _) => std::str::from_utf8(body).map_err(|_| "an odd body")?,
            (false, _, true) => query,
            _ => return Err("parameters where they do not belong".into()),
        };
        let kind = headers.get(header::CONTENT_TYPE);
        if !body.is_empty() && kind.is_none_or(|kind| kind != FORM) {
            return Err("a body that is no form".into());
        }
        Ok(Asked {
            method: method.clone(),
            path: read_path(method, url.path())?,
            parameters: read_form(form)?,
        })
    }

    /// The request that says this and nothing else.
    fn request(&self, http: &reqwest::Client, to: &Url) -> Result<reqwest::Request, String> {
        let mut url = to.clone();
        url.path_segments_mut()
            .map_err(|()| "an odd URL")?
            .clear()
            .extend(["api2", "json"])
            .extend(&self.path);
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.extend_pairs(&self.parameters);
        let form = form.finish();
        let mut request = http.request(self.method.clone(), url.clone());
        if [Method::POST, Method::PUT].contains(&self.method) {
            request = request.header(header::CONTENT_TYPE, FORM).body(form);
        } else if !form.is_empty() {
            url.set_query(Some(&form));
            request = http.request(self.method.clone(), url);
        }
        request.build().map_err(|_| "it cannot be sent".into())
    }

    /// Whether every parameter is one of `rules` and as that says, and all that
    /// are needed are there. The error quotes no value.
    fn only(&self, rules: &[Rule]) -> Result<(), String> {
        for (name, value) in &self.parameters {
            match rules.iter().find(|rule| rule.name == name) {
                Some(rule) if (rule.is_good)(value) => {}
                Some(rule) => return Err(format!("{} is not as it may be", rule.name)),
                None => return Err("a parameter that is not listed".into()),
            }
        }
        let is_missing = |rule: &&Rule| rule.is_needed && !self.parameters.contains_key(rule.name);
        match rules.iter().find(is_missing) {
            Some(rule) => Err(format!("{} is missing", rule.name)),
            None => Ok(()),
        }
    }
}

const FORM: &str = "application/x-www-form-urlencoded";

/// Only the name of a task may be encoded, and only where its state is asked.
fn read_path(method: &Method, path: &str) -> Result<Vec<String>, String> {
    let path = path.strip_prefix("/api2/json/").ok_or("another API")?;
    let mut parts: Vec<String> = path.split('/').map(Into::into).collect();
    let is_about_a_task = *method == Method::GET
        && matches!(
            parts.iter().map(|part| &**part).collect::<Vec<_>>()[..],
            ["nodes", _, "tasks", _, "status"]
        );
    for (at, part) in parts.iter_mut().enumerate() {
        if is_about_a_task && at == 3 {
            // As a form is decoded, but for these.
            if part.contains(['+', '=', '&']) {
                return Err("an odd name of a task".into());
            }
            let name = url::form_urlencoded::parse(part.as_bytes()).next();
            let (name, _) = name.ok_or("an odd path")?;
            let name = name.into_owned();
            if Upid::new(&*name).is_err() || !is_plain(&name, ":@!._-") {
                return Err("an odd name of a task".into());
            }
            *part = name;
        } else if !is_plain(part, "._-") || part == "." {
            return Err("an odd path".into());
        }
    }
    Ok(parts)
}

/// Proxmox also takes `;` between parameters, and the last of two with one name.
fn read_form(form: &str) -> Result<BTreeMap<String, String>, String> {
    let mut parameters = BTreeMap::new();
    if form.is_empty() {
        return Ok(parameters);
    }
    if !form.chars().all(|c| c.is_ascii_graphic() && c != ';') {
        return Err("an odd character in the parameters".into());
    }
    for pair in form.split('&') {
        if !pair.contains('=') {
            return Err("a parameter without a value".into());
        }
        let mut read = url::form_urlencoded::parse(pair.as_bytes()).into_owned();
        let (name, value) = read.next().ok_or("an odd parameter")?;
        if (name.clone() + &value).contains(|c: char| c.is_control() || c == '\u{FFFD}') {
            return Err("an odd character in the parameters".into());
        }
        if parameters.insert(name, value).is_some() {
            return Err("a parameter twice".into());
        }
    }
    Ok(parameters)
}

enum Effect {
    None,
    Made(Entry),
    /// Of a VM of this run. It is `true` for its start.
    Change(Entry, bool),
}

/// A VM's snapshot.
type Snap = (u32, String);

/// How a snapshot was asked for.
#[derive(Default)]
struct AskedFor {
    takings: u32,
    /// The task of the last one.
    task: Option<String>,
    is_deleted: bool,
}

/// What the gate does with a rollback, besides letting it through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meddle {
    /// The service gets no answer.
    LoseAnswer,
    /// Its task is stopped so long after Proxmox has named it, without another look: from
    /// the lock to the end are only one to three tenths of a second.
    Stop(Duration),
}

/// Whether this is the task of a rollback of this VM, which this token has begun: Proxmox
/// says all of that in its name.
pub fn is_rollback_of(task: &str, node: &str, vmid: u32, token: &str) -> bool {
    let user = token.split('=').next().unwrap_or_default();
    let parts: Vec<_> = task.split(':').collect();
    let vmid = vmid.to_string();
    let is_so =
        |of: &[&str]| of[..2] == ["UPID", node] && of[5..] == ["qmrollback", &vmid, user, ""];
    !user.is_empty() && parts.len() == 9 && is_so(&parts)
}

/// A rollback that was let through, as the gate has seen it: how long after the call.
#[derive(Debug, Clone, Default)]
pub struct Rollback {
    /// `None` also if the lock was gone before anybody looked.
    pub locked: Option<Duration>,
    /// When Proxmox had answered that. It may have been too late.
    pub stopped: Option<Duration>,
    pub ended: Option<(Duration, String)>,
}

struct Made {
    may_clone: bool,
    meddle: Option<Meddle>,
    rollbacks: Vec<Rollback>,
    /// How many starts were let through.
    starts: usize,
    /// The VMs of this run, or of the one that it cleans up after.
    vms: BTreeMap<u32, Entry>,
    /// Those that were seen to be gone. Somebody else may have the VMID.
    gone: BTreeSet<u32>,
    /// The data disk that each VM was first seen with. It never gets another, and
    /// that one is destroyed only with its VM.
    data: BTreeMap<u32, String>,
    /// The snapshots of which Proxmox said that they were never complete, each with its
    /// VM.
    never_complete: BTreeSet<Snap>,
    /// What this gate has let through for a snapshot.
    asked: BTreeMap<Snap, AskedFor>,
    journal: Journal,
    /// What was not let through, and why.
    refused: Vec<String>,
}

impl Made {
    fn save(&self) -> Result<(), String> {
        let there = self.vms.values();
        let there = there.filter(|vm| !self.gone.contains(&vm.vmid));
        self.journal.save(there.cloned().collect())
    }
}

/// The Proxmox behind the gate.
pub struct Behind {
    /// `https`, or nothing is sent.
    pub url: Url,
    pub ca: String,
    /// The API token: never shown.
    pub token: String,
}

#[derive(Clone)]
pub struct Gate {
    /// Where the service finds Proxmox.
    pub url: Url,
    pub ca: String,
    pub rules: Rules,
    /// How long after a clone that got no clear answer its VM may still appear.
    pub unclear_for: Duration,
    made: Arc<Mutex<Made>>,
    http: reqwest::Client,
    to: Arc<Behind>,
}

impl Gate {
    /// For a run that makes VMs, which it writes in `journal`.
    pub async fn open(rules: Rules, to: Behind, journal: Journal) -> Gate {
        assert!(journal.is_empty(), "there are VMs of an earlier run");
        Gate::start(rules, to, journal, true).await
    }

    /// For cleaning up what `journal` names. No VM is made.
    pub async fn reopen(rules: Rules, to: Behind, journal: Journal) -> Gate {
        Gate::start(rules, to, journal, false).await
    }

    async fn start(rules: Rules, to: Behind, journal: Journal, may_clone: bool) -> Gate {
        let ca = reqwest::Certificate::from_pem_bundle(to.ca.as_bytes()).expect("no CA");
        let http = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(ca)
            .build()
            .unwrap();
        let https = Https::listen().await;
        let vms = journal.vms.iter().map(|vm| (vm.vmid, vm.clone())).collect();
        let gate = Gate {
            url: https.url.clone(),
            ca: https.ca.clone(),
            rules,
            unclear_for: Duration::from_secs(60),
            made: Arc::new(Mutex::new(Made {
                may_clone,
                meddle: None,
                rollbacks: Vec::new(),
                starts: 0,
                vms,
                gone: BTreeSet::new(),
                data: BTreeMap::new(),
                never_complete: BTreeSet::new(),
                asked: BTreeMap::new(),
                journal,
                refused: Vec::new(),
            })),
            http,
            to: Arc::new(to),
        };
        let serving = gate.clone();
        https.serve(
            || false,
            move |request| {
                let gate = serving.clone();
                async move { gate.pass(request).await }
            },
        );
        gate
    }

    /// Lets another run have the rules.
    pub fn close(&self) {
        self.made.lock().unwrap().journal.close();
    }

    /// The VMs that this run has made, or perhaps has, also those that are gone.
    pub fn made(&self) -> Vec<Entry> {
        self.made.lock().unwrap().vms.values().cloned().collect()
    }

    /// For the next rollback.
    pub fn meddle(&self, how: Meddle) {
        self.made.lock().unwrap().meddle = Some(how);
    }

    /// All that were let through, in order.
    pub fn rollbacks(&self) -> Vec<Rollback> {
        self.made.lock().unwrap().rollbacks.clone()
    }

    pub fn starts(&self) -> usize {
        self.made.lock().unwrap().starts
    }

    /// Stops a rollback. A token may stop the tasks that it has begun (`stop_task` in
    /// `API2/Tasks.pm`). It is a call of the gate's own, so nobody can ask for another task
    /// to be stopped.
    pub async fn stop(self, at: usize, vmid: u32, task: String, begun: Instant, wait: Duration) {
        let node = &self.rules.node;
        if !is_rollback_of(&task, node, vmid, &self.to.token) {
            return eprintln!("not stopped: it is not the task of this rollback");
        }
        let url = format!("/api2/json/nodes/{node}/tasks/{task}");
        let stop = self.http.delete(self.to.url.join(&url).unwrap());
        let stop = stop.header(header::AUTHORIZATION, self.token());
        tokio::time::sleep(wait).await;
        match stop.send().await {
            Ok(answer) if answer.status().is_success() => {
                self.made.lock().unwrap().rollbacks[at].stopped = Some(begun.elapsed());
            }
            Ok(answer) => eprintln!("stopping a task: {}", answer.status()),
            Err(_) => eprintln!("stopping a task: no answer"),
        }
    }

    /// Looks at a rollback until it ends.
    async fn follow(self, at: usize, vmid: u32, task: String, begun: Instant) {
        let note = |what: &dyn Fn(&mut Rollback)| {
            what(&mut self.made.lock().unwrap().rollbacks[at]);
        };
        let path = format!("nodes/{}/tasks/{task}", self.rules.node);
        let (mut is_locked, start) = (false, Instant::now());
        while start.elapsed() < Duration::from_secs(60 * 60) {
            if !is_locked {
                let config = self.config(vmid).await.unwrap_or_default();
                is_locked = config["lock"] == "rollback";
                if is_locked {
                    note(&|one| one.locked = Some(begun.elapsed()));
                }
            }
            if let Ok((_, bytes)) = self.ask(&format!("{path}/status")).await {
                let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                if answer["data"]["status"] == "stopped" {
                    let how = answer["data"]["exitstatus"].as_str().unwrap_or_default();
                    note(&|one| one.ended = Some((begun.elapsed(), how.to_owned())));
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub fn refused(&self) -> Vec<String> {
        self.made.lock().unwrap().refused.clone()
    }

    /// The configuration as Proxmox gives it, with what is pending: of the
    /// template, or one of ours.
    pub async fn config(&self, vmid: u32) -> io::Result<Value> {
        let path = format!("nodes/{}/qemu/{vmid}/config", self.rules.node);
        let (status, bytes) = self.ask(&path).await?;
        if !status.is_success() {
            return Err(io::Error::other("no configuration"));
        }
        let answer: Value = serde_json::from_slice(&bytes)?;
        Ok(answer["data"].clone())
    }

    /// Asks Proxmox whether the VM is gone, and only then forgets that there is
    /// something to clean up. A clone whose answer was not clear may still come.
    pub async fn gone(&self, vmid: u32) -> Result<(), String> {
        let vm = self.made.lock().unwrap().vms.get(&vmid).cloned();
        let vm = vm.ok_or("this run has not made it")?;
        if !vm.is_answered {
            let age = (chrono::Utc::now() - vm.sent).to_std().unwrap_or_default();
            tokio::time::sleep(self.unclear_for.saturating_sub(age)).await;
        }
        let path = format!("cluster/nextid?vmid={vmid}");
        let (status, bytes) = self.ask(&path).await.map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&bytes);
        // The second is said only of a VMID that no guest has.
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let is_free = match &answer["data"] {
            Value::String(free) => *free == vmid.to_string(),
            Value::Number(free) => free.as_u64() == Some(vmid.into()),
            _ => false,
        };
        let is_gone = (status.is_success() && is_free)
            || (status == StatusCode::BAD_REQUEST && said.contains("was used before"));
        if !is_gone {
            return Err("Proxmox still has a guest with this VMID".into());
        }
        let mut made = self.made.lock().unwrap();
        made.gone.insert(vmid);
        made.save()
    }

    /// A question of the gate's own.
    async fn ask(&self, path: &str) -> io::Result<(StatusCode, Vec<u8>)> {
        let url = self.to.url.join(&format!("/api2/json/{path}"));
        let request = self.http.get(url.map_err(io::Error::other)?);
        let request = request.header(header::AUTHORIZATION, self.token());
        let answer = request.send().await.map_err(io::Error::other)?;
        let status = answer.status();
        let bytes = answer.bytes().await.map_err(io::Error::other)?;
        Ok((status, bytes.into()))
    }

    fn token(&self) -> HeaderValue {
        let token = format!("PVEAPIToken={}", self.to.token);
        let mut token = HeaderValue::from_str(&token).expect("the token cannot be sent");
        token.set_sensitive(true);
        token
    }

    async fn pass(&self, request: Request<Incoming>) -> io::Result<Response<Body>> {
        let (head, body) = request.into_parts();
        let body = to_bytes(Body::new(body), 1 << 20).await;
        let body = body.map_err(io::Error::other)?;
        let said = format!("{} {}", head.method, head.uri.path());
        let (effect, taken, mut request) = match self.admit(&head, &body).await {
            Ok(admitted) => admitted,
            Err(why) => return Ok(self.refuse(&said, &why)),
        };
        let token = self.token();
        request.headers_mut().insert(header::AUTHORIZATION, token);
        let begun = Instant::now();
        let changed = match &effect {
            Effect::Change(vm, is_start) => {
                self.made.lock().unwrap().starts += usize::from(*is_start);
                Some(vm.vmid)
            }
            _ => None,
        };
        let answer = self.http.execute(request).await;
        let answer = answer.map_err(io::Error::other)?;
        let status = answer.status();
        let reason = answer.extensions().get::<ReasonPhrase>().cloned();
        let bytes = answer.bytes().await.map_err(io::Error::other)?;
        let shown = [reason.as_ref().map_or(&b""[..], |r| r.as_bytes()), &bytes].concat();
        let shown = String::from_utf8_lossy(&shown);
        if let Some(key) = taken {
            let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let task = answer["data"].as_str().map(str::to_owned);
            self.made.lock().unwrap().asked.entry(key).or_default().task = task;
        }
        if let Effect::Made(vm) = effect {
            let saved = self.settle(vm, status, &shown);
            saved.map_err(io::Error::other)?;
        }
        if let Some(vmid) = changed.filter(|_| said.ends_with("/rollback")) {
            let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let task = answer["data"]
                .as_str()
                .filter(|task| Upid::new(*task).is_ok());
            if let Some(task) = task {
                let (at, meddle) = {
                    let mut made = self.made.lock().unwrap();
                    made.rollbacks.push(Rollback::default());
                    (made.rollbacks.len() - 1, made.meddle.take())
                };
                if let Some(Meddle::Stop(wait)) = meddle {
                    tokio::spawn(self.clone().stop(at, vmid, task.into(), begun, wait));
                }
                tokio::spawn(self.clone().follow(at, vmid, task.into(), begun));
                if meddle == Some(Meddle::LoseAnswer) {
                    return Err(io::Error::other("the answer is lost"));
                }
            }
        }
        let secret = self.to.token.rsplit('=').next().unwrap();
        if shown.contains(secret) {
            return Err(io::Error::other("the answer holds the token"));
        }
        let mut response = Response::new(Body::from(bytes));
        *response.status_mut() = status;
        if let Some(reason) = reason {
            response.extensions_mut().insert(reason);
        }
        Ok(response)
    }

    /// What may be sent, and what that does. A VM is noted on disk before.
    async fn admit(
        &self,
        head: &axum::http::request::Parts,
        body: &[u8],
    ) -> Result<(Effect, Option<Snap>, reqwest::Request), String> {
        let sent = head.uri.path_and_query().ok_or("an odd path")?;
        let url = Url::parse(&format!("https://gate{sent}")).map_err(|_| "an odd URL")?;
        // It resolves dots, also encoded ones, and turns `\` around.
        if url.path() != sent.path() {
            return Err("an odd path".into());
        }
        let asked = Asked::read(&head.method, &url, &head.headers, body)?;
        let request = asked.request(&self.http, &self.to.url)?;
        // What goes out is read again as what came in was, and checked as that.
        let sent = request.body().and_then(|body| body.as_bytes());
        let to = request.url();
        let read = Asked::read(
            request.method(),
            to,
            request.headers(),
            sent.unwrap_or_default(),
        );
        if read? != asked || to.origin() != self.to.url.origin() {
            return Err("it would be sent otherwise".into());
        }
        let effect = {
            let mut made = self.made.lock().unwrap();
            let effect = self.rules.check(&made, &asked)?;
            // Before the call: its answer may be lost, and this process killed.
            if let Effect::Made(vm) = &effect {
                made.vms.insert(vm.vmid, vm.clone());
                if let Err(why) = made.save() {
                    made.vms.remove(&vm.vmid);
                    return Err(why);
                }
            }
            effect
        };
        let mut taken = None;
        if let Effect::Change(vm, is_start) = &effect {
            self.look_first(vm, *is_start, &asked).await?;
            taken = self.note_snapshot(vm.vmid, &asked);
        }
        Ok((effect, taken, request))
    }

    /// Before the call, as its answer may be lost. Gives the snapshot that is to be taken.
    fn note_snapshot(&self, vmid: u32, call: &Asked) -> Option<Snap> {
        let path: Vec<&str> = call.path.iter().map(String::as_str).collect();
        let all = &mut self.made.lock().unwrap().asked;
        match (call.method.as_str(), &path[..]) {
            ("POST", [_, _, _, _, "snapshot"]) => {
                let key = (vmid, call.parameters["snapname"].clone());
                let one = all.entry(key.clone()).or_default();
                (one.takings, one.task) = (one.takings + 1, None);
                Some(key)
            }
            ("DELETE", [_, _, _, _, "snapshot", name]) => {
                let one = all.entry((vmid, (*name).to_owned())).or_default();
                one.is_deleted = true;
                None
            }
            _ => None,
        }
    }

    /// What has to be seen of a VM before it is changed.
    async fn look_first(&self, vm: &Entry, is_start: bool, call: &Asked) -> Result<(), String> {
        // Somebody may have removed it, and have its VMID now.
        let config = self.config(vm.vmid).await.map_err(|e| e.to_string())?;
        let description = config["description"].as_str().unwrap_or_default();
        if description.trim_end() != vm.description() {
            return Err("nothing says that this VM is of a live test".into());
        }
        let data = {
            let mut made = self.made.lock().unwrap();
            if let Some(data) = volume_in(&config, "scsi1") {
                made.data.entry(vm.vmid).or_insert(data);
            }
            made.data.get(&vm.vmid).cloned()
        };
        if let Some(data) = data {
            keeps_data(&config, &data, is_start, call)?;
        }
        if let Some(slot) = call.parameters.get("delete") {
            // Whatever else is unused there may be somebody's.
            let volume = volume_in(&config, slot);
            if !volume.is_some_and(|volume| self.rules.is_volume_of(&volume, vm.vmid)) {
                return Err("what is in that slot was not made for this VM".into());
            }
        }
        if is_start {
            // On, it takes whatever it has.
            self.rules.may_start(&config, vm.vmid)?;
        }
        let path: Vec<&str> = call.path.iter().map(String::as_str).collect();
        match path[..] {
            [_, _, _, _, "snapshot", name] if call.parameters.contains_key("force") => {
                // Proxmox lists `prepare` also while it is still being taken, and that
                // needs the lock. So this is looked for before the list is read.
                if config.get("lock").is_some() {
                    return Err("the VM is locked, and the snapshot may become complete".into());
                }
                self.was_never_complete(vm.vmid, name).await
            }
            _ => Ok(()),
        }
    }

    /// With `force` Proxmox forgets a snapshot also if a disk still has it. That is
    /// right only for one of which Proxmox says now that it was never complete, or said
    /// so here before, and that is being deleted since. Or that was asked for just once,
    /// with a task that has failed, and that nobody has asked to delete: Proxmox was cut
    /// off while it tidied up. The VM has no lock.
    async fn was_never_complete(&self, vmid: u32, name: &str) -> Result<(), String> {
        // Before the list is read.
        let has_failed = self.has_failed_to_take(vmid, name).await?;
        let path = format!("nodes/{}/qemu/{vmid}/snapshot", self.rules.node);
        let (status, bytes) = self.ask(&path).await.map_err(|e| e.to_string())?;
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let mut listed = answer["data"].as_array().into_iter().flatten();
        let listed = listed.find(|one| one["name"] == name);
        let state = listed.and_then(|one| one["snapstate"].as_str());
        let key = (vmid, name.to_owned());
        let seen = &mut self.made.lock().unwrap().never_complete;
        let is_so = match state {
            Some("prepare") => {
                seen.insert(key);
                true
            }
            Some("delete") => {
                if has_failed {
                    seen.insert(key.clone());
                }
                seen.contains(&key)
            }
            _ => false,
        };
        match status.is_success() && is_so {
            true => Ok(()),
            false => Err("nothing says that this snapshot was never complete".into()),
        }
    }

    async fn has_failed_to_take(&self, vmid: u32, name: &str) -> Result<bool, String> {
        let task = {
            let made = self.made.lock().unwrap();
            let asked = made.asked.get(&(vmid, name.to_owned()));
            let asked = asked.filter(|one| one.takings == 1 && !one.is_deleted);
            asked.and_then(|one| one.task.clone())
        };
        let Some(task) = task else {
            return Ok(false);
        };
        let path = format!("nodes/{}/tasks/{task}/status", self.rules.node);
        let (status, bytes) = self.ask(&path).await.map_err(|e| e.to_string())?;
        let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let ended = &answer["data"];
        let is_bad = ended["exitstatus"]
            .as_str()
            .is_some_and(|how| how != "OK" && !how.starts_with("WARNINGS"));
        Ok(status.is_success() && ended["status"] == "stopped" && is_bad)
    }

    /// What the answer to a clone says of the VM. It counts as made unless
    /// Proxmox says for certain that somebody else has its VMID.
    fn settle(&self, vm: Entry, status: StatusCode, said: &str) -> Result<(), String> {
        let mut made = self.made.lock().unwrap();
        let exists = format!(
            "unable to create VM {}: config file already exists",
            vm.vmid
        );
        if status.is_success() {
            let vm = Entry {
                // Only Proxmox gives its task a name.
                is_answered: said.contains(r#""UPID:"#),
                ..vm
            };
            made.vms.insert(vm.vmid, vm);
        } else if status == StatusCode::INTERNAL_SERVER_ERROR && said.contains(&exists) {
            made.vms.remove(&vm.vmid);
        }
        made.save()
    }

    fn refuse(&self, said: &str, why: &str) -> Response<Body> {
        let said = format!("{said}: {why}");
        eprintln!("the gate refuses {said}");
        self.made.lock().unwrap().refused.push(said);
        let body = json!({ "data": null, "message": "refused by the test's gate\n" });
        let mut response = Response::new(Body::from(body.to_string()));
        *response.status_mut() = StatusCode::FORBIDDEN;
        response
    }
}
