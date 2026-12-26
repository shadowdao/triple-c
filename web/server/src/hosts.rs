//! Which name a request was sent to: the service's, or that of a port of a system.
//!
//! What runs on a port is hostile, and it is on the same site as the service for a
//! browser. So this is asked before the router and before every layer: the routes of
//! the service and those of ports share nothing. Only `Host` counts, which a page
//! cannot choose, and never a header such as `X-Forwarded-Host`, which anybody can send.

use std::fmt;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::Router;
use url::{Host, Url};

use crate::auth::session::is_secure;
use crate::config::Config;
use crate::error::ApiError;
use crate::ports;
use crate::routes;
use crate::serve::Known;
use crate::AppState;

/// How many characters the name of a port has: 130 random bits.
const NAME: usize = 26;
const CHARACTERS: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
/// The longest name that DNS can have.
const LONGEST_NAME: usize = 253;
/// Of the service's own answers at the address of a port.
const POLICY: &str = "default-src 'none'; script-src 'self'; connect-src 'self'; \
     frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// The name below which ports have theirs, and how browsers get there: as they get to
/// the service.
#[derive(Debug, Clone)]
pub struct PortsDomain {
    base: String,
    scheme: String,
    port: Option<u16>,
}

impl PortsDomain {
    /// `given` is `TCW_PORTS_DOMAIN`. It is not quoted if it is refused: it may be a
    /// secret put in the wrong variable.
    pub fn parse(given: &str, public_url: &Url) -> Result<PortsDomain, String> {
        let base = given.to_ascii_lowercase();
        let is_local = public_url.scheme() == "http" && public_url.host_str() == Some("localhost");
        if is_local {
            if base != "localhost" {
                return Err(
                    "TCW_PORTS_DOMAIN must be localhost if TCW_PUBLIC_URL is http://localhost"
                        .into(),
                );
            }
        } else if !is_secure(public_url) {
            return Err(
                "TCW_PORTS_DOMAIN needs a TCW_PUBLIC_URL that is https or http://localhost".into(),
            );
        } else if !is_domain(&base) {
            return Err(
                "TCW_PORTS_DOMAIN must be only a name of at least two parts, such as \
                 triple-c.example.com"
                    .into(),
            );
        }
        let domain = PortsDomain {
            base,
            scheme: public_url.scheme().into(),
            port: public_url.port(),
        };
        let public = public_url.host_str().unwrap_or_default();
        if let Some(Below::Port(_)) = domain.below(public.trim_end_matches('.')) {
            return Err(
                "TCW_PORTS_DOMAIN must be another name: with this one, TCW_PUBLIC_URL looks like \
                 the address of a port"
                    .into(),
            );
        }
        Ok(domain)
    }

    /// The origin of the port called `name`, as browsers write it.
    pub fn origin(&self, name: &PortName) -> String {
        let (scheme, base, name) = (&self.scheme, &self.base, name.as_str());
        match self.port {
            Some(port) => format!("{scheme}://{name}.{base}:{port}"),
            None => format!("{scheme}://{name}.{base}"),
        }
    }

    /// What `host` is, if it is below the base. DNS knows a name with a dot at the end
    /// as the same one, but to a browser it is another: no port has it.
    fn below(&self, host: &str) -> Option<Below> {
        let whole = host.trim_end_matches('.');
        let name = whole.strip_suffix(&self.base)?.strip_suffix('.')?;
        Some(match PortName::parse(name) {
            Some(name) if whole == host => Below::Port(name),
            _ => Below::Nothing,
        })
    }
}

enum Below {
    Port(PortName),
    Nothing,
}

/// Whether it is a name of at least two parts, in lower case, and no address, also not
/// in a form that only browsers take for one.
fn is_domain(name: &str) -> bool {
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };
    name.len() + 1 + NAME <= LONGEST_NAME
        && name.contains('.')
        && name.split('.').all(is_label)
        && matches!(Host::parse(name), Ok(Host::Domain(same)) if same == name)
}

/// The name of a port: random, and never used again. Whoever knows it still has to be
/// let in, but it is nobody else's business.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PortName(String);

impl PortName {
    pub fn random() -> Result<PortName> {
        let mut bytes = [0u8; NAME];
        getrandom::fill(&mut bytes).context("no random bytes for the name of a port")?;
        // 32 characters: each is as likely as the others.
        let characters = bytes.map(|byte| char::from(CHARACTERS[usize::from(byte % 32)]));
        Ok(PortName(characters.iter().collect()))
    }

