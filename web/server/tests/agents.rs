//! How a user's agents are doing, from their systems to their page: who is told,
//! how soon, and that no word of an agent stays anywhere.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use triple_c_web::reports::{self, ReportTiming};
use triple_c_web::settings::Values;
use uuid::Uuid;

mod common;

use common::machine::soon;
use common::terminals::{Fake, Setup};
use common::{add_user, Client, ALL_AREAS};

const MARKER: &str = "marker-77ab";
const PATH: &str = "/api/agents";

/// Looks as often as the test needs them.
fn quick() -> ReportTiming {
    ReportTiming {
        often: Duration::from_millis(50),
        seldom: Duration::from_millis(50),
        longest: Duration::from_millis(100),
        tick: Duration::from_millis(20),
        ..ReportTiming::default()
    }
}

async fn setup(change: impl FnOnce(&mut ReportTiming)) -> (Setup, JoinHandle<()>) {
    let mut timing = quick();
    change(&mut timing);
    let mut setup = Setup::empty(|state| state.report_timing = timing).await;
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    (setup.system, setup.machine) = (system, Some(machine));
    let looks = reports::run(setup.state.clone(), setup.state.stopping.clone());
    let looks = tokio::spawn(looks);
    (setup, looks)
}

async fn finish(setup: Setup, looks: JoinHandle<()>) {
    setup.state.stopping.cancel();
    soon(looks).await.unwrap();
    setup.finish().await;
}

