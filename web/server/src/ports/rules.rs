//! What may pass between a browser and a program, as plain functions.
//!
//! The program is hostile, and its address is on the same site as the service for a browser.
//! So nothing of the service's passes to it, and nothing of its own that means more than
//! that one address.

use axum::http::header::{self, HeaderName};
use axum::http::{HeaderMap, HeaderValue, Method};
use url::{Host, Url};

use super::HeldBack;
use crate::auth::session;
use crate::hosts::is_ahead_of_a_click;

/// The longest path that is kept on the way in.
const LONGEST: usize = 2048;
/// What is below it at the address of a port is the service's own.
const RESERVED: &str = ".triple-c";
pub(super) const KIND: &str = "sec-fetch-dest";
const SITE: &str = "sec-fetch-site";
const MODE: &str = "sec-fetch-mode";
/// The most of a head that passes, in either direction.
pub const MOST_OF_HEAD: usize = 32 * 1024;
/// And the most headers in it.
pub const MOST_HEADERS: usize = 100;

/// Those that are about one connection, and none of them is passed on.
const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];
/// What an answer would have a browser do beyond this one page, mostly also after the port
/// was closed.
const TOO_FAR: [&str; 7] = [
    "alt-svc",
    // Signs out of the service, too: it is for the whole domain.
    "clear-site-data",
    "nel",
    "report-to",
    "service-worker-allowed",
    "set-cookie2",
    "strict-transport-security",
];
/// What some proxy or cache takes for an order, wherever it is in a name.
const ORDERS: [&str; 19] = [
    "accel",
    "sendfile",
    "send-file",
    "reproxy",
    "pagespeed",
    "proxy",
    "forwarded",
    "cache",
    "surrogate",
    "cdn",
    "edge-",
    "lighttpd",
    "litespeed",
    "varnish",
    "haproxy",
    "envoy",
    "akamai",
    "fastly",
    "cloudflare",
];

/// Why a request does not reach the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// It has a token for the service.
    OwnToken,
}

/// Who made a browser send a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asker {
    /// The port's own pages, an address that somebody typed, or a link that they followed.
    Allowed,
    Elsewhere,
    /// The browser does not say.
    Unknown,
}

/// Whether the browser may ask for this, by what it says of who made it ask. Of what comes
/// from another address, also that of another port, only a link that leads here is.
pub fn is_allowed_from(method: &Method, headers: &HeaderMap, own_origin: &str) -> Asker {
    // The program's own pages may load files ahead, but "none" can be any page then.
    let is_own_page =
        only(headers, SITE).is_ok_and(|site| site.is_some_and(|s| s == "same-origin"));
    if is_ahead_of_a_click(headers) && !is_own_page {
        return Asker::Elsewhere;
    }
    let origin = match only(headers, header::ORIGIN.as_str()) {
        Ok(origin) => origin,
        Err(()) => return Asker::Elsewhere,
    };
    let is_own = |origin: &HeaderValue| origin.as_bytes() == own_origin.as_bytes();
    if asks_for_a_websocket(headers) {
        // Not every browser says more with these.
        return match origin.is_some_and(is_own) {
            true => Asker::Allowed,
            false => Asker::Elsewhere,
        };
    }
    let (site, mode, kind) = match (
        only(headers, SITE),
        only(headers, MODE),
        only(headers, KIND),
    ) {
        (Ok(site), Ok(mode), Ok(kind)) => (site, mode, kind),
        _ => return Asker::Elsewhere,
    };
    let Some(site) = site else {
        return Asker::Unknown;
    };
    let is_look = matches!(*method, Method::GET | Method::HEAD);
    let is = match site.as_bytes() {
        // Without a referrer, a form sends "null" also to its own address.
        b"same-origin" => origin.is_none_or(|origin| is_own(origin) || origin == "null"),
        b"none" => is_look && origin.is_none(),
        b"same-site" | b"cross-site" => {
            *method == Method::GET
                && origin.is_none()
                && mode.is_some_and(|mode| mode == "navigate")
                && kind.is_some_and(|kind| kind == "document")
        }
        _ => false,
    };
    match is {
        true => Asker::Allowed,
        false => Asker::Elsewhere,
    }
}

/// The one header of this name, if there is any. Of two, nobody knows which counts.
fn only<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a HeaderValue>, ()> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (value, None) => Ok(value),
        _ => Err(()),
    }
}

