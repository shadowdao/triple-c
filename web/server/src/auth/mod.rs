//! Who is asking, and whether they may use a route.
//!
//! [`guard`] wraps every route and runs before its handler. Whether the user
//! may see the object a route names is the data functions' decision: they
//! take the [`CurrentUser`] and answer "not found" for what is not theirs.

use std::net::IpAddr;

use anyhow::anyhow;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, Method, StatusCode};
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

mod authority;
pub mod oidc;
pub mod policy;
pub mod session;

pub use authority::authorize_change;
use session::{FoundSession, SessionToken};

/// Who may use a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Public,
    SignedIn,
    Admin,
    /// A system's connector, which proves itself with a credential of its own
    /// and never with a session. A browser is refused.
    Connector,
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

/// What [`guard`] enforces for one route.
#[derive(Clone)]
pub(crate) struct Rule {
    pub state: AppState,
    pub method: Method,
    pub access: Access,
    pub is_use: bool,
}

/// Lets a request through to its handler only if it follows the route's
/// rule. The handler finds the [`CurrentUser`] and [`SessionToken`] in the
/// request's extensions, or on an [`Access::Connector`] route what
/// [`crate::systems::authenticate`] found.
pub(crate) async fn guard(
    State(rule): State<Rule>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    // A connector has no origin to name, and is refused if it does.
    if rule.access != Access::Connector
        && needs_origin(&request)
        && !same_origin(request.headers(), &rule.state.config.public_url)
    {
        return Err(ApiError::Forbidden);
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
    if rule.access == Access::Connector {
        let (caller, key) =
            connect::admit(&rule.state, request.method(), request.headers(), address).await?;
        request.extensions_mut().insert(caller);
        request.extensions_mut().insert(key);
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
        if rule.access == Access::Admin && !user.is_admin {
            return Err(ApiError::Forbidden);
        }
        user.address = address;
        request.extensions_mut().insert::<SessionToken>(token);
        request.extensions_mut().insert::<CurrentUser>(user);
    }
    Ok(next.run(request).await)
}

/// Whether another site could do harm by making a browser send this.
fn needs_origin(request: &Request) -> bool {
    let is_websocket = request
        .headers()
        .get_all(header::UPGRADE)
        .iter()
        .any(|value| {
            let value = value.as_bytes().to_ascii_lowercase();
            value.windows(9).any(|part| part == b"websocket")
        });
    is_websocket || !matches!(*request.method(), Method::GET | Method::HEAD)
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
