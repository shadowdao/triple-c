//! The terminal that sets a new machine up, and that a machine is ready
//! whatever becomes of it.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::creation::Site;
use common::enrol::add_system;
use common::jobs::{ended, expire_leases};
use common::machine::until;
use common::proxmox::FIRST;
use common::terminals::Setup;
use common::Client;

const SCRIPT: &str = "echo 'hello $USER'\nmake\n";

fn repos() -> Value {
    json!([
        { "url": "https://git.example.com/team/app.git", "branch": "main", "folder": "app" },
        { "url": "https://git.example.com/docs", "branch": null, "folder": "docs" },
    ])
}

/// Ann asks for the system "box" with all of this.
async fn create(site: &Site, ann: &Client, more: Value) -> SystemId {
    let mut new = json!({ "name": "box", "size_id": site.size });
    new.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    SystemId(serde_json::from_value(reply.json()["id"].clone()).unwrap())
}

/// How many times a terminal was to be started.
fn starts(site: &Site) -> usize {
    let tmux = site.setup.fake.tmux();
    let is_start = |(_, command): &&(String, Vec<String>)| command.contains(&"new-session".into());
    tmux.commands.iter().filter(is_start).count()
}

async fn recorded(site: &Site) -> Vec<Value> {
    sqlx::query_scalar("SELECT detail FROM activity WHERE action = 'create_terminal'")
        .fetch_all(site.pool())
        .await
        .unwrap()
}

/// The machine is as good as any, and its set-up terminal is the only one.
async fn assert_set_up(site: &Site, system: SystemId) {
    site.assert_whole(system, FIRST, "").await;
    let terminal = {
        let tmux = site.setup.fake.tmux();
        assert_eq!(tmux.sessions.len(), 1);
        let (id, session) = tmux.sessions.iter().next().unwrap();
        assert_eq!((&*session.kind, &*session.name), ("setup", "Setup"));
        id.clone()
    };
    let expected = json!({ "terminal": terminal, "kind": "setup" });
    assert_eq!(recorded(site).await, [expected]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_machine_is_set_up_with_its_secrets() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    let secret = async |name: &str, value: Value| -> Uuid {
        let body = json!({ "scope": "user", "name": name, "value": value });
        let reply = ann.send(Method::POST, "/api/secrets", Some(body)).await;
        serde_json::from_value(reply.json()["id"].clone()).unwrap()
    };
    let env = json!({ "env": { "variable": "MINE", "value": "marker" } });
    let git = json!({ "git": { "host": "git.example.com", "username": "u", "token": "marker" } });
    let ids = [secret("env", env).await, secret("git", git).await];
    let more = json!({ "secret_ids": ids, "repos": repos(), "script": SCRIPT });

    let system = create(&site, &ann, more).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));

    assert_set_up(&site, system).await;
    {
        let tmux = site.setup.fake.tmux();
        let session = tmux.sessions.values().next().unwrap();
        let variable = |name: &str| {
            let is_it = |pair: &&String| pair.starts_with(&format!("{name}="));
            let pair = session.env.iter().find(is_it).expect(name);
            pair[name.len() + 1..].to_owned()
        };
        assert_eq!(variable("MINE"), "marker");
        assert_eq!(variable("TRIPLE_C_SETUP_SCRIPT"), SCRIPT);
        let given: Value = serde_json::from_str(&variable("TRIPLE_C_SETUP_REPOS")).unwrap();
        assert_eq!(given, repos());
        assert_eq!(
            tmux.git.as_deref(),
            Some("https://u:marker@git.example.com\n")
        );
        assert_eq!(session.inner[..2], ["bash", "-c"]);
        for (_, command) in &tmux.commands {
            for text in ["marker", "git.example.com", "hello"] {
                assert!(!command.join(" ").contains(text), "{command:?}");
            }
        }
    }
    let data: Value = sqlx::query_scalar("SELECT data FROM jobs")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert!(!data.to_string().contains("marker"), "{data}");
    // The owner sees it among their terminals.
    let path = format!("/api/systems/{}/terminals", system.0);
    assert_eq!(ann.get(&path).await.json()[0]["kind"], "setup");
    worker.stop().await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_to_set_up_is_nothing_done() {
    let site = Site::new().await;
    site.created("box").await;
    assert_eq!(starts(&site), 0);
    site.finish().await;
}