fn asks_for_a_websocket(headers: &HeaderMap) -> bool {
    let mut upgrades = headers.get_all(header::UPGRADE).iter();
    upgrades.any(|to| to.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

/// Whether it is the beginning of a WebSocket, and of nothing else. Any other upgrade is
/// not passed on.
pub fn is_websocket(method: &Method, headers: &HeaderMap) -> bool {
    let is_upgrade = named_in_connection(headers).any(|name| name == "upgrade");
    let is_one = |name| matches!(only(headers, name), Ok(Some(_)));
    *method == Method::GET
        && is_upgrade
        && is_one("upgrade")
        && is_one("sec-websocket-key")
        && asks_for_a_websocket(headers)
}

/// Whether the browser asks for a script that would stay there and see all requests of the
/// address, also the code of the next one who is let in. There is one that it gets: see
/// [`super::worker`].
pub fn is_service_worker(headers: &HeaderMap) -> bool {
    let mut kinds = headers.get_all(KIND).iter();
    headers.contains_key("service-worker") || kinds.any(|kind| kind == "serviceworker")
}

/// The headers of a request as the program gets them. For it, everything happens on
/// `localhost`. The length of the body is left out.
pub fn to_program(
    mut headers: HeaderMap,
    own_origin: &str,
    port: u16,
    held_back: &HeldBack,
) -> Result<HeaderMap, Refused> {
    let mut permits = headers.get_all(header::AUTHORIZATION).iter();
    if permits.any(is_own_token) {
        return Err(Refused::OwnToken);
    }
    let cookies = cookies_for_program(&headers, held_back);
    drop_hop_by_hop(&mut headers);
    // Some programs read `_` as `-`.
    drop_all(&mut headers, |name| {
        let name = name.replace('_', "-");
        name.contains("forwarded")
            || matches!(
                &*name,
                "x-real-ip" | "via" | "expect" | "host" | "cookie" | "cookie2" | "content-length"
            )
            || HOP_BY_HOP.contains(&&*name)
    });
    let host = match port {
        80 => "localhost".to_owned(),
        port => format!("localhost:{port}"),
    };
    let local_origin = format!("http://{host}");
    if let Some(origin) = headers.get_mut(header::ORIGIN) {
        if origin.as_bytes() == own_origin.as_bytes() {
            *origin = value(local_origin.as_bytes());
        }
    }
    if let Ok(Some(referrer)) = only(&headers, header::REFERER.as_str()) {
        let rest = referrer.as_bytes().strip_prefix(own_origin.as_bytes());
        let rest = rest.filter(|rest| rest.is_empty() || matches!(rest[0], b'/' | b'?' | b'#'));
        if let Some(rest) = rest {
            let referrer = value(&[local_origin.as_bytes(), rest].concat());
            headers.insert(header::REFERER, referrer);
        }
    } else {
        headers.remove(header::REFERER);
    }
    headers.insert(header::HOST, value(host.as_bytes()));
    if let Some(cookies) = cookies {
        headers.insert(header::COOKIE, cookies);
    }
    Ok(headers)
}

/// Whether it is a token that the service made for programs. None of them is for a program
/// on a port.
fn is_own_token(permit: &HeaderValue) -> bool {
    let permit = permit.as_bytes().to_ascii_lowercase();
    let has = |token: &[u8]| permit.windows(token.len()).any(|part| part == token);
    has(b"tcwt_") || has(b"tcwm_")
}

/// All that a program may have, in their order.
fn cookies_for_program(headers: &HeaderMap, held_back: &HeldBack) -> Option<HeaderValue> {
    let mut kept: Vec<u8> = Vec::new();
    for (name, given) in session::all_cookies(headers) {
        let trimmed = name.trim_ascii();
        let is_held_back = |known: &String| known.as_bytes() == trimmed;
        // One without a name cannot be recognised.
        if trimmed.is_empty()
            || is_own_cookie(trimmed)
            || held_back.names().iter().any(is_held_back)
        {
            continue;
        }
        if !kept.is_empty() {
            kept.extend_from_slice(b"; ");
        }
        kept.extend_from_slice(name);
        kept.push(b'=');
        kept.extend_from_slice(given);
    }
    (!kept.is_empty()).then(|| value(&kept))
}

/// Whether the service has cookies of that name, over HTTPS or, on this machine, without,
/// however it is written.
fn is_own_cookie(name: &[u8]) -> bool {
    let name = name.to_ascii_lowercase();
    if name.starts_with(b"__host-tcw") {
        return true;
    }
    name == b"tcw" || name.starts_with(b"tcw-")
}

/// The headers of an answer as the browser gets them. `kind` is what it wants to do with
/// it: its `Sec-Fetch-Dest`. The length of the body is left out.
pub fn to_browser(
    mut headers: HeaderMap,
    own_origin: &str,
    port: u16,
    kind: Option<&str>,
) -> HeaderMap {
    let keeps_nothing = headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .any(|value| is_in_list(value, "no-store"));
    let is_page = matches!(kind, None | Some("document" | "iframe" | "frame"));
    let cookies: Vec<HeaderValue> = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(cookie_for_browser)
        .collect();
    let location = headers.get(header::LOCATION).cloned();
    drop_hop_by_hop(&mut headers);
    drop_all(&mut headers, |name| {
        TOO_FAR.contains(&name)
            || is_order(name)
            || matches!(
                name,
                "set-cookie" | "location" | "content-length" | "expires" | "pragma"
            )
    });
    for cookie in cookies {
        headers.append(header::SET_COOKIE, cookie);
    }
    if let Some(location) = location {
        let here = led_here(&location, own_origin, port);
        headers.insert(header::LOCATION, here.unwrap_or(location));
    }
    // After signing out nothing is there any more, and no cache on the way has it.
    let rule = match is_page || keeps_nothing {
        true => "no-store",
        false => "private, no-cache",
    };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(rule));
    headers
}

/// Whether some proxy or cache could take a header of this name for an order.
pub fn is_order_to_a_proxy(name: &HeaderName) -> bool {
    is_order(name.as_str())
}

fn is_order(name: &str) -> bool {
    let name = name.replace('_', "-");
    // The client of Next.js reads this one.
    name != "x-middleware-cache"
        && (ORDERS.iter().any(|word| name.contains(word))
            || name.starts_with("cf-")
            || name.starts_with("x-amz"))
}

/// A cookie of the program's, for its own address alone. `None` if it has no name, or one of
/// the service's.
fn cookie_for_browser(cookie: &HeaderValue) -> Option<HeaderValue> {
    let mut parts = cookie.as_bytes().split(|byte| *byte == b';');
    let pair = parts.next()?;
    let end = pair.iter().position(|byte| *byte == b'=')?;
    let name = pair[..end].trim_ascii();
    if name.is_empty() || is_own_cookie(name) {
        return None;
    }
    let mut kept = pair.to_vec();
    for part in parts {
        let name = part.split(|byte| *byte == b'=').next().unwrap_or_default();
        if !name.trim_ascii().eq_ignore_ascii_case(b"domain") {
            kept.push(b';');
            kept.extend_from_slice(part);
        }
    }
    Some(value(&kept))
}

/// Where an address on `localhost` leads, seen from the browser. `None` if it is another.
fn led_here(location: &HeaderValue, own_origin: &str, port: u16) -> Option<HeaderValue> {
    let location = location.to_str().ok()?;
    // Such a one has the scheme of the page.
    let whole = match location.starts_with("//") {
        true => format!("http:{location}"),
        false => location.to_owned(),
    };
    let url = Url::parse(&whole).ok()?;
    let is_local = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(address) => address == std::net::Ipv4Addr::LOCALHOST,
        Host::Ipv6(address) => address == std::net::Ipv6Addr::LOCALHOST,
    };
    let is_here = is_local
        && matches!(url.scheme(), "http" | "https")
        && url.port_or_known_default() == Some(port);
    if !is_here {
        return None;
    }
    let rest = &url[url::Position::BeforePath..];
    HeaderValue::try_from(format!("{own_origin}{rest}")).ok()
}

