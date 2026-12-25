//! Where notifications may be sent. The address comes from a browser, so it could
//! be any: only the push services of the browsers' makers are asked, and hosts
//! that an admin added. A name is compared after the address was parsed, never as
//! text, and what it resolves to must be an address on the internet.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

/// The longest address that is taken. Those of today have less than 500.
pub const LONGEST_ADDRESS: usize = 2048;
/// How many hosts an admin can add.
pub const MOST_ADDED: usize = 4;
/// How many of the addresses of a host are tried.
const MOST_TRIED: usize = 4;

/// Whose service it is. Each has a queue of its own, so that one that is slow
/// holds up no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Service {
    Google,
    Mozilla,
    Apple,
    Microsoft,
    /// The host with this number of those that an admin added.
    Added(usize),
}

/// From what the makers say: "An app and notifications" in README.md has where.
const KNOWN: [(&str, Names, Service); 4] = [
    ("fcm.googleapis.com", Names::Only, Service::Google),
    (
        "updates.push.services.mozilla.com",
        Names::Only,
        Service::Mozilla,
    ),
    ("push.apple.com", Names::Below, Service::Apple),
    ("notify.windows.com", Names::Below, Service::Microsoft),
];

#[derive(Clone, Copy)]
enum Names {
    /// Only the host itself.
    Only,
    /// Only the hosts below it.
    Below,
}

/// The service that `address` is of, if notifications may be sent there.
/// `added` is what an admin added.
pub fn service(address: &str, added: &[String]) -> Option<(Url, Service)> {
    if address.len() > LONGEST_ADDRESS {
        return None;
    }
    let url = Url::parse(address).ok()?;
    // Some characters become three.
    if url.as_str().len() > LONGEST_ADDRESS {
        return None;
    }
    let has_user = !url.username().is_empty() || url.password().is_some();
    // One that is given is never the usual one, or parsing has taken it out.
    if url.scheme() != "https" || url.port().is_some() || has_user || url.fragment().is_some() {
        return None;
    }
    let Some(Host::Domain(host)) = url.host() else {
        return None;
    };
    let known = KNOWN.iter().find(|(name, names, _)| match names {
        Names::Only => host == *name,
        Names::Below => {
            let below = host
                .strip_suffix(name)
                .and_then(|rest| rest.strip_suffix('.'));
            below.is_some_and(|rest| !rest.is_empty())
        }
    });
    let service = match known {
        Some((.., service)) => *service,
        None => Service::Added(added.iter().position(|name| name == host)?),
    };
    Some((url, service))
}

/// The name of a host that an admin adds, as parsing an address makes it.
pub fn added(name: &str) -> Option<String> {
    let url = Url::parse(&format!("https://{name}/")).ok()?;
    let Some(Host::Domain(host)) = url.host() else {
        return None;
    };
    let is_usual = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
    if !host.chars().all(is_usual) {
        return None;
    }
    // Nothing but a host, and one that can be on the internet.
    let is_name = host.eq_ignore_ascii_case(name) && host.contains('.') && !host.ends_with('.');
    is_name.then(|| host.to_owned())
}

/// Whether it is an address on the internet, and not one of a private network, of
/// this machine, of a cloud's own services or for some special use. After the
/// registries of IANA for special addresses.
pub fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127, ..)
            // Of providers and of networks such as Tailscale's.
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            // 6to4.
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
            // To many, and kept for later.
            | (224.., ..)
    )
}

