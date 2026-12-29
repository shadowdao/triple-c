//! The terminal that sets a new machine up, and that a machine is ready
//! whatever becomes of it.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::{MachineTiming, MachineWork};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::creation::{patient, Site};
use common::enrol::{add_system, enrol, with_credential};
use common::jobs::{ended, expire_leases, quick, Worker, HOUR};
use common::machine::{soon, until, Machine};
use common::proxmox::FIRST;
use common::terminals::Setup;
use common::{version, Client, Reply};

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
    let chosen: Value =
        sqlx::query_scalar("SELECT detail FROM activity WHERE action = 'choose_secrets'")
            .fetch_one(site.pool())
            .await
            .unwrap();
    assert_eq!(chosen, json!({ "own": ["env", "git"], "shared": [] }));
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
    for (broken, problem) in [
        ("new-session", "could not start"),
        ("git", "old git tokens"),
        ("ssh keys", "old SSH keys"),
    ] {
        let site = Site::new().await;
        let ann = site.setup.ann().await;
        site.setup.fake.tmux().broken = Some(broken);
        let system = create(&site, &ann, json!({ "repos": repos() })).await;
        let worker = site.worker();
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;
        let tries = if broken == "new-session" { 3 } else { 0 };
        assert_eq!(starts(&site), tries, "{broken}");
        assert_eq!(asked(&site.setup, "triple-c-git"), 3, "{broken}");
        site.assert_whole(system, FIRST, broken).await;
        let shown = site.shown(system).await;
        assert_eq!(
            (&shown["state"], &shown["error"]),
            (&json!("running"), &Value::Null)
        );
        // The owner sees that there is none, and why.
        let none = json!({ "terminal": null, "kind": "setup" });
        assert_eq!(recorded(&site).await, [none]);
        let result: String =
            sqlx::query_scalar("SELECT result FROM activity WHERE action = 'create_terminal'")
                .fetch_one(site.pool())
                .await
                .unwrap();
        assert_eq!(result, "failed");
        let shown = set_up(&ann, system).await;
        assert_eq!(shown["is_starting"], false);
        assert_eq!(shown["last"]["terminal"], Value::Null);
        let why = shown["last"]["problem"].as_str().unwrap();
        assert!(why.contains(problem), "{why}");
        site.finish().await;
    }
}

/// What does not reach it is no reason to go without.
#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_goes_without_what_it_cannot_have() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    let value = json!({ "env": { "variable": "MINE", "value": "x" } });
    let secret = json!({ "scope": "user", "name": "mine", "value": value });
    let secret = ann.send(Method::POST, "/api/secrets", Some(secret)).await;
    sqlx::query("UPDATE secrets SET sealed = '\\x01'")
        .execute(site.pool())
        .await
        .unwrap();
    site.setup.fake.tmux().git_exit = Some(4);
    let ids = [&secret.json()["id"]];
    let more = json!({ "script": SCRIPT, "secret_ids": ids });
    let system = create(&site, &ann, more).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    assert_set_up(&site, system).await;
    let last = set_up(&ann, system).await["last"].clone();
    assert!(last["terminal"].is_string(), "{last}");
    let problem = last["problem"].as_str().unwrap();
    assert!(problem.contains(".gitconfig.lock"), "{problem}");
    site.finish().await;
}

/// Ann's connected system with a script, and a worker for its jobs.
async fn with_script(set_up: Duration) -> (Setup, SystemId, Machine) {
    let timing = MachineTiming {
        set_up,
        ..patient()
    };
    let setup = Setup::empty(|state| state.machine_timing = timing).await;
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    sqlx::query("UPDATE systems SET setup_script = $1")
        .bind(SCRIPT)
        .execute(&setup.pool)
        .await
        .unwrap();
    (setup, system, machine)
}

fn worker(setup: &Setup) -> Worker {
    let work = Arc::new(MachineWork(setup.state.clone()));
    Worker::start(&setup.pool, work, quick())
}