/// What the page is told once that is so.
async fn told(client: &Client, is_so: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    for _ in 0..1000 {
        let reply = client.get(PATH).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        last = reply.json();
        if is_so(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it never was: {last}");
}

fn is_first(state: &'static str) -> impl Fn(&Value) -> bool {
    move |told| told["agents"][0]["state"] == state
}

/// After at least one whole look more.
async fn looked(fake: &Fake) {
    let before = fake.tmux().looks.0;
    common::machine::until(|| fake.tmux().looks.0 >= before + 2).await;
}

fn done(message: &str) -> Value {
    json!({ "status": "idle", "hook": { "event": "Stop", "message": message, "ago": 5 } })
}

/// Everything in the database, as text.
async fn all_rows(pool: &PgPool) -> String {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = current_schema()",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert!(tables.contains(&"activity".into()), "{tables:?}");
    let mut all = String::new();
    for table in tables {
        let query = format!("SELECT coalesce(string_agg(t::text, ' '), '') FROM \"{table}\" t");
        let rows: String = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(pool)
            .await
            .unwrap();
        all += &rows;
    }
    all
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_is_told_and_no_word_is_in_the_database() {
    let (setup, looks) = setup(|_| {}).await;
    let ann = setup.ann().await;
    assert_eq!(
        ann.get(PATH).await.json(),
        json!({ "agents": [], "all": 0, "count": 0, "left_out": 0 })
    );
    let terminal = Uuid::new_v4();
    setup.fake.add_agent(
        terminal,
        "docs",
        done(&format!("All **{MARKER}** checked.")),
    );
    let told = told(&ann, is_first("done")).await;
    let agent = &told["agents"][0];
    assert_eq!(agent["system"], json!(setup.system.0));
    assert_eq!(agent["system_name"], "box");
    assert_eq!(agent["terminal"], json!(terminal));
    assert_eq!(agent["name"], "docs");
    assert_eq!(agent["message"], format!("All {MARKER} checked."));
    assert_eq!((&told["all"], &told["count"]), (&json!(1), &json!(1)));

    let root = add_user(&setup.pool, "root", true, &[]).await;
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    for user in [root, bob] {
        let client = setup.client(user).await;
        let told = client.get(PATH).await.json();
        assert_eq!(
            told,
            json!({ "agents": [], "all": 0, "count": 0, "left_out": 0 })
        );
    }
    // Not even a token of theirs, for whatever it may be.
    let (_, program) = Client::program(&setup.router, &setup.pool, root, &ALL_AREAS).await;
    assert_eq!(program.get(PATH).await.status, StatusCode::FORBIDDEN);
    let nobody = Client::anonymous(&setup.router).get(PATH).await;
    assert_eq!(nobody.status, StatusCode::UNAUTHORIZED);
    let rows = all_rows(&setup.pool).await;
    assert!(rows.contains("ann") && !rows.contains(MARKER));
    finish(setup, looks).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_asks_no_system_and_a_look_is_no_use_of_it() {
    let (setup, looks) = setup(|timing| {
        timing.often = Duration::from_secs(3600);
        timing.seldom = Duration::from_secs(3600);
        timing.stale = Duration::from_secs(3600);
    })
    .await;
    let ann = setup.ann().await;
    setup.fake.add_agent(Uuid::new_v4(), "x", done("Hello"));
    // A new connection is looked at at once, maybe before the terminal was there.
    common::machine::until(|| setup.fake.tmux().looks.0 == 1).await;
    for _ in 0..50 {
        assert_eq!(ann.get(PATH).await.status, StatusCode::OK);
    }
    assert_eq!(setup.fake.tmux().looks, (1, 1));
    assert_eq!(setup.fake.tmux().commands.len(), 1);
    finish(setup, looks).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_can_be_turned_off_at_once_and_an_admin_can_enforce_it() {
    let (setup, looks) = setup(|_| {}).await;
    let ann = setup.ann().await;
    let root = add_user(&setup.pool, "root", true, &[]).await;
    let root = setup.client(root).await;
    setup.fake.add_agent(Uuid::new_v4(), "docs", done(MARKER));
    let has_message = |told: &Value| told["agents"][0]["message"] == MARKER;
    told(&ann, has_message).await;

    let set = |of: &Client, path: &str, value: Value| {
        let mut settings = json!(Values::default());
        settings["agent_messages"] = value;
        let mut body = json!({ "settings": settings });
        if path == "/api/settings" {
            body["max_permission_mode"] = Value::Null;
        }
        let request = of.request(Method::PUT, path);
        let request = request.header("content-type", "application/json");
        let request = request.body(body.to_string().into()).unwrap();
        let router = setup.router.clone();
        async move {
            let reply = common::send(&router, request).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        }
    };
    let is_silent = |given: &str| {
        let fake = setup.fake.tmux();
        let session = &fake.sessions[given];
        let settings: Value = serde_json::from_str(session.inner.last().unwrap()).unwrap();
        let command = &settings["hooks"]["Stop"][0]["hooks"][0]["command"];
        command.as_str().unwrap().contains("n=0; ")
    };
    let open = async || {
        let body = json!({ "kind": "claude", "name": "new" });
        let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        reply.json()["id"].as_str().unwrap().to_owned()
    };
    assert!(!is_silent(&open().await));

    // The system goes on saying it, as the hooks of a terminal that is open do.
    let own = format!("/api/systems/{}/settings", setup.system.0);
    for (client, path, off, on) in [
        (&ann, "/api/me/settings", json!(false), Value::Null),
        (&ann, &*own, json!(false), json!(true)),
        (
            &root,
            "/api/settings",
            json!({ "value": false, "mode": "enforced" }),
            Value::Null,
        ),
    ] {
        set(client, path, off).await;
        for _ in 0..2 {
            let text = ann.get(PATH).await.text().to_owned();
            assert!(
                text.contains("docs") && !text.contains(MARKER),
                "{path}: {text}"
            );
            looked(&setup.fake).await;
        }
        // The hooks of terminals that are open are told too.
        assert!(setup.fake.tmux().is_quiet, "{path}");
        assert!(is_silent(&open().await), "{path}");
        set(client, path, on).await;
        told(&ann, |told| told.to_string().contains(MARKER)).await;
        assert!(!setup.fake.tmux().is_quiet, "{path}");
    }
    // Whole answers are only for whoever may have them read aloud.
    assert!(setup.fake.tmux().keeps_answers);
    for reading in [false, true] {
        let rule = json!({ "dictation": false, "reading": reading });
        let path = "/api/admin/voice/everybody";
        let reply = root.send(Method::PUT, path, Some(rule)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        for _ in 0..2 {
            looked(&setup.fake).await;
        }
        let tmux = setup.fake.tmux();
        assert_eq!((tmux.keeps_answers, tmux.is_quiet), (reading, false));
    }
    finish(setup, looks).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_done_counts_until_its_owner_has_it_before_them() {
    let (setup, looks) = setup(|_| {}).await;
    let ann = setup.ann().await;
    let terminal = Uuid::new_v4();
    setup.fake.add_agent(terminal, "docs", done("Hello"));
    told(&ann, |told| told["count"] == 1).await;
    // A page attaches again by itself, also one that nobody sees.
    let mut browser = setup.attached(terminal).await;
    looked(&setup.fake).await;
    assert_eq!(ann.get(PATH).await.json()["count"], 1);
    browser.says(json!({ "type": "seen" })).await;
    told(&ann, |told| told["count"] == 0).await;
    let again =
        json!({ "status": "idle", "hook": { "event": "StopFailure", "kind": "rate_limit" } });
    setup.fake.says(terminal, again);
    let failed = told(&ann, |told| told["count"] == 1).await;
    assert_eq!(failed["agents"][0]["reason"], "usage limit reached");
    browser.says(json!({ "type": "used" })).await;
    told(&ann, |told| told["count"] == 0).await;

    // One that ends before their eyes is not told of again.
    setup.fake.tmux().sessions.clear();
    drop(browser);
    told(&ann, is_first("ended")).await;
    let gone = setup.attach_path(terminal);
    let mut browser = setup.open(&ann, &gone).await.unwrap();
    assert_eq!(browser.closed().await, 4404);
    assert_eq!(ann.get(PATH).await.json()["all"], 0);
    finish(setup, looks).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_its_owner_ends_is_gone_at_once() {
    let (setup, looks) = setup(|_| {}).await;
    let ann = setup.ann().await;
    let terminal = Uuid::new_v4();
    setup
        .fake
        .add_agent(terminal, "docs", json!({ "status": "busy" }));
    told(&ann, is_first("working")).await;
    let path = format!("{}/{terminal}", setup.path());
    let ended = ann.send(Method::DELETE, &path, None).await;
    assert_eq!(ended.status, StatusCode::NO_CONTENT);
    for _ in 0..3 {
        assert_eq!(ann.get(PATH).await.json()["all"], 0);
        looked(&setup.fake).await;
    }
    finish(setup, looks).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_floods_or_hangs_is_unknown_and_harms_no_other() {
    let (setup, looks) = setup(|timing| timing.look = Duration::from_secs(3)).await;
    let ann = setup.ann().await;
    let bad = Uuid::new_v4();
    setup
        .fake
        .add_agent(bad, "bad", json!({ "status": "waiting" }));
    let good = Fake::default();
    good.add_agent(Uuid::new_v4(), "good", done("One"));
    let _machine = setup.system(setup.ann, "good", &good).await;
    let state_of = |told: &Value, name: &str| {
        let agents = told["agents"].as_array().unwrap();
        let found = agents.iter().find(|agent| agent["name"] == name);
        found.map_or(Value::Null, |agent| agent["state"].clone())
    };
    told(&ann, |t| {
        state_of(t, "bad") == "needs_you" && state_of(t, "good") == "done"
    })
    .await;
    let begins = format!("N\t1766600000000\n{}", "x".repeat(100 * 1024));
    // It was cut short: nothing it says counts, also not that a terminal is gone.
    for look in [
        (0, begins),
        (124, "N\t1766600000000\n".into()),
        (0, "no".into()),
    ] {
        setup.fake.tmux().look = Some(look);
        let told_now = told(&ann, |t| state_of(t, "bad") == "unknown").await;
        assert_eq!(state_of(&told_now, "good"), "done");
        setup.fake.tmux().look = None;
        told(&ann, |t| state_of(t, "bad") == "needs_you").await;
    }
    // It never answers.
    let (asked, go_on) = setup.fake.hold();
    soon(asked).await.unwrap();
    looked(&good).await;
    drop(go_on);
    // It goes away.
    let mut machine = setup.machine;
    drop(machine.take());
    told(&ann, |t| state_of(t, "bad") == "not_connected").await;
    let setup = Setup {
        machine: None,
        ..setup
    };
    finish(setup, looks).await;
}
