//! Who is asking, and whether they may use a route.
//!
//! [`guard`] wraps every route and runs before its handler. Whether the user
//! may see the object a route names is the data functions' decision: they
//! take the [`CurrentUser`] and answer "not found" for what is not theirs.
//!
//! A program comes with an API token instead of a session. It is let in to the
//! routes of its areas alone, and is a [`CurrentToken`] there and never a user.

use std::net::IpAddr;

use anyhow::anyhow;
use axum::body::HttpBody;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use url::Url;
use uuid::Uuid;

use crate::activity::Actor;
use crate::client_address;
use crate::error::ApiError;
use crate::routes::connect;
use crate::AppState;

mod area;
mod authority;
pub mod move_pass;
pub mod oidc;
pub mod policy;
mod principal;
pub mod session;
pub mod terminal;
pub mod token;

pub use area::{Area, Areas, Grant};
pub use authority::{authorize_change, authorize_change_in_area};
pub use principal::Principal;
pub use terminal::{CurrentTerminal, TerminalOnAws};
pub use token::CurrentToken;

use session::{FoundSession, SessionToken};
use terminal::{Admitted, Opens};

/// Who may use a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Public,
    SignedIn,
    Admin,
    /// A system's connector, which proves itself with a credential of its own
    /// and never with a session. A browser is refused.
    Connector,
    /// An API token of whatever areas, and nobody with a session.
    Token,
    /// The agent in a terminal, with the credential of that terminal, which is good
    /// for nothing else. Nobody with a session or an API token.
    Terminal,
    /// The same for what gives a terminal credentials of AWS, with a credential of its own
    /// for that.
    AwsCredentials,
    /// The desktop app with a code for one move into one system, which this uses up. Nobody
    /// with a session or an API token.
    MoveCode,
    /// The same with the pass that it got for the code, which is good for nothing else.
    Move,
}

/// The signed-in user. As an extractor it works only on routes that need
/// one; on others it is an internal error.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub id: Uuid,
    pub is_admin: bool,
    pub groups: Vec<String>,
    pub label: String,
    /// Where the request came from, for the activity log only.
    pub address: Option<IpAddr>,
    /// Of the session the request came with.
    pub(crate) session: FoundSession,
}

impl From<CurrentUser> for Actor {
    fn from(user: CurrentUser) -> Actor {
        Actor {
            id: Some(user.id),
            label: user.label,
            address: user.address,
            token_of: None,
        }
    }
}

impl<S: Sync> FromRequestParts<S> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        parts
            .extensions
            .get()
            .cloned()
            .ok_or_else(|| ApiError::Internal(anyhow!("a route without a user asked for one")))
    }
}

/// Whose a page is. All tabs of a browser have the same session, so somebody else can sign
/// in while a page is open, and what was typed there must not go to them.
const ACCOUNT: &str = "x-account";

/// What [`guard`] enforces for one route.
#[derive(Clone)]
pub(crate) struct Rule {
    pub state: AppState,
    pub method: Method,
    pub access: Access,
    pub area: Option<Area>,
    pub is_use: bool,
}

impl Rule {
    /// Whether the token may use the route.
    fn lets_in(&self, token: &CurrentToken) -> bool {
        match (self.access, self.area) {
            (Access::Token, _) => true,
            (Access::SignedIn | Access::Admin, Some(area)) => match self.method {
                Method::GET => token.areas.may_read(area),
                _ => token.areas.may_change(area),
            },
            _ => false,
        }
    }
}