/// The commands with this word that the machine was asked to run.
fn asked(setup: &Setup, word: &str) -> usize {
    let tmux = setup.fake.tmux();
    let each = tmux.commands.iter();
    each.filter(|(_, command)| command.iter().any(|of| of == word))
        .count()
}

/// What the owner sees of it.
async fn set_up(ann: &Client, system: SystemId) -> Value {
    let reply = ann.get(&format!("/api/systems/{}/setup", system.0)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

async fn run(ann: &Client, system: SystemId) -> Reply {
    let path = format!("/api/systems/{}/setup", system.0);
    let version = ann.get(&path).await.json()["version"].clone();
    // Whoever does not see the system has none.
    run_version(ann, system, version.as_str().unwrap_or_default()).await
}

async fn run_version(ann: &Client, system: SystemId, version: &str) -> Reply {
    let path = format!("/api/systems/{}/setup/run", system.0);
    let body = json!({ "version": version });
    ann.send(Method::POST, &path, Some(body)).await
}

/// Somebody else may have saved another script since they looked.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_set_up_that_was_seen_is_run_again() {
    let (setup, system, _machine) = with_script(HOUR).await;
    let ann = setup.ann().await;
    let path = format!("/api/systems/{}/setup", system.0);
    let seen = version(&ann, &path).await;
    let body = json!({ "repos": [], "script": "make other", "version": seen });
    let reply = ann.send(Method::PUT, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());

    let reply = run_version(&ann, system, seen.as_str().unwrap()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(
        reply.text().contains("changed meanwhile"),
        "{}",
        reply.text()
    );
    let path = format!("{path}/run");
    let reply = ann.send(Method::POST, &path, Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(set_up(&ann, system).await["is_starting"], false);
    assert_eq!(run(&ann, system).await.status, StatusCode::ACCEPTED);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_owner_can_run_the_set_up_again() {
    let (setup, system, machine) = with_script(HOUR).await;
    let ann = setup.ann().await;
    assert_eq!(set_up(&ann, system).await["last"], Value::Null);
    let mut before = Vec::new();
    for count in 1..=2 {
        assert_eq!(run(&ann, system).await.status, StatusCode::ACCEPTED);
        let shown = set_up(&ann, system).await;
        assert_eq!(shown["is_starting"], true);
        // Nobody has to wait for it to use the system.
        let path = format!("/api/systems/{}", system.0);
        assert_eq!(ann.get(&path).await.json()["state"], "running");
        assert_eq!(run(&ann, system).await.status, StatusCode::CONFLICT);
        let worker = worker(&setup);
        assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
        worker.stop().await;
        // A new one, beside the one of before.
        let mut there: Vec<String> = setup.fake.tmux().sessions.keys().cloned().collect();
        assert_eq!(there.len(), count);
        there.retain(|id| !before.contains(id));
        let shown = set_up(&ann, system).await;
        assert_eq!(shown["is_starting"], false);
        assert_eq!(shown["last"]["terminal"], there[0]);
        assert_eq!(shown["last"]["problem"], Value::Null);
        assert_eq!(shown["script"], SCRIPT);
        before.extend(there);
    }
    let actions: Vec<String> =
        sqlx::query_scalar("SELECT action FROM activity WHERE action LIKE '%set_up%' ORDER BY id")
            .fetch_all(&setup.pool)
            .await
            .unwrap();
    let once = ["run_set_up", "set_up_finished"];
    assert_eq!(actions, [once, once].concat());

    // Nor is it anybody else's.
    let bob = common::add_user(&setup.pool, "bob", true, &[]).await;
    let bob = setup.client(bob).await;
    assert_eq!(run(&bob, system).await.status, StatusCode::NOT_FOUND);

    drop(machine);
    until(|| !setup.state.hub.is_connected(system)).await;
    let reply = run(&ann, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("not connected"), "{}", reply.text());
    sqlx::query("UPDATE systems SET setup_script = NULL")
        .execute(&setup.pool)
        .await
        .unwrap();
    let reply = run(&ann, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("neither"), "{}", reply.text());
    setup.finish().await;
}

/// Tries that could not be made do not count, however many they are.
#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_waits_until_there_is_room() {
    let (setup, system, _machine) = with_script(HOUR).await;
    let ann = setup.ann().await;
    let there: Vec<Uuid> = (0..20).map(|_| Uuid::new_v4()).collect();
    there.iter().for_each(|terminal| setup.fake.add(*terminal));
    run(&ann, system).await;
    let worker = worker(&setup);
    until(|| setup.fake.tmux().commands.len() > 5).await;
    assert_eq!(asked(&setup, "new-session"), 0);
    assert_eq!(set_up(&ann, system).await["is_starting"], true);
    setup.fake.tmux().sessions.remove(&there[0].to_string());
    assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(asked(&setup, "new-session"), 1);
    setup.finish().await;
}

/// The connection ends in the middle of each try.
#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_waits_for_the_system_to_come_back() {
    let (setup, _, _machine) = with_script(HOUR).await;
    let ann = setup.ann().await;
    let system = add_system(&setup.pool, setup.ann, "second").await;
    sqlx::query("UPDATE systems SET setup_script = $1")
        .bind(SCRIPT)
        .execute(&setup.pool)
        .await
        .unwrap();
    let (credential, ..) = enrol(&setup.pool, system).await;
    let authorization = with_credential(&credential);
    let connect = || Machine::connect(setup.address, &authorization, setup.fake.agent());
    let is_connected = || setup.state.hub.is_connected(system);

    let machine = connect().await;
    run(&ann, system).await;
    drop(machine);
    until(|| !is_connected()).await;
    let worker = worker(&setup);
    for _ in 0..4 {
        let (listing, go_on) = setup.fake.hold();
        let machine = connect().await;
        soon(listing).await.unwrap();
        let (git, stays) = setup.fake.hold();
        go_on.send(()).unwrap();
        soon(git).await.unwrap();
        drop(machine);
        until(|| !is_connected()).await;
        drop(stays);
    }
    let _machine = connect().await;
    assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(asked(&setup, "new-session"), 1);
    assert!(set_up(&ann, system).await["last"]["terminal"].is_string());
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_that_cannot_be_started_is_given_up_after_a_while() {
    let (setup, system, _machine) = with_script(Duration::from_millis(100)).await;
    let ann = setup.ann().await;
    (0..20).for_each(|_| setup.fake.add(Uuid::new_v4()));
    run(&ann, system).await;
    let worker = worker(&setup);
    assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
    worker.stop().await;
    let last = set_up(&ann, system).await["last"].clone();
    assert_eq!(last["terminal"], Value::Null);
    let problem = last["problem"].as_str().unwrap();
    assert!(problem.contains("already 20 terminals"), "{problem}");
    setup.finish().await;
}

/// The answer to the last try is lost, but not what it did.
#[tokio::test(flavor = "multi_thread")]
async fn after_the_last_try_there_is_a_last_look() {
    let (setup, system, _machine) = with_script(HOUR).await;
    let ann = setup.ann().await;
    let worker = worker(&setup);
    // One from before, which is not the one that is looked for.
    run(&ann, system).await;
    assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
    let old = setup.fake.tmux().sessions.keys().next().unwrap().clone();
    setup.fake.tmux().commands.clear();
    setup.fake.tmux().git_exit = Some(4);
    setup.fake.tmux().ssh_keys_exit = Some(6);
    setup.fake.tmux().broken = Some("new-session");
    run(&ann, system).await;
    until(|| {
        let mut tmux = setup.fake.tmux();
        let tries = tmux.commands.iter();
        let is_try =
            |(_, command): &&(String, Vec<String>)| command.contains(&"new-session".into());
        if tries.filter(is_try).count() < 2 {
            return false;
        }
        (tmux.broken, tmux.lost) = (None, Some("new-session"));
        true
    })
    .await;
    assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
    worker.stop().await;
    let mut there: Vec<String> = setup.fake.tmux().sessions.keys().cloned().collect();
    there.retain(|id| *id != old);
    let last = set_up(&ann, system).await["last"].clone();
    assert_eq!(last["terminal"], json!(there[0]));
    // Nor is what it goes without.
    let problem = last["problem"].as_str().unwrap();
    assert!(problem.contains(".gitconfig.lock"), "{problem}");
    let problem = last["ssh_key_problem"].as_str().unwrap();
    assert!(problem.contains("another account"), "{problem}");
    setup.finish().await;
}

/// Another copy of the service took the job over while the system was slow.
#[tokio::test(flavor = "multi_thread")]
async fn only_who_has_the_job_changes_anything() {
    for (before, git) in [("the tokens", 0), ("the terminal", 1)] {
        let (setup, system, _machine) = with_script(HOUR).await;
        let ann = setup.ann().await;
        let (mut asked_for, mut go_on) = setup.fake.hold();
        run(&ann, system).await;
        let worker = worker(&setup);
        asked_for.await.unwrap();
        if before == "the terminal" {
            let next = setup.fake.hold();
            go_on.send(()).unwrap();
            (asked_for, go_on) = next;
            asked_for.await.unwrap();
        }
        sqlx::query(
            "UPDATE jobs SET lease = gen_random_uuid(), lease_until = now() + interval '1 day'",
        )
        .execute(&setup.pool)
        .await
        .unwrap();
        go_on.send(()).unwrap();
        // Time to do what it must not.
        tokio::time::sleep(Duration::from_millis(200)).await;
        worker.stop().await;
        assert_eq!(asked(&setup, "triple-c-git"), git, "{before}");
        assert_eq!(asked(&setup, "new-session"), 0, "{before}");
        setup.finish().await;
    }
}

/// Its script must not run beside old rules, nor twice.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_that_comes_meanwhile_is_there_before_the_script_runs() {
    let (setup, system, _machine) = with_script(HOUR).await;
    let ann = setup.ann().await;
    let (mut asked_for, mut go_on) = setup.fake.hold();
    run(&ann, system).await;
    let worker = worker(&setup);
    // The list, git, the SSH keys, and then the settings.
    for _ in 0..3 {
        asked_for.await.unwrap();
        let next = setup.fake.hold();
        go_on.send(()).unwrap();
        (asked_for, go_on) = next;
    }
    asked_for.await.unwrap();
    assert_eq!(asked(&setup, "triple-c-settings"), 1);
    sqlx::query("UPDATE settings SET max_permission_mode = 'auto'")
        .execute(&setup.pool)
        .await
        .unwrap();
    go_on.send(()).unwrap();
    assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(asked(&setup, "new-session"), 1);
    let file = setup.fake.tmux().settings.clone();
    assert!(file.unwrap().contains("disableBypassPermissionsMode"));
    setup.finish().await;
}

/// Otherwise both would count one too few.
#[tokio::test(flavor = "multi_thread")]
async fn a_set_up_takes_turns_with_other_new_terminals() {
    let (setup, system, _machine) = with_script(HOUR).await;
    let ann = setup.ann().await;
    let turn = setup.state.terminals.turn(system).await;
    run(&ann, system).await;
    let worker = worker(&setup);
    until_leased(&setup).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(setup.fake.tmux().commands.len(), 0);
    drop(turn);
    assert_eq!(ended(&setup.pool, system).await, ("done".into(), None));
    worker.stop().await;
    setup.finish().await;
}

async fn until_leased(setup: &Setup) {
    soon(async {
        let leased = "SELECT count(*) FROM jobs WHERE lease IS NOT NULL";
        while sqlx::query_scalar::<_, i64>(leased)
            .fetch_one(&setup.pool)
            .await
            .unwrap()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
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
        let version = version(&ann, &path).await;
        let body = json!({ "repos": repos(), "script": script, "version": version });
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
        let mut body = body;
        body["version"] = version(&ann, &path).await;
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