fn is_public_v6(address: Ipv6Addr) -> bool {
    let parts = address.segments();
    let last = Ipv4Addr::from(((parts[6] as u32) << 16) | parts[7] as u32);
    match parts {
        // An IPv4 address behind the translation that a network without any has.
        [0x64, 0xff9b, 0, 0, 0, 0, ..] => is_public_v4(last),
        // Teredo and others for protocols, for examples, and 6to4, which have an
        // address in them that this would not see.
        [0x2001, 0..=0x1ff, ..] | [0x2001, 0xdb8, ..] | [0x2002, ..] => false,
        [0x3fff, 0..=0xfff, ..] => false,
        // Only these are on the internet, so also no "::ffff:127.0.0.1".
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

type Found = std::io::Result<Vec<SocketAddr>>;

/// Finds the addresses of a host, of which those are used that may be.
#[derive(Clone)]
pub struct Finder {
    find: Arc<dyn Fn(String) -> BoxFuture<'static, Found> + Send + Sync>,
    may: fn(IpAddr) -> bool,
}

impl Default for Finder {
    fn default() -> Finder {
        Finder::new(is_public, |host| {
            Box::pin(async move {
                let found = tokio::net::lookup_host((host, 0)).await?;
                Ok(found.collect())
            })
        })
    }
}

impl Finder {
    /// Only tests need another. A port that `find` gives is used instead of 443.
    pub fn new(
        may: fn(IpAddr) -> bool,
        find: impl Fn(String) -> BoxFuture<'static, Found> + Send + Sync + 'static,
    ) -> Finder {
        Finder {
            find: Arc::new(find),
            may,
        }
    }
}

impl Resolve for Finder {
    fn resolve(&self, name: Name) -> Resolving {
        let (finding, may) = ((self.find)(name.as_str().to_owned()), self.may);
        Box::pin(async move {
            let mut found = finding.await?;
            // What is connected to is what was looked at here: the name is not
            // asked for again.
            found.retain(|address| may(address.ip()));
            found.truncate(MOST_TRIED);
            if found.is_empty() {
                return Err("the host has no address on the internet".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_as_long_as_it_may_be_also_once_it_is_read() {
        let long = |c: &str, count| format!("https://fcm.googleapis.com/{}", c.repeat(count));
        let room = LONGEST_ADDRESS - long("", 0).len();
        assert!(service(&long("a", room), &[]).is_some());
        assert!(service(&long("a", room + 1), &[]).is_none());
        // Each of these becomes three.
        assert!(service(&long("\"", room / 3), &[]).is_some());
        assert!(service(&long("\"", room / 3 + 1), &[]).is_none());
    }

    #[test]
    fn only_the_push_services_of_browsers_are_sent_to() {
        let added = ["push.example.org".to_owned()];
        for (address, expected) in [
            (
                "https://fcm.googleapis.com/fcm/send/abc:def",
                Service::Google,
            ),
            ("https://FCM.googleapis.com:443/wp/abc", Service::Google),
            (
                "https://updates.push.services.mozilla.com/wpush/v2/abc",
                Service::Mozilla,
            ),
            ("https://web.push.apple.com/abc", Service::Apple),
            ("https://a.b.push.apple.com/abc", Service::Apple),
            (
                "https://wns2-par02p.notify.windows.com/w/?token=abc",
                Service::Microsoft,
            ),
            ("https://push.example.org/abc", Service::Added(0)),
        ] {
            let found = service(address, &added);
            assert_eq!(
                found.map(|(_, service)| service),
                Some(expected),
                "{address}"
            );
        }
        for address in [
            "",
            "fcm.googleapis.com/x",
            "http://fcm.googleapis.com/x",
            "ftp://fcm.googleapis.com/x",
            "https://fcm.googleapis.com:8443/x",
            "https://fcm.googleapis.com:80/x",
            "https://fcm.googleapis.com./x",
            "https://x.fcm.googleapis.com/x",
            "https://googleapis.com/x",
            "https://storage.googleapis.com/x",
            "https://push.apple.com/x",
            "https://.push.apple.com/x",
            "https://evilpush.apple.com/x",
            "https://push.apple.com.example.net/x",
            "https://notify.windows.com/x",
            "https://example.net/fcm.googleapis.com",
            "https://example.net/?https://fcm.googleapis.com/",
            "https://example.net#fcm.googleapis.com",
            "https://example.net\\fcm.googleapis.com/x",
            "https://fcm.googleapis.com@example.net/x",
            "https://example.net@fcm.googleapis.com/x",
            "https://:secret@fcm.googleapis.com/x",
            "https://fcm.googleapis.com/x#part",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://2130706433/x",
            "https://0x7f.1/x",
            "https://localhost/x",
            "https://x.push.example.org/x",
            "javascript:alert(1)",
            "data:text/html,x",
        ] {
            assert!(service(address, &added).is_none(), "{address}");
        }
        let long = format!("https://fcm.googleapis.com/{}", "a".repeat(LONGEST_ADDRESS));
        assert!(service(&long, &[]).is_none());
        assert!(service("https://push.example.org/abc", &[]).is_none());
    }

    #[test]
    fn an_admin_adds_names_of_hosts_and_nothing_else() {
        assert_eq!(
            added("push.example.org").as_deref(),
            Some("push.example.org")
        );
        assert_eq!(
            added("Push.Example.org").as_deref(),
            Some("push.example.org")
        );
        for name in [
            "",
            "localhost",
            "push",
            "192.0.2.1",
            "127.1",
            "[2001:db8::1]",
            "push.example.org:443",
            "push.example.org/x",
            "push.example.org.",
            "https://push.example.org",
            "ann@push.example.org",
            "*.example.org",
            "push example.org",
        ] {
            assert_eq!(added(name), None, "{name}");
        }
    }

    #[test]
    fn only_addresses_on_the_internet_are_public() {
        for address in [
            "8.8.8.8",
            "1.1.1.1",
            "100.63.0.1",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "198.17.0.1",
            "198.20.0.1",
            "223.255.255.255",
            "2600::1",
            "2a00:1450:4001:80b::200a",
            "2001:4860:4860::8888",
            "64:ff9b::808:808",
        ] {
            assert!(is_public(address.parse().unwrap()), "{address}");
        }
        for address in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.255",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.0.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::808:808",
            "100::1",
            "2001::1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "3fff::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "4000::1",
        ] {
            assert!(!is_public(address.parse().unwrap()), "{address}");
        }
    }
}
