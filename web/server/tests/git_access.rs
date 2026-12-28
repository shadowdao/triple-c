//! Git tokens on a system. What the shell there makes of them is tested in
//! `web/e2e`.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

use common::terminals::Setup;
use common::{version, Client};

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
    let body = json!({ "secret_ids": ids, "version": version(ann, &path).await });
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
            let is_of_root = ["triple-c-settings", "triple-c-pages"];
            let is_of_root = is_of_root.contains(&&**command.last().unwrap());
            assert_eq!(user, if is_of_root { "root" } else { "claude" });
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
async fn no_terminal_starts_beside_old_git_tokens() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let one = secret(&ann, "one", "example.com", MARKER).await;
    choose(&setup, &ann, &[one]).await;
    setup.fake.tmux().broken = Some("git");
    let reply = ann.send(Method::POST, &setup.path(), new()).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!reply.text().contains(MARKER) && !reply.text().contains("it is broken"));
    assert!(reply.text().contains("old git tokens"), "{}", reply.text());
    // Also when there are no new ones.
    choose(&setup, &ann, &[]).await;
    let reply = ann.send(Method::POST, &setup.path(), new()).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(setup.fake.tmux().sessions.is_empty());
    setup.finish().await;
}

/// Whatever keeps git from having them.
#[tokio::test(flavor = "multi_thread")]
async fn without_git_access_a_terminal_starts_and_says_why() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let one = secret(&ann, "one", "example.com", MARKER).await;
    choose(&setup, &ann, &[one]).await;
    for (code, why) in [
        (3, "~/.gitconfig"),
        (4, "~/.gitconfig.lock"),
        (5, "no git"),
        (6, "/dev/shm"),
    ] {
        setup.fake.tmux().git_exit = Some(code);
        let reply = ann.send(Method::POST, &setup.path(), new()).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let problem = reply.json()["git_problem"].as_str().unwrap().to_owned();
        assert!(problem.contains(why), "{problem}");
        assert!(!problem.contains(MARKER) && !problem.contains("it is broken"));
    }
    assert_eq!(setup.fake.tmux().sessions.len(), 4);
    setup.fake.tmux().git_exit = None;
    let reply = ann.send(Method::POST, &setup.path(), new()).await;
    assert_eq!(reply.json()["git_problem"], Value::Null);
    setup.finish().await;
}

/// They would not fit into one variable. Encoded, each has three times 4 KiB.
#[tokio::test(flavor = "multi_thread")]
async fn git_tokens_that_do_not_fit_are_withheld() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let mut ids = Vec::new();
    for n in 0..9 {
        let host = format!("{n}.example.com");
        ids.push(secret(&ann, &n.to_string(), &host, &"/".repeat(4 * 1024)).await);
    }
    // After them, and small.
    ids.push(secret(&ann, "z", "z.example.com", "x").await);
    choose(&setup, &ann, &ids).await;
    let path = format!("/api/systems/{}/secrets", setup.system.0);
    let listed = ann.get(&path).await.json();
    let withheld = listed["secrets"].as_array().unwrap().iter();
    let withheld: Vec<Option<&str>> = withheld.map(|s| s["withheld"].as_str()).collect();
    assert!(withheld[7].unwrap().contains("96 KiB"), "{withheld:?}");
    assert_eq!(withheld.iter().flatten().count(), 2, "{withheld:?}");
    setup.terminal().await;
    let git = setup.fake.tmux().git.clone().unwrap();
    assert_eq!(git.lines().count(), 8);
    assert!(git.ends_with("https://a%40b:x@z.example.com\n"));
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_logins_for_one_host() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let first = secret(&ann, "a", "Git.Example.com:443", "x1").await;
    let same = secret(&ann, "b", "git.example.com", "x2").await;
    let value = json!({ "git": { "host": "git.example.com", "username": "bot", "token": "x3" } });
    let body = json!({ "scope": "user", "name": "c", "value": value });
    let reply = ann.send(Method::POST, "/api/secrets", Some(body)).await;
    let other: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
    choose(&setup, &ann, &[first, same, other]).await;
    let path = format!("/api/systems/{}/secrets", setup.system.0);
    let listed = ann.get(&path).await.json();
    let of = |n: usize, field: &str| {
        listed["secrets"][n][field]
            .as_str()
            .unwrap_or("")
            .to_owned()
    };
    assert_eq!((of(0, "withheld"), of(0, "remark")), Default::default());
    assert!(of(1, "withheld").contains("same git host and user name"));
    assert_eq!(of(2, "withheld"), "");
    assert!(of(2, "remark").contains("comes first"), "{listed}");
    setup.terminal().await;
    let expected = "https://a%40b:x1@git.example.com\nhttps://bot:x3@git.example.com\n";
    assert_eq!(setup.fake.tmux().git.as_deref(), Some(expected));
    setup.finish().await;
}
