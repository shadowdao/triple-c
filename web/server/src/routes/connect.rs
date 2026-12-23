//! Where the connectors of systems call in.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use chrono::Utc;

use crate::error::ApiError;
use crate::systems::{self, CredentialId, Presented, SystemId};
use crate::AppState;

/// Which system a request to an [`crate::auth::Access::Connector`] route comes
/// from. Every refusal is the same, except of what is over the limit.
///
/// What a web page can make a visitor's browser send is refused before the
/// limits and does not count towards them: it would keep out the systems
/// behind the visitor's address. That is anything with an `Origin` or `Cookie`
/// header, or without `Authorization`.
pub(crate) async fn admit(
    state: &AppState,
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
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    let Some(first) = authorization.next() else {
        return Err(refuse(ApiError::Unauthenticated, "it has no credential"));
    };

    let limit = &state.connect_limit;
    let _place = limit
        .admit(address, Instant::now())
        .map_err(|wait| refuse(ApiError::TooMany(wait), "too many attempts"))?;
    let presented = match authorization.next() {
        None => first.to_str().ok().and_then(Presented::parse),
        Some(_) => None,
    };
    let found = match presented {
        // An error here is the service's, and no failure of the machine's.
        Some(presented) => {
            systems::authenticate(&state.pool, presented, address, Utc::now()).await?
        }
        None => None,
    };
    found.ok_or_else(|| {
        limit.failed(address, Instant::now());
        refuse(ApiError::Unauthenticated, "the credential is not good")
    })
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
