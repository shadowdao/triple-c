//! The address a request comes from, as far as a trusted proxy can say.
//!
//! It is written to the activity log, and machines that fail to prove which
//! system they are count by it. It never decides who may do what.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv6Addr};

use axum::extract::OptionalFromRequestParts;
use axum::http::request::Parts;
use axum::http::{Extensions, HeaderMap};
use ipnet::IpNet;

use crate::serve::Peer;
use crate::AppState;

/// The address a request comes from. Take it as `Option<ClientAddress>`:
/// there is none if the request did not arrive through [`crate::serve::serve`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientAddress(pub IpAddr);

impl OptionalFromRequestParts<AppState> for ClientAddress {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Option<Self>, Infallible> {
        let trusted = &state.config.trusted_proxies;
        Ok(from_request(&parts.extensions, &parts.headers, trusted).map(ClientAddress))
    }
}

/// [`of`] the request with these extensions and headers.
pub(crate) fn from_request(
    extensions: &Extensions,
    headers: &HeaderMap,
    trusted: &[IpNet],
) -> Option<IpAddr> {
    let Peer(peer) = extensions.get()?;
    Some(of(peer.ip(), headers, trusted))
}

/// Whether `address` is that of a proxy in `trusted`. An IPv4-mapped one
/// counts as the IPv4 address it stands for.
pub(crate) fn is_trusted(address: IpAddr, trusted: &[IpNet]) -> bool {
    let address = address.to_canonical();
    trusted.iter().any(|net| net.contains(&address))
}

pub(crate) const FORWARDED_FOR: &str = "x-forwarded-for";

/// What limits on an address go by: the IPv4 address, or the /64 of an IPv6
/// one, which is what one customer has at least.
pub(crate) fn network(address: IpAddr) -> IpAddr {
    of_ipv6(address, 64)
}

/// The same for what one customer must not use up for all: the /56 of an IPv6
/// address, which is what many have.
pub(crate) fn customer(address: IpAddr) -> IpAddr {
    of_ipv6(address, 56)
}

fn of_ipv6(address: IpAddr, prefix: u32) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << (128 - prefix))).into(),
        v4 => v4,
    }
}

/// `peer`, unless it is a trusted proxy. Then the rightmost address of
/// `X-Forwarded-For` that is not itself trusted, over all such headers: what is
/// left of it is only what the sender claims. An entry that is not an address
/// ends the search at the last one that was.
pub fn of(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let mut address = peer.to_canonical();
    let entries = headers
        .get_all(FORWARDED_FOR)
        .iter()
        .rev()
        .flat_map(|value| value.as_bytes().rsplit(|byte| *byte == b','));
    for entry in entries {
        if !is_trusted(address, trusted) {
            break;
        }
        let entry = std::str::from_utf8(entry.trim_ascii()).ok();
        match entry.and_then(|entry| entry.parse::<IpAddr>().ok()) {
            Some(next) => address = next.to_canonical(),
            None => break,
        }
    }
    address
}
