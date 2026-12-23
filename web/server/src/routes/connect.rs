//! Where the connectors of systems call in.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::response::Response;
use chrono::Utc;
use tokio::sync::OwnedSemaphorePermit;

use super::limit::ConnectLimit;
use crate::error::ApiError;
use crate::systems::{self, CredentialId, Presented, SystemId};
use crate::AppState;

/// An attempt to connect that was let in. It counts as a failure of its
/// address when it is dropped, unless it was [excused](Attempt::excuse), and
/// only then gives up its place.
struct Attempt {
    limit: Arc<ConnectLimit>,
    refused: Arc<AtomicU64>,
    address: Option<IpAddr>,
    is_failure: bool,
    _place: OwnedSemaphorePermit,
}

impl Attempt {
    /// It succeeded, or the service is to blame.
    fn excuse(mut self) {
        self.is_failure = false;
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if self.is_failure {
            tracing::debug!("connection refused: the credential is not good");
            self.limit.failed(self.address, Instant::now());
            self.refused.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Which system a request to an [`crate::auth::Access::Connector`] route comes
/// from. Every refusal is the same, except of what is over the limit.
///
/// What a web page can make a visitor's browser send is refused before the
/// limits and does not count towards them: it would keep out the systems
/// behind the visitor's address. That is anything with an `Origin` or `Cookie`
/// header, or without `Authorization`. So is what is no WebSocket, which must
/// not use up a token.
pub(crate) async fn admit(
    state: &AppState,
    method: &Method,
    headers: &HeaderMap,
    address: Option<IpAddr>,
) -> Result<(SystemId, CredentialId, systems::State), ApiError> {
    let refuse = |error, reason| {
        tracing::debug!("connection refused: {reason}");
        state.refused_connections.fetch_add(1, Ordering::Relaxed);
        error
    };
    if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
        return Err(refuse(ApiError::Unauthenticated, "it is from a browser"));
    }
    if !is_websocket(method, headers) {
        return Err(refuse(ApiError::Unauthenticated, "it is no WebSocket"));
    }
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    let Some(first) = authorization.next() else {
        return Err(refuse(ApiError::Unauthenticated, "it has no credential"));
    };

    let place = state
        .connect_limit
        .admit(address, Instant::now())
        .map_err(|wait| refuse(ApiError::TooMany(wait), "too many attempts"))?;
    let attempt = Attempt {
        limit: state.connect_limit.clone(),
        refused: state.refused_connections.clone(),
        address,
        is_failure: true,
        _place: place,
    };
    let presented = match authorization.next() {
        None => first.to_str().ok().and_then(Presented::parse),
        Some(_) => None,
    };
    let presented = presented.ok_or(ApiError::Unauthenticated)?;
    // In a task of its own, which goes on if the client hangs up. Otherwise
    // hanging up early would hide a failure, or make a good machine fail.
    let pool = state.pool.clone();
    let judged = tokio::spawn(async move {
        let found = systems::authenticate(&pool, presented, address, Utc::now()).await;
        if !matches!(found, Ok(None)) {
            attempt.excuse();
        }
        found
    });
    let found = judged.await.context("an attempt to connect broke off")??;
    found.ok_or(ApiError::Unauthenticated)
}

/// Whether a request asks for a WebSocket, as [`WebSocketUpgrade`] sees it.
fn is_websocket(method: &Method, headers: &HeaderMap) -> bool {
    let value = |name| headers.get(name).map_or(&b""[..], HeaderValue::as_bytes);
    let connection = value(header::CONNECTION).to_ascii_lowercase();
    *method == Method::GET
        && connection.windows(7).any(|part| part == b"upgrade")
        && value(header::UPGRADE).eq_ignore_ascii_case(b"websocket")
        && value(header::SEC_WEBSOCKET_VERSION) == b"13"
        && headers.contains_key(header::SEC_WEBSOCKET_KEY)
}

/// Logs, once in every `period`, how many connections were refused in it, if
/// there were any. `count` is [`AppState::refused_connections`]. Never returns.
pub async fn report_refused(count: Arc<AtomicU64>, period: Duration) {
    super::report(count, period, "connections from machines refused").await
}

/// Nothing is done with a connection yet: it is closed.
pub async fn connect(
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let upgrade = upgrade.map_err(|_| ApiError::Invalid("this is not a WebSocket".into()))?;
    Ok(upgrade.on_upgrade(async |mut socket| {
        // If it is gone already, that is as good.
        let _ = socket.send(Message::Close(None)).await;
    }))
}
