//! Git tokens on a system. What the shell there makes of them is tested in
//! `web/e2e`.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

use common::terminals::Setup;
use common::Client;

const MARKER: &str = "marker-5c0e";

async fn secret(ann: &Client, name: &str, host: &str, token: &str) -> Uuid {
    let value = json!({ "git": { "host": host, "username": "a@b", "token": token } });
    let body = json!({ "scope": "user", "name": name, "value": value });
    let reply = ann.send(Method::POST, "/api/secrets", Some(body)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

async fn choose(setup: &Setup, ann: &Client, ids: &[Uuid]) {
    let path = format!("/api/systems/{}/secrets", setup.system.0);
    let body = json!({ "secret_ids": ids });
    let reply = ann.send(Method::PUT, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

fn new() -> Option<Value> {
    Some(json!({ "kind": "bash", "name": "work" }))
}

#[tokio::test(flavor = "multi_thread")]
async fn git_tokens_are_in_no_argument() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let one = secret(&ann, "one", "git.example.com:8443", &format!("{MARKER}/1")).await;
    let two = secret(&ann, "two", "example.org", MARKER).await;
    choose(&setup, &ann, &[two, one]).await;

    let terminal = setup.terminal().await;

    let expected = format!(
        "https://a%40b:{MARKER}%2F1@git.example.com:8443\nhttps://a%40b:{MARKER}@example.org\n"
    );
    {
        let tmux = setup.fake.tmux();
        assert_eq!(tmux.git.as_ref(), Some(&expected));
        // The terminal finds them in the file.
        let env = &tmux.sessions[&terminal.to_string()].env;
        assert_eq!(*env, ["TERM=xterm-256color"]);
        let each = tmux.commands.iter().zip(&tmux.environments);
        let mut order = Vec::new();
        for ((user, command), env) in each {
            assert_eq!(user, "claude");
            assert!(!command.join(" ").contains(MARKER), "{command:?}");
            if env.join(" ").contains(MARKER) {
                order.push("git");
            } else if command.contains(&"new-session".into()) {
                order.push("terminal");
            }
        }
        assert_eq!(order, ["git", "terminal"]);
    }
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_git_token_is_removed() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let one = secret(&ann, "one", "example.com", "x1").await;
    let two = secret(&ann, "two", "example.org", "x2").await;
    choose(&setup, &ann, &[one, two]).await;
    setup.terminal().await;
    let git = || setup.fake.tmux().git.clone();
    assert_eq!(git().unwrap().lines().count(), 2);

    choose(&setup, &ann, &[two]).await;
    setup.terminal().await;
    assert_eq!(git().unwrap(), "https://a%40b:x2@example.org\n");

    let path = format!("/api/secrets/{two}");
    ann.send(Method::DELETE, &path, None).await;
    setup.terminal().await;
    assert_eq!(git(), None);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_its_git_tokens_no_terminal_starts() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let one = secret(&ann, "one", "example.com", MARKER).await;
    choose(&setup, &ann, &[one]).await;
    setup.fake.tmux().broken = Some("git");
    let reply = ann.send(Method::POST, &setup.path(), new()).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!reply.text().contains(MARKER) && !reply.text().contains("it is broken"));
    // Also when the old ones could not be taken away.
    choose(&setup, &ann, &[]).await;
    let reply = ann.send(Method::POST, &setup.path(), new()).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(setup.fake.tmux().sessions.is_empty());
    setup.finish().await;
}

/// They would not fit into one variable.
#[tokio::test(flavor = "multi_thread")]
async fn git_tokens_have_a_limit() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let long = secret(&ann, "one", "example.com", &"/".repeat(33 * 1024)).await;
    choose(&setup, &ann, &[long]).await;
    let reply = ann.send(Method::POST, &setup.path(), new()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(setup.fake.tmux().sessions.is_empty());
    setup.finish().await;
}