/// Lets a request through to its handler only if it follows the route's
/// rule. The handler finds the [`CurrentUser`] and [`SessionToken`] in the
/// request's extensions, or the [`CurrentToken`], or on an [`Access::Connector`]
/// route what [`crate::systems::authenticate`] found, or on an [`Access::Terminal`] one
/// the [`CurrentTerminal`], or on an [`Access::AwsCredentials`] one the [`TerminalOnAws`],
/// or what the [`move_pass`] is for.
///
/// A request with a session may name the account that it is for, in [`ACCOUNT`], and is
/// refused if another is signed in. Its answer says whose it is.
///
/// Except on those, a request with an `Authorization` header comes with a token or
/// is refused, on public routes too.
pub(crate) async fn guard(
    State(rule): State<Rule>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let has_its_own = matches!(
        rule.access,
        Access::Connector
            | Access::Terminal
            | Access::AwsCredentials
            | Access::MoveCode
            | Access::Move
    );
    let has_token = !has_its_own && request.headers().contains_key(header::AUTHORIZATION);
    // A connector has no origin to name, and is refused if it does. The same holds for
    // a terminal's agent and for the desktop app. Nor has a program with a token, which no
    // browser sends by itself.
    if !has_its_own && !has_token {
        let needs_session = matches!(rule.access, Access::SignedIn | Access::Admin);
        // Those with a name of their own below the same domain get the session sent along,
        // whatever its `SameSite` says. They could read no answer, but would keep the
        // session alive, add to the activity log, and take up the user's room.
        let is_from_another = match needs_origin(&request) {
            true => !same_origin(request.headers(), &rule.state.config.public_url),
            // All pages are public, so links from elsewhere work.
            false => needs_session && is_from_elsewhere(request.headers()),
        };
        if is_from_another {
            return Err(ApiError::Forbidden);
        }
    }
    // A handler may answer more methods than its route declares. Those have
    // no access rule of their own, so they are not served.
    let method = request.method();
    if *method != rule.method && !(method == Method::HEAD && rule.method == Method::GET) {
        return Ok(StatusCode::METHOD_NOT_ALLOWED.into_response());
    }
    let address = client_address::from_request(
        request.extensions(),
        request.headers(),
        &rule.state.config.trusted_proxies,
    );
    let opens = match rule.access {
        Access::Terminal => Some(Opens::Memory),
        Access::AwsCredentials => Some(Opens::Aws),
        _ => None,
    };
    let mut account = None;
    if let Some(opens) = opens {
        match terminal::admit(&rule.state, request.headers(), address, opens).await? {
            Admitted::Memory(terminal) => {
                request.extensions_mut().insert::<CurrentTerminal>(terminal);
            }
            Admitted::Aws(terminal) => {
                request.extensions_mut().insert::<TerminalOnAws>(terminal);
            }
        }
    } else if rule.access == Access::Connector {
        let (caller, key) =
            connect::admit(&rule.state, request.method(), request.headers(), address).await?;
        request.extensions_mut().insert(caller);
        request.extensions_mut().insert(key);
    } else if rule.access == Access::MoveCode {
        let has_body = !request.body().is_end_stream();
        let started = move_pass::start(&rule.state, request.headers(), has_body, address).await?;
        request.extensions_mut().insert(started);
    } else if rule.access == Access::Move {
        let current = move_pass::admit(&rule.state, request.headers(), address).await?;
        request.extensions_mut().insert(current);
    } else if has_token {
        // One of them would be left out without a word.
        if session::has_cookie(request.headers(), &rule.state.config.public_url) {
            return Err(ApiError::Invalid(
                "a request has either a session or an API token, not both".into(),
            ));
        }
        let mut token = token::admit(&rule.state, request.headers(), address).await?;
        if !rule.lets_in(&token) || asks_for_websocket(request.headers()) {
            return Err(ApiError::NotInArea);
        }
        token.area = rule.area;
        request.extensions_mut().insert::<CurrentToken>(token);
    } else if rule.access == Access::Token {
        return Err(ApiError::Unauthenticated);
    } else if rule.access != Access::Public {
        let token = session::from_headers(request.headers(), &rule.state.config.public_url)
            .ok_or(ApiError::Unauthenticated)?;
        let max_age = rule.state.config.session_max_age;
        let (pool, now) = (&rule.state.pool, Utc::now());
        let user = match rule.is_use {
            true => session::lookup(pool, &token, max_age, now).await?,
            false => session::peek(pool, &token, max_age, now).await?,
        };
        let mut user = user.ok_or(ApiError::Unauthenticated)?;
        let id = user.id.to_string();
        let wanted = request.headers().get(ACCOUNT);
        if wanted.is_some_and(|wanted| wanted.as_bytes() != id.as_bytes()) {
            return Err(ApiError::OtherAccount);
        }
        if rule.access == Access::Admin && !user.is_admin {
            return Err(ApiError::Forbidden);
        }
        user.address = address;
        request.extensions_mut().insert::<SessionToken>(token);
        request.extensions_mut().insert::<CurrentUser>(user);
        account = HeaderValue::from_str(&id).ok();
    }
    let mut response = next.run(request).await;
    if let Some(account) = account {
        response.headers_mut().insert(ACCOUNT, account);
    }
    Ok(response)
}

/// The session that a request to a public route comes with, and its user unless it
/// is over. `None` without one, and if there is nothing to end with it: strangers can
/// send any cookie, which costs one question at most.
pub(crate) async fn whoever_it_is(
    state: &AppState,
    request: &Parts,
) -> Result<Option<(SessionToken, Option<CurrentUser>)>, ApiError> {
    let config = &state.config;
    let Some(token) = session::from_headers(&request.headers, &config.public_url) else {
        return Ok(None);
    };
    if !session::has_something_to_end(&state.pool, &token).await? {
        return Ok(None);
    }
    let max_age = config.session_max_age;
    let mut user = session::peek(&state.pool, &token, max_age, Utc::now()).await?;
    if let Some(user) = &mut user {
        let proxies = &config.trusted_proxies;
        user.address = client_address::from_request(&request.extensions, &request.headers, proxies);
    }
    Ok(Some((token, user)))
}

/// Whether another site could do harm by making a browser send this.
fn needs_origin(request: &Request) -> bool {
    asks_for_websocket(request.headers())
        || !matches!(*request.method(), Method::GET | Method::HEAD)
}

fn asks_for_websocket(headers: &HeaderMap) -> bool {
    headers.get_all(header::UPGRADE).iter().any(|value| {
        let value = value.as_bytes().to_ascii_lowercase();
        value.windows(9).any(|part| part == b"websocket")
    })
}

/// Whether another site made the browser send this, or it does not say so clearly. False
/// without the header: programs send none, nor do browsers from before March 2023.
///
/// Only for what [`needs_origin`] does not cover: with a WebSocket browsers differ in what
/// they say here.
fn is_from_elsewhere(headers: &HeaderMap) -> bool {
    let mut sites = headers.get_all("sec-fetch-site").iter();
    // "none" is an address that somebody typed or has kept, or one that is loaded ahead,
    // which is refused before.
    sites.any(|site| site != "same-origin" && site != "none")
}

/// Whether the one `Origin` header is the public URL's origin, written as
/// browsers write it.
fn same_origin(headers: &HeaderMap, public_url: &Url) -> bool {
    let expected = public_url.origin().ascii_serialization();
    let mut origins = headers.get_all(header::ORIGIN).iter();
    match (origins.next(), origins.next()) {
        (Some(origin), None) => origin.as_bytes() == expected.as_bytes(),
        _ => false,
    }
}
