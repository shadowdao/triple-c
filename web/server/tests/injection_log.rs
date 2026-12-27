//! That no value that a terminal is given is in the log, whatever goes wrong,
//! nor in an answer, the database or the activity. In a test binary of its own,
//! which has the whole process's log to itself.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use serde_json::{json, Value};
use tracing::Level;
use triple_c_web::injection::{self, Choice};
use triple_c_web::terminals::Kind;
use uuid::Uuid;

mod common;

use common::aws::{Aws, GIVEN_SECRET, GIVEN_TOKEN, ID, SECRET};
use common::creation::Site;
use common::jobs::ended;
use common::log::Log;

const MARKER: &str = "marker-5c0e";

#[tokio::test(flavor = "multi_thread")]
async fn values_are_in_no_log_error_or_debug_text() {
    let log = Log::capture(Level::TRACE);
    let aws = Aws::start().await;
    let sts = aws.sts(Duration::from_secs(5));
    let site = Site::with_state(|_| {}, |_| {}, &[], |state| state.sts = sts.into()).await;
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
    let backend = json!({
        "scope": "user", "kind": "ollama_cloud", "name": "cloud", "model": "m",
        "key": format!("{MARKER}-backend"),
    });
    let backend = ann.send(Method::POST, "/api/backends", Some(backend));
    let backend = backend.await.json()["id"].clone();
    let new = json!({
        "name": "box", "size_id": site.size, "secret_ids": ids, "script": "make",
        "backend_id": backend,
    });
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
    let on_aws = json!({
        "scope": "user", "kind": "bedrock", "name": "aws", "region": "eu-central-1",
        "model": "eu.anthropic.claude-fake-v1", "key": format!("{ID}:{SECRET}"),
    });
    let on_aws = ann.send(Method::POST, "/api/backends", Some(on_aws)).await;
    let on_aws = json!({ "kind": "claude", "name": "work", "backend": on_aws.json()["id"] });
    for (lost, status) in [
        (None, StatusCode::CREATED),
        (Some("new-session"), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        site.setup.fake.tmux().lost = lost;
        let reply = ann.send(Method::POST, &path, Some(on_aws.clone())).await;
        assert_eq!(reply.status, status, "{}", reply.text());
        answers += reply.text();
    }
    site.setup.fake.tmux().lost = None;
    let given = injection::for_terminal(
        site.state(),
        site.setup.ann,
        system,
        Kind::Bash,
        Choice::OfSystem,
        None,
        Utc::now(),
    )
    .await;
    let given = given.unwrap();
    let key = format!("ANTHROPIC_AUTH_TOKEN={MARKER}-backend");
    assert!(given.env.iter().any(|pair| **pair == key));
    tracing::info!("{given:?} {given:#?}");
    answers += ann.get(&format!("/api/systems/{id}/secrets")).await.text();
    // A key that cannot be opened is reported.
    sqlx::query(
        "UPDATE backends SET address = 'https://192.0.2.7', kind = 'ollama'
         WHERE kind = 'ollama_cloud'",
    )
    .execute(site.pool())
    .await
    .unwrap();
    let reply = ann.send(Method::POST, &path, Some(terminal)).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    answers += reply.text();

    assert!(site
        .setup
        .fake
        .tmux()
        .environments
        .concat()
        .join(" ")
        .contains(MARKER));
    // Those for the shared memory, too, of which each terminal has its own, and those that
    // get credentials of AWS.
    let environments = site.setup.fake.tmux().environments.concat();
    let with = |start: &str| -> Vec<String> {
        let each = environments.iter();
        let each = each.filter_map(|pair| pair.strip_prefix(start));
        each.map(String::from).collect()
    };
    let mut secrets = with("TRIPLE_C_MEMORY_TOKEN=tcwm_");
    assert_eq!(secrets.len(), 5);
    let proofs = with("AWS_CONTAINER_AUTHORIZATION_TOKEN=Bearer tcwb_");
    assert_eq!(proofs.len(), 2);
    secrets.extend(proofs);
    secrets.extend([GIVEN_SECRET, GIVEN_TOKEN, SECRET].map(String::from));
    let has_one = |text: &str| secrets.iter().any(|secret| text.contains(secret));
    let commands = format!("{:?}", site.setup.fake.tmux().commands);
    assert!(!has_one(&commands), "it is in a command");
    assert!(!has_one(&answers), "{answers}");
    let text = log.take();
    assert!(!has_one(&text), "it is in the log");
    assert!(text.contains("Injected"), "nothing was logged");
    // Which terminal has which credentials is there, by what AWS knows them by.
    assert!(text.contains("has credentials ASIAFAKE1 of AWS until"));
    assert!(text.contains("cannot open backend"), "nothing was logged");
    assert!(!text.contains(MARKER), "it is in the log");
    assert!(!answers.contains(MARKER), "{answers}");
    for table in [
        "jobs",
        "activity",
        "systems",
        "system_secrets",
        "secrets",
        "backends",
        "machines",
        "terminal_credentials",
    ] {
        let rows = format!("SELECT coalesce(jsonb_agg(to_jsonb(t)), '[]') FROM {table} t");
        let rows: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
            .fetch_one(site.pool())
            .await
            .unwrap();
        assert!(!rows.to_string().contains(MARKER), "{table}");
        assert!(!has_one(&rows.to_string()), "{table}");
    }
    site.finish().await;
}
