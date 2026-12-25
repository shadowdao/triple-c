//! The agents in terminals, as `/mcp` sees them.

use axum::body::Body;
use axum::http::{header, Method, Request};
use axum::Router;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::auth::terminal;
use triple_c_web::systems::SystemId;
use triple_c_web::terminals::TerminalId;
use uuid::Uuid;

use super::enrol::add_system;
use super::{send, Reply};

/// Claude in one terminal.
#[derive(Clone)]
pub struct Agent {
    router: Router,
    pub owner: Uuid,
    pub system: SystemId,
    pub terminal: TerminalId,
    pub credential: String,
}

impl Agent {
    /// In a new terminal on a new system of `owner`.
    pub async fn new(router: &Router, pool: &PgPool, owner: Uuid) -> Agent {
        let system = add_system(pool, owner, &format!("box-{}", Uuid::new_v4())).await;
        Agent::on(router, pool, owner, system, Utc::now()).await
    }

    pub async fn on(
        router: &Router,
        pool: &PgPool,
        owner: Uuid,
        system: SystemId,
        now: DateTime<Utc>,
    ) -> Agent {
        let terminal = TerminalId(Uuid::new_v4());
        let credential = terminal::create(pool, owner, system, terminal, now).await;
        Agent {
            router: router.clone(),
            owner,
            system,
            terminal,
            credential: credential.unwrap().expose().into(),
        }
    }

    pub fn request(&self, body: impl Into<Body>) -> Request<Body> {
        mcp(&format!("Bearer {}", self.credential), body)
    }

    /// Sends a body as it is.
    pub async fn send(&self, body: impl Into<Body>) -> Reply {
        send(&self.router, self.request(body)).await
    }

    pub async fn ask(&self, method: &str, params: Value) -> Reply {
        self.send(message(method, params).to_string()).await
    }
}

pub fn mcp(authorization: &str, body: impl Into<Body>) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::AUTHORIZATION, authorization)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .body(body.into())
        .unwrap()
}

pub fn message(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
}
