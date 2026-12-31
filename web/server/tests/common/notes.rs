//! The agents in terminals, as `/mcp` sees them.

use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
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
        let credential = terminal::create(pool, owner, system, terminal, None, now).await;
        Agent {
            router: router.clone(),
            owner,
            system,
            terminal,
            credential: credential.unwrap().expose().into(),
        }
    }

    /// In a terminal that the service started with this credential.
    pub fn started(
        router: &Router,
        owner: Uuid,
        system: SystemId,
        terminal: TerminalId,
        credential: &str,
    ) -> Agent {
        Agent {
            router: router.clone(),
            owner,
            system,
            terminal,
            credential: credential.into(),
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

/// What a tool answered.
#[derive(Debug, Clone)]
pub struct Told {
    pub is_error: bool,
    pub said: Value,
}

impl Told {
    #[track_caller]
    pub fn done(self) -> Value {
        assert!(!self.is_error, "{}", self.said);
        self.said
    }

    /// Why it was refused.
    #[track_caller]
    pub fn refused(self) -> String {
        assert!(self.is_error, "{}", self.said);
        self.said["error"].as_str().unwrap().into()
    }

    /// The IDs of what was found, in its order.
    #[track_caller]
    pub fn found(self) -> Vec<Uuid> {
        let said = self.done();
        let notes = said["notes"].as_array().unwrap();
        notes.iter().map(|note| id_of(&note["id"])).collect()
    }
}

pub fn id_of(value: &Value) -> Uuid {
    value.as_str().unwrap().parse().unwrap()
}

pub fn told(reply: &Reply) -> Told {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let answer = reply.json();
    let content = &answer["result"]["content"];
    assert_eq!(content.as_array().unwrap().len(), 1, "{answer}");
    Told {
        is_error: answer["result"]["isError"].as_bool().unwrap_or(false),
        said: serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap(),
    }
}

impl Agent {
    pub async fn call(&self, tool: &str, arguments: Value) -> Reply {
        let params = json!({
            "name": tool,
            "arguments": arguments,
            "_meta": { "claudecode/toolUseId": "toolu_1", "progressToken": 2 },
        });
        self.ask("tools/call", params).await
    }

    /// Tries again if the service is busy, as it asks for: so can a slow computer make it.
    pub async fn tool(&self, tool: &str, arguments: Value) -> Told {
        let mut reply = self.call(tool, arguments.clone()).await;
        for _ in 0..5 {
            if reply.status != StatusCode::SERVICE_UNAVAILABLE {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            reply = self.call(tool, arguments.clone()).await;
        }
        told(&reply)
    }

    pub async fn search(&self, words: &str) -> Vec<Uuid> {
        self.tool("search_notes", json!({ "words": words }))
            .await
            .found()
    }

    /// A new own note.
    pub async fn write(&self, title: &str, text: &str) -> Uuid {
        let note = json!({ "title": title, "text": text });
        id_of(&self.tool("write_note", note).await.done()["id"])
    }

    pub async fn read(&self, id: Uuid) -> Told {
        self.tool("read_note", json!({ "id": id })).await
    }

    /// The same agent on a new service, which has counted nothing yet.
    pub fn afresh(&self, pool: &PgPool) -> Agent {
        Agent {
            router: super::router_on(pool),
            ..self.clone()
        }
    }
}

pub async fn add_team(pool: &PgPool, name: &str, group: &str, managers: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO teams (id, name, oidc_group, manager_group) VALUES ($1, $2, $3, $4)")
        .bind(id)
        .bind(name)
        .bind(group)
        .bind(managers)
        .execute(pool)
        .await
        .unwrap();
    id
}

/// A note of a team, as `publisher` would have published it.
pub async fn add_team_note(
    pool: &PgPool,
    team: Uuid,
    publisher: Uuid,
    title: &str,
    text: &str,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO notes (id, team_id, title, text, by_user, by_agent, published_by, created_at,
             changed_at)
         VALUES ($1, $2, $3, $4, $5, true, $5, now(), now())",
    )
    .bind(id)
    .bind(team)
    .bind(title)
    .bind(text)
    .bind(publisher)
    .execute(pool)
    .await
    .unwrap();
    id
}