/// The length that an answer without its body has, if it says exactly one.
pub fn length_without_body(headers: &HeaderMap) -> Option<HeaderValue> {
    let mut lengths = headers.get_all(header::CONTENT_LENGTH).iter();
    let first = lengths.next()?;
    let is_number = !first.is_empty() && first.as_bytes().iter().all(u8::is_ascii_digit);
    (is_number && lengths.all(|other| other == first)).then(|| first.clone())
}

/// Whether the body is sent as it is, or in pieces, and in no other way: nobody would learn
/// of that one.
pub fn is_plainly_sent(headers: &HeaderMap) -> bool {
    let mut ways = headers.get_all(header::TRANSFER_ENCODING).iter();
    match (ways.next(), ways.next()) {
        (None, _) => true,
        (Some(way), None) => way.as_bytes().trim_ascii().eq_ignore_ascii_case(b"chunked"),
        _ => false,
    }
}

/// Whether the answer is events, which come whenever something happens.
pub fn is_events(headers: &HeaderMap) -> bool {
    let kind = headers.get(header::CONTENT_TYPE);
    kind.is_some_and(|kind| {
        let kind = kind.as_bytes().split(|byte| *byte == b';').next();
        kind.is_some_and(|kind| kind.trim_ascii().eq_ignore_ascii_case(b"text/event-stream"))
    })
}

/// How much of a head these are.
pub fn size(headers: &HeaderMap) -> usize {
    let size = |(name, value): (&HeaderName, &HeaderValue)| name.as_str().len() + value.len() + 4;
    headers.iter().map(size).sum()
}