    /// `None` if no port can be called so.
    pub fn parse(given: &str) -> Option<PortName> {
        let is_name = given.len() == NAME && given.bytes().all(|byte| CHARACTERS.contains(&byte));
        is_name.then(|| PortName(given.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PortName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PortName(<redacted>)")
    }
}

/// Whom a request is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Called {
    Service,
    Port(PortName),
    /// A name below the base that no port can have.
    Nobody,
    /// There are two names, or what is there is none.
    Unclear,
}

/// Whom a request with this address and these headers is for. Without
/// `TCW_PORTS_DOMAIN` always the service. So is whatever is not below the base: a health
/// check names any host, or none.
pub fn called(config: &Config, uri: &Uri, headers: &HeaderMap) -> Called {
    let Some(domain) = &config.ports_domain else {
        return Called::Service;
    };
    let mut hosts = headers.get_all(header::HOST).iter();
    let named = match (hosts.next(), hosts.next()) {
        (None, _) => None,
        (Some(host), None) if host.is_empty() => None,
        (Some(host), None) => match host_in(host.as_bytes()) {
            Some(host) => Some(host),
            None => return Called::Unclear,
        },
        (Some(_), Some(_)) => return Called::Unclear,
    };
    let in_address = match uri.authority() {
        None => None,
        Some(authority) => match host_in(authority.as_str().as_bytes()) {
            Some(host) => Some(host),
            None => return Called::Unclear,
        },
    };
    let host = match (named, in_address) {
        (Some(named), Some(in_address)) if named != in_address => return Called::Unclear,
        (Some(host), _) | (None, Some(host)) => host,
        (None, None) => return Called::Service,
    };
    // First: it may be below the base itself.
    if config.public_url.host_str() == Some(&*host) {
        return Called::Service;
    }
    match domain.below(&host) {
        Some(Below::Port(name)) => Called::Port(name),
        Some(Below::Nothing) => Called::Nobody,
        None => Called::Service,
    }
}

/// The host of `host` or `host:port`, in lower case. `None` for whatever is neither:
/// something in front of the service could have read another host in it.
fn host_in(given: &[u8]) -> Option<String> {
    let given = std::str::from_utf8(given).ok()?;
    let end = match given.starts_with('[') {
        true => given.find(']')? + 1,
        false => given.find(':').unwrap_or(given.len()),
    };
    let (host, port) = given.split_at(end);
    let is_host = match host.strip_prefix('[') {
        Some(address) => address
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.' | b']')),
        None => host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_')),
    };
    let is_port = match port.strip_prefix(':') {
        Some(number) => number.bytes().all(|byte| byte.is_ascii_digit()),
        None => port.is_empty(),
    };
    (is_host && is_port).then(|| host.to_ascii_lowercase())
}

/// Whether a browser sends this before anybody has clicked, because a page asked it to or
/// because it guesses where somebody is going. A page beside the service can so have the
/// service, or another port, asked with the cookies of whoever looks at it, and
/// `Sec-Fetch-Site` says "none" then, as if they had typed the address. No page can leave
/// this header out. A browser that is refused asks again once somebody does go there.
pub(crate) fn is_ahead_of_a_click(headers: &HeaderMap) -> bool {
    headers.contains_key("sec-purpose")
}

/// Whether a request will take one of the places for ports that its owner has, for
/// [`crate::serve::Limits::known`]: a page asks for hundreds of files at once. That lets
/// nobody in.
pub fn known(state: &AppState) -> Option<Known> {
    state.config.ports_domain.as_ref()?;
    let state = state.clone();
    Some(Arc::new(move |request| {
        let headers = request.headers();
        match called(&state.config, request.uri(), headers) {
            Called::Port(name) => ports::pass::is_known(&state, &name, request),
            _ => false,
        }
    }))
}

/// `service` for whoever calls the service, and for all others what is theirs.
pub(crate) fn router(state: AppState, service: Router) -> Router {
    if state.config.ports_domain.is_none() {
        return service;
    }
    // Around the service's router, and not a layer of it: that would run once the
    // router has found a route.
    Router::new()
        .fallback_service(service)
        .layer(middleware::from_fn_with_state(state, sort))
}

async fn sort(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let config = &state.config;
    let answer = match called(config, request.uri(), request.headers()) {
        Called::Service => return next.run(request).await,
        // Systems may call there. They bring a credential and no cookie.
        Called::Nobody if routes::is_for_machines(request.uri().path()) => {
            return next.run(request).await
        }
        Called::Nobody => ApiError::NotFound.into_response(),
        Called::Unclear => {
            ApiError::Invalid("the request does not name exactly one host".into()).into_response()
        }
        Called::Port(name) => match &config.ports_domain {
            Some(domain) if routes::came_in_the_clear(&state, &request) => {
                routes::to_https(&domain.origin(&name), &request)
            }
            // What the program answers there is not the service's own.
            _ => return ports::pass::answer(state, name, request).await,
        },
    };
    sealed(answer, is_secure(&config.public_url))
}

/// An answer of the service's own at a name that is not its own: nobody keeps it, no
/// other page can use it, and it can do nothing but ask its own address.
pub(crate) fn sealed(mut answer: Response, is_https: bool) -> Response {
    let headers = answer.headers_mut();
    for (name, value) in [
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if is_https {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static(routes::ONLY_HTTPS),
        );
    }
    answer
}
