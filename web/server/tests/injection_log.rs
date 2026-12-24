//! That no value that a terminal is given is in the log, whatever goes wrong,
//! nor in an answer, the database or the activity. In a test binary of its own,
//! which has the whole process's log to itself.

use axum::http::{Method, StatusCode};
use chrono::Utc;
use serde_json::{json, Value};
use tracing::Level;
use triple_c_web::injection;
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::log::Log;

const MARKER: &str = "marker-5c0e";

#[tokio::test(flavor = "multi_thread")]
async fn values_are_in_no_log_error_or_debug_text() {
    let log = Log::capture(Level::TRACE);
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    let mut ids: Vec<Uuid> = Vec::new();
    for (name, value) in [
        ("key", json!({ "anthropic_api_key": { "key": MARKER } })),
        (
            "env",
            json!({ "env": { "variable": "MINE", "value": MARKER } }),
        ),
        (
            "git",
            json!({ "git": { "host": "git.example.com", "username": "u", "token": MARKER } }),
        ),
    ] {
        let body = json!({ "scope": "user", "name": name, "value": value });
        let reply = ann.send(Method::POST, "/api/secrets", Some(body)).await;
        ids.push(serde_json::from_value(reply.json()["id"].clone()).unwrap());
    }
    let new = json!({ "name": "box", "size_id": site.size, "secret_ids": ids, "script": "make" });
    // The set-up terminal is tried in vain, too.
    site.setup.fake.tmux().broken = Some("new-session");
    let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
    let id: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
    let system = triple_c_web::systems::SystemId(id);
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "done");
    worker.stop().await;

    let path = format!("/api/systems/{id}/terminals");
    let terminal = json!({ "kind": "claude", "name": "work" });
    let mut answers = String::new();
    for (broken, lost, status) in [
        (None, None, StatusCode::CREATED),
        (Some("new-session"), None, StatusCode::SERVICE_UNAVAILABLE),
        (Some("git"), None, StatusCode::SERVICE_UNAVAILABLE),
        (None, Some("new-session"), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        {
            let mut tmux = site.setup.fake.tmux();
            (tmux.broken, tmux.lost) = (broken, lost);
        }
        let reply = ann.send(Method::POST, &path, Some(terminal.clone())).await;
        assert_eq!(reply.status, status);
        answers += reply.text();
    }
    let given = injection::for_terminal(site.state(), site.setup.ann, system, Utc::now()).await;
    let given = given.unwrap();
    assert!(given.env.iter().any(|pair| pair.contains(MARKER)));
    tracing::info!("{given:?} {given:#?}");
    answers += ann.get(&format!("/api/systems/{id}/secrets")).await.text();

    assert!(site
        .setup
        .fake
        .tmux()
        .environments
        .concat()
        .join(" ")
        .contains(MARKER));
    let text = log.take();
    assert!(text.contains("Injected"), "nothing was logged");
    assert!(!text.contains(MARKER), "it is in the log");
    assert!(!answers.contains(MARKER), "{answers}");
    for table in [
        "jobs",
        "activity",
        "systems",
        "system_secrets",
        "secrets",
        "machines",
    ] {
        let rows = format!("SELECT coalesce(jsonb_agg(to_jsonb(t)), '[]') FROM {table} t");
        let rows: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
            .fetch_one(site.pool())
            .await
            .unwrap();
        assert!(!rows.to_string().contains(MARKER), "{table}");
    }
    site.finish().await;
}
