//! How a platform's systems are on the network.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr};

use ipnet::{IpNet, Ipv4Net};
use serde::{Deserialize, Serialize};

use crate::proxmox::{Allowed, Firewall};

/// The networks that are private by standard: what a home or an office uses.
const BLOCKED: [&str; 5] = [
    "10.0.0.0/8",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "100.64.0.0/10",
    "169.254.0.0/16",
];
/// Of each kind. A VM's firewall is replaced rule by rule, in limited time.
const MAX_ENTRIES: usize = 20;
/// The most name servers a system uses.
const MAX_DNS: usize = 3;

/// As the API and the database write it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkFields {
    pub addressing: AddressingFields,
    /// Only with DHCP: a range has its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns: Vec<Ipv4Addr>,
    #[serde(default = "blocked")]
    pub blocked: Vec<String>,
    #[serde(default)]
    pub allowed: Vec<AllowedFields>,
}

fn blocked() -> Vec<String> {
    BLOCKED.map(String::from).into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AddressingFields {
    Word(Word),
    Static(StaticRange),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Word {
    Dhcp,
}

/// Addresses that the service gives out itself. Only the admin can know whether
/// others have them: another platform on the same network too, unless it is on
/// the same bridge at the same host, which is noticed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaticRange {
    pub first: Ipv4Addr,
    pub last: Ipv4Addr,
    pub prefix: u8,
    pub gateway: Ipv4Addr,
    pub dns: Vec<Ipv4Addr>,
    /// Addresses in between that others have.
    #[serde(default)]
    pub except: Vec<Ipv4Addr>,
}

impl StaticRange {
    /// Every address that a system may have, the lowest first.
    pub fn addresses(&self) -> impl Iterator<Item = Ipv4Addr> + '_ {
        (u32::from(self.first)..=u32::from(self.last))
            .map(Ipv4Addr::from)
            .filter(|address| !self.except.contains(address) && *address != self.gateway)
    }

    /// Whether a system with this address, which it may have from an older range,
    /// is in the network of the gateway.
    pub fn reaches(&self, address: Ipv4Addr) -> bool {
        let net = Ipv4Net::new(self.gateway, self.prefix);
        net.is_ok_and(|net| net.contains(&address)) && address != self.gateway
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedFields {
    pub net: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Addressing {
    /// The network's own DHCP server gives addresses.
    Dhcp,
    Static(StaticRange),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub addressing: Addressing,
    /// The DNS servers that the DHCP server gives out, if an admin named them.
    /// Without them nothing says which ones in a blocked network systems need.
    pub dns: Vec<Ipv4Addr>,
    /// Where systems cannot connect to.
    pub blocked: Vec<IpNet>,
    /// Where they can all the same, by TCP.
    pub allowed: Vec<Allowed>,
}

impl Network {
    /// The error says which field will not do, and does not quote it.
    pub fn new(fields: NetworkFields) -> Result<Network, &'static str> {
        let net = |text: &String| text.parse::<IpNet>().map(|net| net.trunc());
        let addressing = match fields.addressing {
            AddressingFields::Word(Word::Dhcp) => Addressing::Dhcp,
            AddressingFields::Static(range) => {
                check(&range)?;
                Addressing::Static(range)
            }
        };
        match &addressing {
            Addressing::Dhcp if fields.dns.len() > MAX_DNS => {
                return Err("dns must be at most three addresses");
            }
            Addressing::Static(_) if !fields.dns.is_empty() => {
                return Err("the dns of a range belongs into addressing");
            }
            _ => {}
        }
        if fields.blocked.len() > MAX_ENTRIES || fields.allowed.len() > MAX_ENTRIES {
            return Err("network has more than 20 blocked or 20 allowed networks");
        }
        let blocked: Result<_, _> = fields.blocked.iter().map(net).collect();
        let blocked = blocked.map_err(|_| "blocked must be networks such as 10.0.0.0/8")?;
        let allowed = fields.allowed.iter().map(|to| {
            let port = Some(to.port).filter(|port| *port != 0)?;
            let net = net(&to.net).ok()?;
            Some(Allowed { net, port })
        });
        let allowed: Option<_> = allowed.collect();
        Ok(Network {
            addressing,
            dns: fields.dns,
            blocked,
            allowed: allowed
                .ok_or("allowed must be networks with a port, such as 192.0.2.10/32 and 443")?,
        })
    }

    pub fn fields(&self) -> NetworkFields {
        NetworkFields {
            addressing: match &self.addressing {
                Addressing::Dhcp => AddressingFields::Word(Word::Dhcp),
                Addressing::Static(range) => AddressingFields::Static(range.clone()),
            },
            dns: self.dns.clone(),
            blocked: self.blocked.iter().map(IpNet::to_string).collect(),
            allowed: self
                .allowed
                .iter()
                .map(|to| AllowedFields {
                    net: to.net.to_string(),
                    port: to.port,
                })
                .collect(),
        }
    }

    /// Whether there is an address that both would give to a system.
    pub fn shares_addresses(&self, other: &Network) -> bool {
        match (&self.addressing, &other.addressing) {
            (Addressing::Static(ours), Addressing::Static(theirs)) => {
                let theirs: HashSet<Ipv4Addr> = theirs.addresses().collect();
                ours.addresses().any(|address| theirs.contains(&address))
            }
            _ => false,
        }
    }

    /// What a system may send that has `address`, which is `None` with DHCP.
    pub fn firewall(&self, address: Option<Ipv4Addr>) -> Firewall {
        Firewall {
            address,
            dns: match &self.addressing {
                Addressing::Dhcp if self.dns.is_empty() => None,
                Addressing::Dhcp => Some(self.dns.clone()),
                Addressing::Static(range) => Some(range.dns.clone()),
            },
            allowed: self.allowed.clone(),
            blocked: self.blocked.clone(),
        }
    }

    /// The blocked network that `address` is in, unless `port` there is
    /// allowed.
    pub fn blocks(&self, address: Ipv4Addr, port: u16) -> Option<IpNet> {
        let address = IpAddr::from(address);
        let is_allowed = |to: &Allowed| to.net.contains(&address) && to.port == port;
        if self.allowed.iter().any(is_allowed) {
            return None;
        }
        let mut blocked = self.blocked.iter();
        blocked.find(|net| net.contains(&address)).copied()
    }
}

fn check(range: &StaticRange) -> Result<(), &'static str> {
    let net = Ipv4Net::new(range.first, range.prefix)
        .ok()
        .filter(|net| (16..=30).contains(&net.prefix_len()))
        .ok_or("prefix must be from 16 to 30")?;
    let is_host = |address: &Ipv4Addr| {
        net.contains(address) && *address != net.network() && *address != net.broadcast()
    };
    if ![&range.first, &range.last, &range.gateway]
        .into_iter()
        .all(is_host)
    {
        return Err("first, last and gateway must be addresses of hosts in one network");
    }
    if range.addresses().next().is_none() {
        return Err("there is no address left from first to last");
    }
    if range.dns.is_empty() || range.dns.len() > MAX_DNS {
        return Err("dns must be one to three addresses");
    }
    // Longer than any range that is meant.
    if range.except.len() > 1000 {
        return Err("except has more than 1000 addresses");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn read(value: Value) -> Result<Network, String> {
        let fields: NetworkFields = serde_json::from_value(value).map_err(|e| e.to_string())?;
        Network::new(fields).map_err(Into::into)
    }

    fn range() -> Value {
        json!({ "first": "192.0.2.10", "last": "192.0.2.14", "prefix": 24,
                "gateway": "192.0.2.12", "dns": ["192.0.2.1"], "except": ["192.0.2.10"] })
    }

    #[test]
    fn private_networks_are_blocked_unless_something_else_is_said() {
        let network = read(json!({ "addressing": "dhcp" })).unwrap();
        assert_eq!(network.fields().blocked, BLOCKED);
        let network = read(json!({ "addressing": "dhcp", "blocked": [] })).unwrap();
        assert_eq!(network.fields().blocked, [""; 0]);
    }

    #[test]
    fn what_is_written_reads_the_same() {
        for addressing in [json!("dhcp"), range()] {
            let network = read(json!({
                "addressing": addressing,
                "blocked": ["192.0.2.77/24", "2001:db8::/32"],
                "allowed": [{ "net": "192.0.2.20/32", "port": 443 }],
            }));
            let network = network.unwrap();
            let written = serde_json::to_value(network.fields()).unwrap();
            assert_eq!(written["blocked"][0], "192.0.2.0/24");
            assert_eq!(read(written).unwrap(), network);
        }
    }

    #[test]
    fn only_dns_servers_that_are_named_are_asked_in_a_blocked_network() {
        let firewall = |network| read(network).unwrap().firewall(None);
        // As rows from before have it.
        assert_eq!(firewall(json!({ "addressing": "dhcp" })).dns, None);
        let named = json!({ "addressing": "dhcp", "dns": ["192.168.7.1", "192.168.7.2"] });
        let servers = ["192.168.7.1", "192.168.7.2"].map(|server| server.parse().unwrap());
        assert_eq!(firewall(named.clone()).dns, Some(servers.into()));
        let written = serde_json::to_value(read(named.clone()).unwrap().fields()).unwrap();
        assert_eq!(written["dns"], named["dns"]);
        // Without any it is written as before, too.
        let written = read(json!({ "addressing": "dhcp" })).unwrap().fields();
        let written = serde_json::to_value(written).unwrap();
        assert!(written.get("dns").is_none());
        let of_range = firewall(json!({ "addressing": range() })).dns;
        assert_eq!(of_range, Some(vec!["192.0.2.1".parse().unwrap()]));
    }

    #[test]
    fn a_firewall_is_small_enough_to_be_replaced_in_time() {
        let blocked = |count| json!({ "addressing": "dhcp", "blocked": vec!["10.0.0.0/8"; count] });
        let to = json!({ "net": "192.0.2.20/32", "port": 443 });
        let allowed = |count| json!({ "addressing": "dhcp", "allowed": vec![to.clone(); count] });
        for (network, is_good) in [
            (blocked(20), true),
            (blocked(21), false),
            (allowed(20), true),
            (allowed(21), false),
        ] {
            assert_eq!(read(network).is_ok(), is_good);
        }
    }

    #[test]
    fn a_range_gives_only_addresses_that_are_free() {
        let network = read(json!({ "addressing": range() })).unwrap();
        let Addressing::Static(range) = network.addressing else {
            panic!("not static");
        };
        let addresses: Vec<String> = range.addresses().map(|a| a.to_string()).collect();
        assert_eq!(addresses, ["192.0.2.11", "192.0.2.13", "192.0.2.14"]);
    }

    #[test]
    fn a_network_that_cannot_work_is_refused() {
        for (field, value) in [
            ("last", json!("192.0.2.9")),
            ("last", json!("192.0.3.14")),
            ("last", json!("192.0.2.255")),
            ("first", json!("192.0.2.0")),
            ("gateway", json!("192.0.3.1")),
            ("prefix", json!(31)),
            ("prefix", json!(33)),
            ("prefix", json!(8)),
            ("dns", json!([])),
            ("dns", json!(["2001:db8::1"])),
            ("dhcp", json!(true)),
        ] {
            let mut range = range();
            range[field] = value.clone();
            assert!(
                read(json!({ "addressing": range })).is_err(),
                "{field} {value}"
            );
        }
        for bad in [
            json!({ "addressing": "static" }),
            json!({ "addressing": "dhcp", "blocked": ["10.0.0.1"] }),
            json!({ "addressing": "dhcp", "allowed": [{ "net": "10.0.0.0/8", "port": 0 }] }),
            json!({ "addressing": "dhcp", "alowed": [] }),
            json!({ "addressing": "dhcp", "dns": ["resolver"] }),
            json!({ "addressing": "dhcp", "dns": vec!["192.0.2.1"; 4] }),
            json!({ "addressing": range(), "dns": ["192.0.2.1"] }),
        ] {
            assert!(read(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_allowed_port_is_open_in_a_blocked_network() {
        let network = read(json!({
            "addressing": "dhcp",
            "allowed": [{ "net": "192.168.7.20/32", "port": 443 }],
        }));
        let network = network.unwrap();
        let blocks = |address: &str, port| network.blocks(address.parse().unwrap(), port);
        assert_eq!(blocks("192.168.7.20", 443), None);
        assert!(blocks("192.168.7.20", 8006).is_some());
        assert!(blocks("192.168.7.21", 443).is_some());
        assert_eq!(blocks("203.0.113.1", 443), None);
    }
}