/// The answer to the start is lost, or the service dies before it has one.
#[tokio::test(flavor = "multi_thread")]
async fn set_up_runs_once_for_each_machine() {
    for dies in [false, true] {
        let site = Site::new().await;
        let ann = site.setup.ann().await;
        if !dies {
            site.setup.fake.tmux().lost = Some("new-session");
        }
        let system = create(&site, &ann, json!({ "script": SCRIPT })).await;
        let worker = site.worker();
        let worker = if dies {
            until(|| starts(&site) == 1).await;
            worker.kill().await;
            // As if nothing of it had been saved.
            sqlx::query(
                "UPDATE jobs SET state = 'waiting', step = 'set_up',
                     finished_at = NULL",
            )
            .execute(site.pool())
            .await
            .unwrap();
            sqlx::query("DELETE FROM activity WHERE action = 'create_terminal'")
                .execute(site.pool())
                .await
                .unwrap();
            expire_leases(site.pool()).await;
            site.worker()
        } else {
            worker
        };
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        assert_eq!(starts(&site), 1, "{dies}");
        assert_set_up(&site, system).await;
        worker.stop().await;
        site.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_is_ready_also_without_its_set_up() {
    // The last one fails before anything is changed on the system.
    for broken in ["new-session", "git", "its secrets"] {
        let site = Site::new().await;
        let ann = site.setup.ann().await;
        site.setup.fake.tmux().broken = Some(broken);
        let value = json!({ "env": { "variable": "MINE", "value": "x" } });
        let secret = json!({ "scope": "user", "name": "mine", "value": value });
        let secret = ann.send(Method::POST, "/api/secrets", Some(secret)).await;
        if broken == "its secrets" {
            // Not what its value says.
            sqlx::query(r#"UPDATE secrets SET meta = '{"variable": "OTHER"}'"#)
                .execute(site.pool())
                .await
                .unwrap();
        }
        let ids = [&secret.json()["id"]];
        let more = json!({ "repos": repos(), "secret_ids": ids });
        let system = create(&site, &ann, more).await;
        let worker = site.worker();
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;
        let tries = if broken == "new-session" { 3 } else { 0 };
        assert_eq!(starts(&site), tries, "{broken}");
        site.assert_whole(system, FIRST, broken).await;
        let shown = site.shown(system).await;
        assert_eq!(
            (&shown["state"], &shown["error"]),
            (&json!("running"), &Value::Null)
        );
        assert_eq!(recorded(&site).await, [Value::Null; 0]);
        site.finish().await;
    }
}

/// While it is under way the machine is in use, and nothing goes back.
#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_that_takes_for_ever_does_not_undo_a_machine() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    site.setup.fake.tmux().broken = Some("new-session");
    let system = create(&site, &ann, json!({ "script": SCRIPT })).await;
    let worker = site.worker();
    until(|| starts(&site) == 1).await;
    worker.kill().await;
    sqlx::query(
        "UPDATE jobs SET step_since = now() - interval '3 days', state = 'waiting',
             step = 'set_up', finished_at = NULL",
    )
    .execute(site.pool())
    .await
    .unwrap();
    expire_leases(site.pool()).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

#[tokio::test]
async fn how_a_system_is_set_up_can_be_changed() {
    let setup = Setup::empty(|_| {}).await;
    let ann = setup.ann().await;
    let system = add_system(&setup.pool, setup.ann, "box").await;
    let path = format!("/api/systems/{}/setup", system.0);
    // As long as it may be, and as JSON makes it longest.
    let longest = "\u{1}".repeat(32 * 1024);
    for script in [json!(SCRIPT), json!(longest), json!(null)] {
        let body = json!({ "repos": repos(), "script": script });
        let reply = ann.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let shown = reply.json();
        assert_eq!((&shown["repos"], &shown["script"]), (&repos(), &script));
        assert!(shown["note"].as_str().unwrap().contains("no secrets"));
        let saved: (Value, Option<String>) =
            sqlx::query_as("SELECT repos, setup_script FROM systems")
                .fetch_one(&setup.pool)
                .await
                .unwrap();
        assert_eq!((saved.0, json!(saved.1)), (repos(), script));
    }
    for body in [
        json!({ "repos": [], "script": "x".repeat(32 * 1024 + 1) }),
        json!({ "repos": [{ "url": "https://u:hunter2@git.example.com/a", "folder": "a" }] }),
        json!({ "repos": [{ "url": "http://git.example.com/a", "folder": "a" }] }),
        json!({ "repos": [{ "url": "https://git.example.com/a", "folder": "../a" }] }),
        json!({ "repos": [], "scirpt": "" }),
    ] {
        let reply = ann.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
        assert!(!reply.text().contains("hunter2"));
    }
    let details: Vec<Value> = sqlx::query_scalar(
        "SELECT detail FROM activity WHERE action = 'change_set_up' ORDER BY id",
    )
    .fetch_all(&setup.pool)
    .await
    .unwrap();
    let detail = |script: bool| json!({ "repos": 2, "script": script });
    assert_eq!(details, [detail(true), detail(true), detail(false)]);
    setup.finish().await;
}

/// The same rules as for one that is there.
#[tokio::test]
async fn a_new_system_with_a_bad_choice_is_not_made() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    for (more, status) in [
        (
            json!({ "secret_ids": [Uuid::new_v4()] }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "repos": [{ "url": "ssh://git.example.com/a", "folder": "a" }] }),
            StatusCode::BAD_REQUEST,
        ),
        (json!({ "script": "\0" }), StatusCode::BAD_REQUEST),
    ] {
        let mut new = json!({ "name": "box", "size_id": site.size });
        new.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
        assert_eq!(reply.status, status, "{more}");
        let systems = common::sign_in::count(site.pool(), "systems").await;
        assert_eq!(systems, 0, "{more}");
    }
    site.finish().await;
}