fn is_in_list(value: &HeaderValue, word: &str) -> bool {
    let mut parts = value.as_bytes().split(|byte| *byte == b',');
    parts.any(|part| part.trim_ascii().eq_ignore_ascii_case(word.as_bytes()))
}

/// The names in `Connection`, in lower case: they are about that one connection too.
fn named_in_connection(headers: &HeaderMap) -> impl Iterator<Item = String> + '_ {
    let lists = headers.get_all(header::CONNECTION).iter();
    let names = lists.flat_map(|list| list.as_bytes().split(|byte| *byte == b','));
    names.map(|name| String::from_utf8_lossy(name.trim_ascii()).to_ascii_lowercase())
}

fn drop_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<String> = named_in_connection(headers).collect();
    drop_all(headers, |name| {
        HOP_BY_HOP.contains(&name) || named.iter().any(|other| other == name)
    });
}

fn drop_all(headers: &mut HeaderMap, is_dropped: impl Fn(&str) -> bool) {
    let names: Vec<HeaderName> = headers
        .keys()
        .filter(|name| is_dropped(name.as_str()))
        .cloned()
        .collect();
    for name in names {
        headers.remove(name);
    }
}

/// Of parts of other values.
fn value(bytes: &[u8]) -> HeaderValue {
    HeaderValue::from_bytes(bytes).expect("it was a value before")
}

/// Whether `path` leads to a place at the same address that belongs to the program,
/// whatever a browser makes of it: they read `\` as `/`, and drop tabs and line ends.
pub fn is_safe_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && path.len() <= LONGEST
        && path
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && byte != b'\\')
        && !is_reserved(path)
}

/// Whether `path` is below `/.triple-c/`, in any way that somebody could read it: with
/// `%2e`, with more than one `/`, or by way of `..`.
pub fn is_reserved(path: &str) -> bool {
    let end = path.find(['?', '#']).unwrap_or(path.len());
    let decoded = decoded(&path.as_bytes()[..end]);
    let mut places: Vec<&[u8]> = Vec::new();
    decoded
        .split(|byte| matches!(byte, b'/' | b'\\'))
        .any(|place| {
            match place {
                b"" | b"." => {}
                b".." => drop(places.pop()),
                _ => places.push(place),
            }
            let first = places.first();
            first.is_some_and(|first| first.eq_ignore_ascii_case(RESERVED.as_bytes()))
        })
}

/// With each `%xx` as the byte it stands for.
fn decoded(path: &[u8]) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path;
    while let Some((first, after)) = rest.split_first() {
        let pair = match after {
            [high, low, ..] if *first == b'%' => digit(*high).zip(digit(*low)),
            _ => None,
        };
        match pair {
            Some((high, low)) => {
                bytes.push((high * 16 + low) as u8);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_the_services_is_so_in_every_spelling() {
        for path in [
            "/.triple-c",
            "/.triple-c/",
            "/.triple-c/enter",
            "/.triple-c?a",
            "/.TRIPLE-C/enter",
            "/%2etriple-c/enter",
            "/%2Etriple%2dc/enter",
            "/.triple-c%2fenter",
            "//.triple-c/enter",
            "/./.triple-c/enter",
            "/%2e/.triple-c/enter",
            "/a/../.triple-c/enter",
            "/a/%2e%2e/.triple-c/enter",
            "/../.triple-c/enter",
            "/.triple-c/../a",
            "/\\.triple-c/enter",
            "/%5c.triple-c",
        ] {
            assert!(is_reserved(path), "{path}");
            assert!(!is_safe_path(path), "{path}");
        }
        for path in [
            "/",
            "/a/.triple-c/enter",
            "/.triple-cx/enter",
            "/triple-c",
            "/a?b=/.triple-c/",
            "/a?/../.triple-c/",
            "/%252etriple-c/",
            "/%",
            "/%2",
            "/%zz",
        ] {
            assert!(!is_reserved(path), "{path}");
            assert!(is_safe_path(path), "{path}");
        }
    }

    #[test]
    fn a_safe_path_leads_to_no_other_host() {
        let long = format!("/{}", "a".repeat(LONGEST - 1));
        assert!(is_safe_path(&long));
        assert!(is_safe_path("/a//b?c=http://x&d=%5c"));
        for path in [
            "",
            "a",
            "https://evil.example",
            "//evil.example",
            "/\\evil.example/",
            "/\t/evil.example/",
            "/\n/evil.example/",
            "/a b",
            "/\u{e4}",
            &format!("{long}a"),
        ] {
            assert!(!is_safe_path(path), "{path:?}");
        }
    }
}
