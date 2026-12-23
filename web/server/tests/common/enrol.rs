//! Systems, and machines that enrol as one.

use std::net::SocketAddr;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use triple_c_web::serve::Peer;
use triple_c_web::systems::{self, CredentialId, Presented, State, SystemId};
use uuid::Uuid;

use super::{send, Reply};

/// What a request that was let in gets from [`connect`], which cannot become
/// a WebSocket.
pub const ADMITTED: StatusCode = StatusCode::BAD_REQUEST;

/// A credential as a connector makes it.
pub fn new_credential() -> String {
    let bytes = [Uuid::new_v4().into_bytes(), Uuid::new_v4().into_bytes()].concat();
    URL_SAFE_NO_PAD.encode(bytes)
}

pub async fn add_system(pool: &PgPool, owner: Uuid, name: &str) -> SystemId {
    let mut tx = pool.begin().await.unwrap();
    let system = systems::create(&mut tx, owner, name).await.unwrap();
    tx.commit().await.unwrap();
    system.id
}

pub async fn new_token(pool: &PgPool, system: SystemId) -> String {
    let mut tx = pool.begin().await.unwrap();
    let token = systems::new_enrolment(&mut tx, system).await.unwrap();
    tx.commit().await.unwrap();
    token.expose().into()
}

pub fn with_token(token: &str, credential: &str) -> String {
    format!("Triple-C-Enrol {token}.{credential}")
}

pub fn with_credential(credential: &str) -> String {
    format!("Triple-C {credential}")
}

pub type Found = Option<(SystemId, CredentialId, State)>;

/// What the service makes of this `Authorization` header at `now`.
pub async fn authenticate_at(pool: &PgPool, authorization: &str, now: DateTime<Utc>) -> Found {
    let presented = Presented::parse(authorization).expect("not in the right form");
    let caller = systems::authenticate(pool, presented, None, now).await;
    let caller = caller.unwrap();
    caller.map(|caller| (caller.system, caller.credential, caller.state))
}

pub async fn authenticate(pool: &PgPool, authorization: &str) -> Found {
    authenticate_at(pool, authorization, Utc::now()).await
}

/// Enrols a machine as `system`, and returns its credential.
pub async fn enrol(pool: &PgPool, system: SystemId) -> (String, CredentialId, State) {
    let token = new_token(pool, system).await;
    let credential = new_credential();
    let found = authenticate(pool, &with_token(&token, &credential)).await;
    let (as_system, id, state) = found.expect("the enrolment was refused");
    assert_eq!(as_system, system);
    (credential, id, state)
}

/// What makes a request ask for a WebSocket.
pub fn upgrade_headers() -> HeaderMap {
    let headers = [
        (header::CONNECTION, "Upgrade"),
        (header::UPGRADE, "websocket"),
        (header::SEC_WEBSOCKET_VERSION, "13"),
        (header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ=="),
    ];
    let headers = headers.map(|(name, value)| (name, value.parse().unwrap()));
    headers.into_iter().collect()
}

/// `GET /connect` from `address` with exactly these headers.
pub async fn connect_with(router: &Router, address: &str, headers: HeaderMap) -> Reply {
    let mut request = Request::get("/connect").body(Body::empty()).unwrap();
    *request.headers_mut() = headers;
    let peer = Peer(SocketAddr::new(address.parse().unwrap(), 40000));
    request.extensions_mut().insert(peer);
    send(router, request).await
}

pub async fn connect(router: &Router, address: &str, authorization: &str) -> Reply {
    let mut headers = upgrade_headers();
    headers.insert(header::AUTHORIZATION, authorization.parse().unwrap());
    connect_with(router, address, headers).await
}
