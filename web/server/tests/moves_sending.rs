//! What the desktop app sends goes through the service into a system, where the real
//! `triple-c-move` unpacks and places it. The system is a directory: see `common/mover.rs`.

use std::time::Duration;

use axum::http::{header, Method, StatusCode};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use triple_c_web::activity;
use triple_c_web::agent::ExecSpec;
use triple_c_web::moves::{self, MoveTiming};
use triple_c_web::routes::router;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::door::{Leaf, Shut};
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::machine::{soon, stand_in_router, Machine, HANGS};
use common::mover::Mover;
use common::moves::{sum, App};
use common::terminals::Setup;
use common::{add_user, process_id, wait_for_blocked, Client, Reply};

const FIRST: &[u8] = include_bytes!("../../moves/samples/good-1.tar.gz");
const SECOND: &[u8] = include_bytes!("../../moves/samples/good-2.tar.gz");
/// The move that the samples belong to.
const MOVE: &str = "00000000-0000-4000-8000-000000000001";
const PIECE: usize = 512 * 1024;

fn quick() -> MoveTiming {
    MoveTiming {
        look: Duration::from_millis(20),
        look_later: Duration::from_millis(20),
        // Long enough for Python to start on a slow machine.
        grace: Duration::from_secs(5),
        answer: Duration::from_secs(30),
        again: Duration::from_millis(20),
    }
}

struct World {
    setup: Setup,
    mover: Mover,
    system: SystemId,
    machine: Option<Machine>,
    client: Client,
    worker: Option<JoinHandle<()>>,
}

impl World {
    async fn new() -> World {
        World::with(quick()).await
    }

    async fn with(timing: MoveTiming) -> World {
        let setup = Setup::empty(|state| state.move_timing = timing).await;
        let mover = Mover::new();
        let (system, machine) = connected(&setup, setup.ann, &mover).await;
        let client = setup.ann().await;
        let mut world = World {
            setup,
            mover,
            system,
            machine: Some(machine),
            client,
            worker: None,
        };
        world.work();
        world
    }

    /// Looks after moves from now on.
    fn work(&mut self) {
        let state = self.setup.state.clone();
        let stopping = state.stopping.clone();
        self.worker = Some(tokio::spawn(moves::run(state, stopping)));
    }

    async fn stop_working(&mut self) {
        let worker = self.worker.take().unwrap();
        worker.abort();
        let _ = worker.await;
    }

    /// How many bytes have come, as the owner sees it.
    async fn arrived(&self) -> usize {
        let list = ok(self.client.get(&self.path("")).await);
        list["moves"][0]["arrived"].as_u64().unwrap() as usize
    }

    /// The app of a new move, which gets the ID of the samples.
    async fn app(&self) -> App {
        let app = App::started(&self.setup.router, &self.client, self.system).await;
        let of = self.system.0;
        self.run(&format!(
            "UPDATE moves SET id = '{MOVE}' WHERE state = 'open' AND system_id = '{of}'"
        ))
        .await;
        app
    }

    /// The same, with its plan in the system.
    async fn begun(&self) -> App {
        let app = self.app().await;
        ok(app.plan().await);
        app
    }

    /// The same, with both bundles unpacked.
    async fn unpacked(&self) -> App {
        let app = self.begun().await;
        for (number, bundle) in [(1, FIRST), (2, SECOND)] {
            app.send_bundle(number, bundle, PIECE).await;
            accepted(app.unpack(number).await);
            let shown = app.rest().await;
            assert_eq!(shown["unpacked"], number, "{shown}");
        }
        app
    }

    async fn run(&self, sql: &str) {
        let sql = sqlx::AssertSqlSafe(sql.to_owned());
        sqlx::raw_sql(sql).execute(&self.setup.pool).await.unwrap();
    }

    async fn one(&self, what: &str) -> Value {
        let query = format!("SELECT to_jsonb({what}) FROM moves WHERE id = '{MOVE}'");
        let found = sqlx::query_scalar(sqlx::AssertSqlSafe(query));
        let found: Option<Value> = found.fetch_one(&self.setup.pool).await.unwrap();
        found.unwrap_or_default()
    }

    /// Waits until this holds for the move in the database.
    async fn until(&self, what: &str) {
        soon(async {
            while self.one(what).await != true {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    }

    fn path(&self, rest: &str) -> String {
        format!("/api/systems/{}/moves{rest}", self.system.0)
    }

    async fn log(&self) -> Vec<(String, String, Value)> {
        let rows = activity::list(&self.setup.pool, None, 200).await.unwrap();
        let rows = rows.into_iter().rev();
        rows.map(|row| (row.action, row.result, row.detail))
            .collect()
    }

    async fn finish(mut self) {
        self.stop_working().await;
        self.setup.finish().await;
    }
}

async fn connected(setup: &Setup, owner: Uuid, mover: &Mover) -> (SystemId, Machine) {
    let system = add_system(&setup.pool, owner, "box").await;
    let machine = connect(setup, system, mover).await;
    (system, machine)
}

async fn connect(setup: &Setup, system: SystemId, mover: &Mover) -> Machine {
    let (credential, ..) = enrol(&setup.pool, system).await;
    connect_with(setup, system, mover, &with_credential(&credential)).await
}

/// With what it had before, as after a restart.
async fn connect_with(
    setup: &Setup,
    system: SystemId,
    mover: &Mover,
    authorization: &str,
) -> Machine {
    let machine = Machine::connect(
        setup.address,
        authorization,
        mover.beside(stand_in_router("stand-in")),
    )
    .await;
    soon(async {
        while setup.state.hub.agent(system).is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    machine
}

fn ok(reply: Reply) -> Value {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

fn accepted(reply: Reply) -> Value {
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    reply.json()
}

/// Refused with this status and code. Says when to try again, or 0.
fn refused(reply: &Reply, status: u16, code: &str) -> u64 {
    let text = reply.text();
    assert_eq!(
        (reply.status.as_u16(), &reply.json()["code"]),
        (status, &json!(code)),
        "{text}"
    );
    assert!(reply.json()["error"].as_str().unwrap().len() > 10, "{text}");
    let wait = reply.headers.get(header::RETRY_AFTER);
    wait.map_or(0, |wait| wait.to_str().unwrap().parse().unwrap())
}

#[tokio::test]
async fn a_project_comes_in_pieces_and_is_placed_and_taken_back() {
    let world = World::new().await;
    let app = world.app().await;
    let system = ok(app.send(Method::GET, "/api/move/system").await);
    assert!(system["free"].as_u64().unwrap() > 0);
    assert_eq!(
        (
            &system["conversations"],
            &system["memory"],
            &system["formats"]
        ),
        (&json!(0), &json!(false), &json!([1]))
    );
    let shown = ok(app.show().await);
    assert_eq!(
        (&shown["files"], &shown["bundle"]),
        (&Value::Null, &Value::Null)
    );

    let shown = ok(app.plan().await);
    assert_eq!(shown["files"], 1000);
    assert_eq!(shown["trouble"], Value::Null);
    // Again it is the same.
    assert_eq!(ok(app.plan().await)["unpacked"], 0);
    refused(
        &app.send(Method::POST, "/api/move/finish").await,
        409,
        "not_placed",
    );

    app.send_bundle(1, FIRST, 300).await;
    let shown = ok(app.show().await);
    let sum = common::moves::sum(FIRST);
    assert_eq!(
        shown["bundle"],
        json!({ "number": 1, "size": FIRST.len(), "sha256": sum, "received": FIRST.len() })
    );
    // Nothing but numbers and digits, in the folder of the move.
    for (at, (folder, name)) in world.mover.knobs().pieces.iter().enumerate() {
        assert_eq!(
            folder,
            &format!("/home/claude/.claude/.triple-c-moves/{MOVE}/pieces")
        );
        let offset = at * 300;
        let size = (FIRST.len() - offset).min(300);
        assert_eq!(name, &format!("1.{sum}.{offset}.{size}"));
    }
    assert!(world.mover.files().is_empty());
    // The owner sees how much has come, also of a bundle that is not unpacked yet.
    assert_eq!(world.arrived().await, FIRST.len());
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);
    assert_eq!(world.arrived().await, FIRST.len());
    // Whoever did not hear that asks again.
    accepted(app.unpack(1).await);
    app.send_bundle(2, SECOND, PIECE).await;
    accepted(app.unpack(2).await);
    assert_eq!(app.rest().await["unpacked"], 2);
    assert_eq!(world.arrived().await, FIRST.len() + SECOND.len());
    assert!(
        world.mover.files().is_empty(),
        "something is there before it is placed"
    );
    refused(
        &app.send(Method::POST, "/api/move/finish").await,
        409,
        "not_placed",
    );
    refused(&app.place(1).await, 409, "wrong_bundle");

    accepted(app.place(2).await);
    let shown = app.rest().await;
    assert_eq!(shown["failure"], Value::Null, "{shown}");
    assert_eq!(shown["is_placing"], true);
    let placed = shown["placed"].clone();
    assert!(placed["files"].as_u64().unwrap() > 5, "{placed}");
    assert_eq!(placed["counts"]["conversation"]["placed"], 3);
    let files = world.mover.files();
    assert!(files.contains(&"plans/quiet-river.md".into()), "{files:?}");
    assert_eq!(world.mover.left(), 0);

    let items = ok(app.send(Method::GET, "/api/move/items").await);
    let of_app = items["items"].as_array().unwrap();
    assert_eq!(items["next"], Value::Null);
    assert!(of_app
        .iter()
        .any(|item| item["about"]["title"] == "A talk about fruit"));
    let rest = ok(app.send(Method::GET, "/api/move/items?from=2").await);
    assert_eq!(rest["items"].as_array().unwrap().len(), of_app.len() - 2);
    refused(&app.send(Method::DELETE, "/api/move").await, 409, "placed");
    assert_eq!(app.finish().await, StatusCode::NO_CONTENT);
    assert!(!app.is_let_in().await);

    // The owner sees the same, and takes it back.
    let list = ok(world.client.get(&world.path("")).await);
    assert_eq!(list["moves"][0]["state"], "finished");
    assert_eq!(list["moves"][0]["placed"], placed);
    let items = ok(world
        .client
        .get(&world.path(&format!("/{MOVE}/items")))
        .await);
    assert_eq!(items["items"].as_array().unwrap(), of_app);
    let back = world.path(&format!("/{MOVE}/take-back"));
    accepted_empty(&world.client.send(Method::POST, &back, None).await);
    world.until("back IS NOT NULL").await;
    assert_eq!(world.mover.files(), [""; 0]);
    let list = ok(world.client.get(&world.path("")).await);
    assert_eq!(list["moves"][0]["back"]["stayed"], 0);
    let again = world.client.send(Method::POST, &back, None).await;
    assert_eq!(again.status, StatusCode::CONFLICT);

    let log = world.log().await;
    let actions: Vec<_> = log.iter().map(|(action, ..)| &**action).collect();
    assert_eq!(
        actions,
        [
            "enrol",
            "create_move_code",
            "start_move",
            "place_move",
            "finish_move",
            "take_back_move"
        ]
    );
    assert_eq!(log[3].2["files"], placed["files"]);
    let log = json!(log).to_string();
    for name in ["Gärtchen", "fruit", "river", "peel", "/workspace"] {
        assert!(!log.contains(name), "{name} is in the activity log");
    }
    world.finish().await;
}

fn accepted_empty(reply: &Reply) {
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
}

#[tokio::test]
async fn what_does_not_come_in_order_or_whole_is_refused_and_harms_nothing() {
    let world = World::new().await;
    let app = world.app().await;
    refused(&app.announce(1, FIRST).await, 409, "begin_again");
    ok(app.plan().await);
    let first = &FIRST[..500];
    refused(&app.piece(1, FIRST, 0, first).await, 409, "wrong_bundle");
    refused(&app.announce(2, SECOND).await, 409, "wrong_bundle");
    let expected = json!({ "received": 0, "pace": 26, "typing": false });
    assert_eq!(ok(app.announce(1, FIRST).await), expected);

    // Not what was sent, or cut off on its way.
    let (whole, own) = (common::moves::sum(FIRST), common::moves::sum(first));
    let path = format!("/api/move/bundles/1/0?bundle={whole}&sha256={own}");
    let mut request = app.request(Method::PUT, &path);
    *request.body_mut() = axum::body::Body::from(FIRST[..499].to_vec());
    let reply = common::send(&world.setup.router, request).await;
    assert_eq!(refused(&reply, 400, "wrong_checksum"), 1);
    assert!(world.mover.knobs().pieces.is_empty());

    assert_eq!(ok(app.piece(1, FIRST, 0, first).await)["received"], 500);
    // The same twice, or a part of it, is written once.
    assert_eq!(ok(app.piece(1, FIRST, 0, first).await)["received"], 500);
    assert_eq!(
        ok(app.piece(1, FIRST, 100, &FIRST[100..200]).await)["received"],
        500
    );
    assert_eq!(world.mover.knobs().pieces.len(), 1);
    for (offset, piece) in [(600, &FIRST[600..700]), (400, &FIRST[400..600])] {
        let reply = app.piece(1, FIRST, offset, piece).await;
        refused(&reply, 409, "wrong_offset");
        assert_eq!(reply.json()["received"], 500);
    }
    let reply = app.unpack(1).await;
    refused(&reply, 409, "incomplete");
    // More than the bundle has, a bundle that is not this one, and nothing.
    let more = vec![0; FIRST.len()];
    refused(&app.piece(1, FIRST, 500, &more).await, 413, "too_much");
    refused(&app.piece(1, SECOND, 500, first).await, 409, "wrong_bundle");
    refused(&app.piece(2, FIRST, 500, first).await, 409, "wrong_bundle");
    assert_eq!(
        app.piece(1, FIRST, 500, &[]).await.status,
        StatusCode::BAD_REQUEST
    );
    let large = vec![0; PIECE + 1];
    let reply = app.piece(1, FIRST, 500, &large).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);

    // Whatever is not a number and a SHA-256 reaches no system.
    let (good, asked) = (&whole, world.mover.knobs().asked.len());
    for path in [
        format!("/api/move/bundles/1/-1?bundle={good}&sha256={own}"),
        format!("/api/move/bundles/1/+5?bundle={good}&sha256={own}"),
        format!("/api/move/bundles/..%2F1/0?bundle={good}&sha256={own}"),
        format!("/api/move/bundles/1/18446744073709551616?bundle={good}&sha256={own}"),
        format!(
            "/api/move/bundles/1/500?bundle={}&sha256={own}",
            good.to_uppercase()
        ),
        format!(
            "/api/move/bundles/1/500?bundle=..%2F{}&sha256={own}",
            &good[3..]
        ),
        format!("/api/move/bundles/1/500?bundle={good}"),
        format!("/api/move/bundles/1/500?sha256={own}"),
    ] {
        let mut request = app.request(Method::PUT, &path);
        *request.body_mut() = axum::body::Body::from(first.to_vec());
        let status = common::send(&world.setup.router, request).await.status;
        assert!(matches!(status.as_u16(), 400 | 404), "{path}: {status}");
    }
    assert_eq!(world.mover.knobs().asked.len(), asked);
    assert_eq!(world.mover.knobs().pieces.len(), 1);

    // A bundle that was made anew is another one, and begins from the start.
    assert_eq!(ok(app.announce(1, SECOND).await)["received"], 0);
    app.send_bundle(1, FIRST, 700).await;
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);
    world.finish().await;
}

/// It makes the pieces smaller if they are in the way of that.
#[tokio::test]
async fn the_app_hears_whether_somebody_types_in_the_system() {
    let world = World::new().await;
    let app = world.app().await;
    ok(app.plan().await);
    ok(app.announce(1, FIRST).await);
    let is_typing = async |at: usize| {
        let reply = ok(app.piece(1, FIRST, at, &FIRST[at..at + 1]).await);
        assert_eq!(reply["received"], at + 1);
        reply["typing"].clone()
    };
    let client = world.setup.state.hub.agent(world.system).unwrap();
    let spec = ExecSpec {
        cmd: vec!["cat".into()],
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    };
    // Only looking at one is not typing.
    let mut terminal = client.attach(&spec, 80, 24).await.unwrap();
    assert_eq!(is_typing(0).await, false);
    terminal.input.send("x".into()).await.unwrap();
    assert_eq!(is_typing(1).await, true);
    let mut at = 2;
    soon(async {
        while is_typing(at).await == true {
            at += 1;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    world.finish().await;
}

#[tokio::test]
async fn no_more_comes_than_was_announced_and_than_there_may_be() {
    let world = World::new().await;
    let app = world.app().await;
    let plan = |files: u64, bytes: u64, project: &str| json!({ "format": 1, "project": project, "files": files, "bytes": bytes, "memory": "leave" });
    let long = "x".repeat(201);
    for wrong in [
        plan(0, 1, "a"),
        plan(200_001, 1, "a"),
        plan(1, (64 << 30) + 1, "a"),
        plan(1, 1, ""),
        plan(1, 1, "a\nb"),
        plan(1, 1, &long),
    ] {
        let reply = app.send_json(Method::PUT, "/api/move/plan", wrong).await;
        refused(&reply, 400, "wrong_plan");
    }
    let mut other = plan(1, 1, "a");
    other["format"] = 2.into();
    let reply = app.send_json(Method::PUT, "/api/move/plan", other).await;
    refused(&reply, 409, "other_format");
    assert_eq!(reply.json()["formats"], json!([1]));
    ok(app
        .send_json(Method::PUT, "/api/move/plan", plan(1, 1000, "a"))
        .await);
    let reply = app
        .send_json(Method::PUT, "/api/move/plan", plan(2, 1000, "a"))
        .await;
    refused(&reply, 409, "other_plan");

    let announce = async |size: u64| {
        let about = json!({ "size": size, "sha256": common::moves::sum(FIRST) });
        app.send_json(Method::POST, "/api/move/bundles/1", about)
            .await
    };
    let reply = announce(u64::MAX).await;
    refused(&reply, 413, "too_much");
    let most = reply.json()["most"].as_u64().unwrap();
    assert!((1000..8 << 20).contains(&most), "{most}");
    refused(&announce(most + 1).await, 413, "too_much");
    refused(&announce(0).await, 413, "too_much");
    ok(announce(most).await);
    // What is unpacked counts too: all together can be as large as this.
    let all = 1000 + 1 + 6 * 1024 + (4 << 20);
    world
        .run(&format!("UPDATE moves SET sent = {}", all - 1))
        .await;
    ok(announce(1).await);
    refused(&announce(2).await, 413, "too_much");
    world.finish().await;
}

/// All that the app and the database know of a move is enough to go on with it.
#[tokio::test]
async fn it_goes_on_after_the_service_started_again() {
    let mut world = World::new().await;
    let app = world.begun().await;
    ok(app.announce(1, FIRST).await);
    ok(app.piece(1, FIRST, 0, &FIRST[..500]).await);
    // One that came, and the service ended before it could say so.
    world.run("UPDATE moves SET received = 0").await;
    let second = AppState {
        pool: world.setup.pool.clone(),
        ..common::state(world.setup.pool.clone())
    };
    let elsewhere = App::with(&router(second), &app.secret);
    let reply = elsewhere.announce(1, FIRST).await;
    assert_eq!(refused(&reply, 503, "not_connected"), 10);
    assert_eq!(ok(app.announce(1, FIRST).await)["received"], 500);
    app.send_bundle(1, FIRST, 700).await;

    // It is asked for, and nobody is there to have it done.
    world.stop_working().await;
    let shown = accepted(app.unpack(1).await);
    assert_eq!(shown["work"], "unpack");
    refused(&app.announce(1, FIRST).await, 409, "at_work");
    refused(&app.piece(1, FIRST, 0, FIRST).await, 409, "at_work");
    world.work();
    assert_eq!(app.rest().await["unpacked"], 1);
    app.send_bundle(2, SECOND, PIECE).await;
    accepted(app.unpack(2).await);
    app.rest().await;

    // It was begun, and nobody was there when it came to its end.
    accepted(app.place(2).await);
    world.until("tries > 0 OR placed IS NOT NULL").await;
    world.stop_working().await;
    world.work();
    let shown = app.rest().await;
    assert!(shown["placed"]["files"].as_u64().unwrap() > 5, "{shown}");
    let log = world.log().await;
    let placed = log.iter().filter(|(action, ..)| action == "place_move");
    assert_eq!(placed.count(), 1);
    world.finish().await;
}

#[tokio::test]
async fn what_is_cut_off_is_begun_again_three_times() {
    let timing = MoveTiming {
        grace: Duration::from_millis(100),
        ..quick()
    };
    let world = World::with(timing).await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    world.mover.knobs().cut_off = usize::MAX;
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(
        shown["failure"],
        json!({ "work": "unpack", "error": "cut-off" })
    );
    assert_eq!(world.mover.knobs().begun.len(), 4);
    assert_eq!(shown["bundle"]["received"], FIRST.len());
    world.finish().await;

    // Whoever asks again gets as many tries. Here the program has the time that it needs.
    let world = World::new().await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    world.mover.knobs().cut_off = 1;
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(
        (&shown["unpacked"], &shown["failure"]),
        (&json!(1), &Value::Null)
    );
    world.finish().await;
}

#[tokio::test]
async fn an_old_failure_is_not_taken_for_a_new_one() {
    let world = World::new().await;
    let app = world.begun().await;
    // A bundle that came as it was sent, and is none.
    let bad = b"this is no bundle".repeat(20);
    app.send_bundle(1, &bad, PIECE).await;
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(shown["failure"]["error"], "refused", "{shown}");
    assert!(shown["failure"]["why"].is_string());
    assert_eq!(
        (&shown["unpacked"], &shown["bundle"]["received"]),
        (&json!(0), &json!(0))
    );
    let log = world.log().await;
    let last = log.last().unwrap();
    assert_eq!((&*last.0, &*last.1), ("unpack_move", "failed"));
    assert_eq!(last.2, json!({ "by": "desktop app", "why": "refused" }));

    // The next is cut off before it could remove the record of that.
    app.send_bundle(1, FIRST, PIECE).await;
    world.mover.knobs().cut_off = 1;
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(
        (&shown["unpacked"], &shown["failure"]),
        (&json!(1), &Value::Null)
    );

    // The same failure again is a new one, but the log has it already.
    app.send_bundle(2, &bad, PIECE).await;
    accepted(app.unpack(2).await);
    assert_eq!(app.rest().await["failure"]["error"], "refused");
    assert_eq!(world.log().await.len(), log.len());
    world.finish().await;
}

#[tokio::test]
async fn a_full_disk_is_said_and_costs_nothing_that_has_come() {
    let world = World::new().await;
    let app = world.app().await;
    let says = |arguments: &[String]| {
        let no_room = r#"{"ok":false,"error":"no-room","needed":5000,"free":100}"#;
        (arguments[0] == "begin").then(|| no_room.into())
    };
    world.mover.knobs().says = Some(Box::new(says));
    let reply = app.plan().await;
    assert_eq!(refused(&reply, 507, "no_room"), 0);
    assert_eq!(
        (&reply.json()["needed"], &reply.json()["free"]),
        (&json!(5000), &json!(100))
    );
    world.mover.knobs().says = None;
    ok(app.plan().await);
    ok(app.announce(1, FIRST).await);
    ok(app.piece(1, FIRST, 0, &FIRST[..500]).await);

    world.mover.knobs().is_full = true;
    // It failed for whatever reason, and there is room.
    refused(
        &app.piece(1, FIRST, 500, &FIRST[500..]).await,
        502,
        "unexpected",
    );
    let says = |arguments: &[String]| {
        let little = r#"{"ok":true,"free":4096,"formats":[1]}"#;
        (arguments == ["state"]).then(|| little.into())
    };
    world.mover.knobs().says = Some(Box::new(says));
    let reply = app.piece(1, FIRST, 500, &FIRST[500..]).await;
    refused(&reply, 507, "no_room");
    assert_eq!(reply.json()["free"], 4096);

    world.mover.knobs().is_full = false;
    world.mover.knobs().says = None;
    assert_eq!(ok(app.announce(1, FIRST).await)["received"], 500);
    app.send_bundle(1, FIRST, PIECE).await;
    world.finish().await;
}

#[tokio::test]
async fn while_nobody_gets_into_the_system_it_is_said_and_nothing_is_lost() {
    let mut world = World::new().await;
    // One that has a machine of its own to go away and come back.
    let system = add_system(&world.setup.pool, world.setup.ann, "other").await;
    let (credential, ..) = enrol(&world.setup.pool, system).await;
    let authorization = with_credential(&credential);
    let machine = connect_with(&world.setup, system, &world.mover, &authorization).await;
    (world.system, world.machine) = (system, Some(machine));
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    let hub = world.setup.state.hub.clone();
    for (shut, wait) in [(Shut::Update, 15), (Shut::Emergency, 15), (Shut::Start, 15)] {
        hub.move_door(world.system, Leaf::Closed(shut));
        for reply in [
            app.send(Method::GET, "/api/move/system").await,
            app.plan().await,
            app.announce(1, FIRST).await,
            app.piece(1, FIRST, 0, FIRST).await,
            app.send(Method::GET, "/api/move/items").await,
        ] {
            assert_eq!(refused(&reply, 503, "shut"), wait);
        }
        let shown = ok(app.show().await);
        assert_eq!(shown["trouble"]["code"], "shut");
        assert_eq!(shown["trouble"]["error"], shut.sentence());
        let list = ok(world.client.get(&world.path("")).await);
        assert_eq!(list["trouble"]["code"], "shut");
    }
    // It can be asked for, and is done when the door is open.
    accepted(app.unpack(1).await);
    let asked = world.mover.knobs().asked.len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.mover.knobs().asked.len(), asked);
    assert_eq!(ok(app.show().await)["work"], "unpack");
    hub.move_door(world.system, Leaf::Open);
    assert_eq!(app.rest().await["unpacked"], 1);

    // The system is off.
    world.machine = None;
    soon(async {
        while hub.is_connected(world.system) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(
        refused(&app.announce(2, SECOND).await, 503, "not_connected"),
        10
    );
    let machine = connect_with(&world.setup, system, &world.mover, &authorization).await;
    world.machine = Some(machine);
    app.send_bundle(2, SECOND, PIECE).await;
    world.finish().await;
}

/// The system was given back an earlier state of its disk.
#[tokio::test]
async fn the_system_is_right_about_what_is_there() {
    let world = World::new().await;
    let app = world.unpacked().await;
    let own = world.mover.claude().join(".triple-c-moves").join(MOVE);
    std::fs::rename(own.join("bundles/2"), own.join("bundles/x")).unwrap();
    accepted(app.place(2).await);
    let shown = app.rest().await;
    assert_eq!(shown["failure"]["error"], "went-back", "{shown}");
    assert_eq!(
        (&shown["unpacked"], &shown["is_placing"]),
        (&json!(1), &json!(false))
    );
    app.send_bundle(2, SECOND, PIECE).await;
    // Before anybody notices that it is gone.
    std::fs::rename(own.join("bundles/1"), own.join("bundles/y")).unwrap();
    let reply = app.announce(2, SECOND).await;
    refused(&reply, 409, "wrong_bundle");
    assert_eq!(reply.json()["unpacked"], 0);

    // All of it is gone.
    app.send_bundle(1, FIRST, 700).await;
    std::fs::rename(&own, own.with_extension("away")).unwrap();
    refused(&app.announce(1, FIRST).await, 409, "begin_again");
    let shown = ok(app.show().await);
    assert_eq!(
        (&shown["files"], &shown["bundle"]),
        (&Value::Null, &Value::Null)
    );
    ok(app.plan().await);
    ok(app.announce(1, FIRST).await);
    std::fs::rename(&own, own.with_extension("again")).unwrap();
    refused(&app.piece(1, FIRST, 0, FIRST).await, 409, "begin_again");
    ok(app.plan().await);
    app.send_bundle(1, FIRST, 700).await;
    std::fs::rename(&own, own.with_extension("third")).unwrap();
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(
        (&shown["failure"]["error"], &shown["files"]),
        (&json!("gone"), &Value::Null)
    );
    world.finish().await;
}

/// Ended by the owner, by the app, by blocking the user: what came goes from the system.
#[tokio::test]
async fn what_ends_leaves_nothing_in_the_system() {
    for how in ["owner", "app", "expired"] {
        let mut world = World::new().await;
        let app = world.begun().await;
        ok(app.announce(1, FIRST).await);
        ok(app.piece(1, FIRST, 0, &FIRST[..500]).await);
        assert!(world.mover.left() > 0);
        // The service is not there when it ends.
        world.stop_working().await;
        match how {
            "owner" => {
                let path = world.path(&format!("/{MOVE}"));
                let reply = world.client.send(Method::DELETE, &path, None).await;
                assert_eq!(reply.status, StatusCode::NO_CONTENT);
            }
            "app" => assert_eq!(app.give_up().await, StatusCode::NO_CONTENT),
            _ => {
                world
                    .run("UPDATE moves SET used_at = now() - interval '25 hours', started_at = now() - interval '26 hours'")
                    .await;
                moves::prune(&world.setup.pool, chrono::Utc::now())
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            app.piece(1, FIRST, 500, &FIRST[500..]).await.status,
            StatusCode::UNAUTHORIZED
        );
        world.work();
        world.until("NOT left_over").await;
        assert_eq!(world.mover.left(), 0, "{how}");
        // The next one finds an empty place.
        world.run("DELETE FROM moves").await;
        std::fs::rename(
            world.mover.claude().join(".triple-c-moves").join(MOVE),
            world.mover.claude().join("away"),
        )
        .unwrap();
        world.begun().await;
        world.finish().await;
    }
}

#[tokio::test]
async fn a_pass_that_ends_while_a_piece_is_on_its_way_is_good_for_nothing_after_it() {
    for sql in [
        "UPDATE users SET blocked = true",
        "UPDATE moves SET state = 'ended', pass_hash = NULL, ended_at = now(),
             bundle_sha256 = NULL, bundle_size = NULL, received = 0",
    ] {
        let world = World::new().await;
        let app = world.begun().await;
        ok(app.announce(1, FIRST).await);
        let (is_there, go_on) = world.mover.hold_piece();
        let sender = app.clone();
        let piece = tokio::spawn(async move { sender.piece(1, FIRST, 0, FIRST).await });
        soon(is_there).await.unwrap();
        // Nothing is locked while the system takes its time.
        soon(world.run(&format!("SET lock_timeout = '10s'; {sql}"))).await;
        go_on.send(()).unwrap();
        let reply = piece.await.unwrap();
        // It may have come. The next is not let in.
        assert!(
            matches!(reply.status.as_u16(), 200 | 401),
            "{}",
            reply.text()
        );
        assert_eq!(app.show().await.status, StatusCode::UNAUTHORIZED);
        let pieces = world.mover.knobs().pieces.len();
        assert_eq!(
            app.piece(1, FIRST, 0, FIRST).await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(world.mover.knobs().pieces.len(), pieces);
        world.finish().await;
    }
}

#[tokio::test]
async fn a_piece_that_a_broken_connection_cut_off_is_sent_again() {
    let mut world = World::new().await;
    // One that comes back with the credential that it had.
    world.system = add_system(&world.setup.pool, world.setup.ann, "other").await;
    let (credential, ..) = enrol(&world.setup.pool, world.system).await;
    let authorization = with_credential(&credential);
    let machine = connect_with(&world.setup, world.system, &world.mover, &authorization).await;
    world.machine = Some(machine);
    let app = world.begun().await;
    ok(app.announce(1, FIRST).await);
    let half = FIRST.len() / 2;
    ok(app.piece(1, FIRST, 0, &FIRST[..half]).await);

    let (is_there, go_on) = world.mover.hold_piece();
    let sender = app.clone();
    let piece = tokio::spawn(async move { sender.piece(1, FIRST, half, &FIRST[half..]).await });
    soon(is_there).await.unwrap();
    world.machine = None;
    let reply = soon(piece).await.unwrap();
    assert!(reply.status.is_server_error(), "{}", reply.text());
    assert!(reply.json()["code"].is_string(), "{}", reply.text());
    drop(go_on);
    // The app hears what has come for sure, and its place is free again.
    assert_eq!(app.show().await.json()["bundle"]["received"], half);

    let machine = connect_with(&world.setup, world.system, &world.mover, &authorization).await;
    world.machine = Some(machine);
    ok(app.piece(1, FIRST, half, &FIRST[half..]).await);
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);
    world.finish().await;
}

/// Else a move that was cancelled at that moment would stay in the system.
#[tokio::test]
async fn one_that_ends_while_it_is_begun_is_removed_all_the_same() {
    let world = World::new().await;
    let app = world.app().await;
    let (is_there, go_on) = world.mover.hold_question();
    let sender = app.clone();
    let plan = tokio::spawn(async move { sender.plan().await });
    soon(is_there).await.unwrap();
    assert_eq!(app.give_up().await, StatusCode::NO_CONTENT);
    // Nothing is there yet, and that is what is seen.
    world.until("NOT left_over").await;
    go_on.send(()).unwrap();
    common::moves::is_over(&plan.await.unwrap());
    let state = world
        .mover
        .claude()
        .join(".triple-c-moves")
        .join(MOVE)
        .join("state.json");
    soon(async {
        while !std::fs::read_to_string(&state).is_ok_and(|text| text.contains("cancelled")) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    world.finish().await;
}

/// Between being let in and the first note of it: the app hears the same as at the door.
#[tokio::test]
async fn one_that_ends_just_before_it_is_begun_is_over_for_the_app() {
    let mut world = World::new().await;
    let app = world.app().await;
    world.stop_working().await;
    let pool = &world.setup.state.pool;
    let mut holder = pool.begin().await.unwrap();
    let pid = process_id(&mut holder).await;
    sqlx::query("UPDATE moves SET state = 'cancelled', ended_at = now(), pass_hash = NULL")
        .execute(&mut *holder)
        .await
        .unwrap();
    let sender = app.clone();
    let plan = tokio::spawn(async move { sender.plan().await });
    wait_for_blocked(pool, pid, 1).await;
    holder.commit().await.unwrap();
    common::moves::is_over(&plan.await.unwrap());
    assert!(world.mover.knobs().asked.is_empty());
    world.work();
    world.finish().await;
}

#[tokio::test]
async fn what_is_being_placed_comes_to_its_end_whoever_ends_the_move() {
    let mut world = World::new().await;
    let app = world.unpacked().await;
    // It is under way, and then everything is away.
    world.stop_working().await;
    accepted(app.place(2).await);
    world
        .run("UPDATE moves SET is_placing = true, tries = 1, begun_at = now()")
        .await;
    let own = world.mover.claude().join(".triple-c-moves").join(MOVE);
    let state = std::fs::read_to_string(own.join("state.json")).unwrap();
    let state = state.replace("\"sending\"", "\"placing\"");
    let state = format!(
        "{}, \"bundles\": 2, \"at\": 1}}",
        state.trim().trim_end_matches('}')
    );
    std::fs::write(own.join("state.json"), state).unwrap();
    refused(&app.send(Method::DELETE, "/api/move").await, 409, "placing");
    let path = world.path(&format!("/{MOVE}"));
    refused(
        &world.client.send(Method::DELETE, &path, None).await,
        409,
        "placing",
    );
    let mut tx = world.setup.pool.begin().await.unwrap();
    let revoked = triple_c_web::systems::revoke_all(&mut tx, world.system).await;
    revoked.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(world.one("state").await, "ended");
    assert_eq!(world.one("work").await, "place");

    world.setup.state.hub.disconnect_system(world.system);
    world.work();
    world.machine = Some(connect(&world.setup, world.system, &world.mover).await);
    world.run("UPDATE moves SET begun_at = NULL").await;
    world.until("placed IS NOT NULL").await;
    assert_eq!(world.one("state").await, "finished");
    assert!(world.mover.files().contains(&"plans/quiet-river.md".into()));

    // And one that ended before the program had begun places nothing.
    world.finish().await;
    let mut world = World::new().await;
    let app = world.unpacked().await;
    world.stop_working().await;
    accepted(app.place(2).await);
    world
        .run("UPDATE moves SET is_placing = true, state = 'ended', pass_hash = NULL, ended_at = now()")
        .await;
    world.work();
    world.until("NOT left_over").await;
    assert!(world.mover.files().is_empty());
    assert_eq!(world.mover.left(), 0);
    world.finish().await;
}

#[tokio::test]
async fn a_placed_copy_whose_app_never_came_back_is_finished() {
    let world = World::new().await;
    let app = world.unpacked().await;
    accepted(app.place(2).await);
    assert!(app.rest().await["placed"].is_object());
    world
        .run("UPDATE moves SET used_at = now() - interval '2 days', started_at = now() - interval '3 days'")
        .await;
    let now = chrono::Utc::now();
    moves::prune(&world.setup.pool, now).await.unwrap();
    assert_eq!(world.one("state").await, "finished");
    world.finish().await;
}

/// It is another program's, or somebody's who wants to harm the service.
#[tokio::test]
async fn nonsense_from_a_system_is_refused_and_bounded() {
    let world = World::new().await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    let deep = "[".repeat(20_000);
    let long = format!(
        r#"{{"ok":true,"state":"sending","why":"{}"}}"#,
        "x".repeat(100_000)
    );
    let answers = [
        String::new(),
        "<script>alert(1)</script>".into(),
        "{}".into(),
        r#"{"ok":true}"#.into(),
        r#"{"ok":false}"#.into(),
        r#"{"ok":false,"error":"<b>"}"#.into(),
        // Else good, but it says that it is not, or why.
        r#"{"ok":false,"state":"sending","unpacked":{"bundles":0,"files":0,"bytes":0}}"#.into(),
        r#"{"ok":true,"state":"sending","unpacked":{"bundles":-1,"files":0,"bytes":0}}"#.into(),
        r#"{"ok":true,"state":"sending","unpacked":{"bundles":5000,"files":0,"bytes":0}}"#.into(),
        r#"{"ok":true,"state":"sending","unpacked":{"bundles":0,"files":0,"bytes":0},"received":99999999}"#.into(),
        deep,
        long,
    ];
    for answer in answers {
        let said = answer.clone();
        let said_too_much = answer.contains("99999999");
        world.mover.knobs().says = Some(Box::new(move |_| Some(said.clone())));
        let shown: String = answer.chars().take(60).collect();
        for reply in [
            app.announce(1, FIRST).await,
            app.plan().await,
            app.send(Method::GET, "/api/move/items").await,
        ] {
            // How much of a bundle is there, a plan does not ask.
            let is_good = said_too_much && reply.status == 200;
            assert!(
                is_good || matches!(reply.status.as_u16(), 409 | 502),
                "{shown}: {}",
                reply.text()
            );
            assert!(
                !reply.text().contains("script"),
                "{shown}: {}",
                reply.text()
            );
            assert!(reply.body.len() < 1000, "{shown}");
        }
    }
    // It works for ever on nothing: then somebody has to be told.
    world.mover.knobs().says = Some(Box::new(|_| Some("nonsense".into())));
    world
        .run(
            "UPDATE moves SET received = bundle_size, unpacked = 0, plan_files = 9, plan_bytes = 9",
        )
        .await;
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(
        shown["failure"],
        json!({ "work": "unpack", "error": "unexpected" })
    );
    let log = json!(world.log().await).to_string();
    assert!(
        !log.contains("nonsense") && !log.contains("script"),
        "{log}"
    );

    // More than was announced, words that turn the page around, and an endless list.
    let item = |name: &str| json!({ "kind": "plan", "name": name, "status": "placed", "files": 1, "bytes": 1 });
    let items = json!({ "ok": true, "items": [item("a\u{202e}b\u{1b}[2J<i>")], "next": 1 });
    let items = items.to_string();
    world.mover.knobs().says = Some(Box::new(move |_| Some(items.clone())));
    let shown = ok(app.send(Method::GET, "/api/move/items").await);
    assert_eq!(shown["items"][0]["name"], "a\u{fffd}b\u{fffd}[2J<i>");
    let reply = app.send(Method::GET, "/api/move/items?from=1").await;
    refused(&reply, 502, "unexpected");
    let done = r#"{"ok":true,"state":"done","unpacked":{"bundles":0,"files":0,"bytes":0},
        "placed":{"files":18446744073709551615,"bytes":18446744073709551615},"counts":{"plan":{"placed":4294967295}}}"#;
    world.mover.knobs().says = Some(Box::new(|_| Some(done.into())));
    world
        .run("UPDATE moves SET work = 'place', failure_noted = false")
        .await;
    let shown = app.rest().await;
    assert_eq!(
        (&shown["placed"]["files"], &shown["placed"]["bytes"]),
        (&json!(9), &json!(9))
    );
    world.finish().await;
}

#[tokio::test]
async fn one_piece_of_a_user_and_four_moves_at_a_time() {
    let world = World::new().await;
    let mut others = Vec::new();
    for name in ["bob", "eve", "joe", "kim"] {
        let user = add_user(&world.setup.pool, name, false, &[]).await;
        let mover = Mover::new();
        let (system, machine) = connected(&world.setup, user, &mover).await;
        let client = Client::signed_in(&world.setup.router, &world.setup.pool, user).await;
        let app = App::started(&world.setup.router, &client, system).await;
        ok(app.plan().await);
        ok(app.announce(1, FIRST).await);
        others.push((app, mover, machine));
    }
    let app = world.begun().await;
    ok(app.announce(1, FIRST).await);
    let mut under_way = Vec::new();
    for (app, mover, _) in &others {
        let (is_there, go_on) = mover.hold_piece();
        let sender = app.clone();
        let piece = tokio::spawn(async move { sender.piece(1, FIRST, 0, FIRST).await });
        soon(is_there).await.unwrap();
        under_way.push((piece, go_on));
    }
    let (first, ..) = &others[0];
    assert_eq!(
        refused(&first.piece(1, FIRST, 0, FIRST).await, 503, "one_at_a_time"),
        1
    );
    assert_eq!(
        refused(&app.piece(1, FIRST, 0, FIRST).await, 503, "full"),
        5
    );
    // How far it is can always be asked.
    ok(first.show().await);
    // What is no piece waits for its turn.
    let question = tokio::spawn({
        let app = app.clone();
        async move { app.announce(1, FIRST).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!question.is_finished());
    for (piece, go_on) in under_way {
        go_on.send(()).unwrap();
        assert_eq!(ok(piece.await.unwrap())["received"], FIRST.len());
    }
    ok(tokio::time::timeout(HANGS, question)
        .await
        .unwrap()
        .unwrap());
    ok(app.piece(1, FIRST, 0, FIRST).await);
    world.finish().await;
}

/// What an earlier move left there, which this service may know nothing of.
#[tokio::test]
async fn an_earlier_move_in_the_system_is_cleared_away() {
    let world = World::new().await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    world.run("DELETE FROM moves").await;
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    ok(next.plan().await);
    assert_eq!(world.mover.left(), 0);

    // One that was being placed is brought to its end first.
    assert_eq!(next.give_up().await, StatusCode::NO_CONTENT);
    let world = {
        world.finish().await;
        World::new().await
    };
    world.unpacked().await;
    let own = world.mover.claude().join(".triple-c-moves").join(MOVE);
    let state = std::fs::read_to_string(own.join("state.json")).unwrap();
    let state = state.replace("\"sending\"", "\"placing\"");
    let state = format!(
        "{}, \"bundles\": 2, \"at\": 1}}",
        state.trim().trim_end_matches('}')
    );
    std::fs::write(own.join("state.json"), state).unwrap();
    world.run("DELETE FROM moves").await;
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    assert_eq!(refused(&next.plan().await, 503, "other_copy"), 5);
    soon(async {
        while next.plan().await.status != StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(world.mover.files().contains(&"plans/quiet-river.md".into()));
    world.finish().await;
}

/// One that is late says what it says, and the next bundle is on its way already.
#[tokio::test]
async fn a_late_second_start_takes_nothing_of_the_next_bundle() {
    let world = World::new().await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);
    app.send_bundle(2, SECOND, PIECE).await;
    let (size, sha256) = (FIRST.len().to_string(), sum(FIRST));
    let late = world
        .mover
        .run(&["unpack", MOVE, "1", &size, &sha256])
        .await;
    assert_eq!(late["ok"], true, "{late}");
    accepted(app.unpack(2).await);
    let shown = app.rest().await;
    assert_eq!(
        (&shown["unpacked"], &shown["failure"]),
        (&json!(2), &Value::Null)
    );
    world.finish().await;
}

#[tokio::test]
async fn whoever_misses_pieces_in_the_system_sends_them_again() {
    let world = World::new().await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    let pieces = world.mover.own(MOVE).join("pieces");
    std::fs::rename(&pieces, world.mover.own(MOVE).join("away")).unwrap();
    std::fs::create_dir(&pieces).unwrap();
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(shown["failure"]["error"], "incomplete", "{shown}");
    // So there is only one thing to do, and it helps.
    assert_eq!(shown["bundle"], Value::Null);
    refused(&app.piece(1, FIRST, 0, FIRST).await, 409, "wrong_bundle");
    refused(&app.unpack(1).await, 409, "wrong_bundle");
    app.send_bundle(1, FIRST, PIECE).await;
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);
    world.finish().await;
}

#[tokio::test]
async fn what_the_system_has_no_more_does_not_count_against_the_rest() {
    for way in ["announce", "plan", "place"] {
        let world = World::new().await;
        let app = world.begun().await;
        app.send_bundle(1, FIRST, PIECE).await;
        accepted(app.unpack(1).await);
        app.rest().await;
        // All that was announced has come, and then the system goes back.
        world.run("UPDATE moves SET sent = 1000000000").await;
        let bundles = world.mover.own(MOVE).join("bundles");
        std::fs::rename(bundles.join("1"), world.mover.own(MOVE).join("away")).unwrap();
        match way {
            "announce" => {
                refused(&app.announce(2, SECOND).await, 413, "too_much");
                world.run("UPDATE moves SET sent = 1").await;
                refused(&app.announce(2, SECOND).await, 409, "wrong_bundle");
                assert_eq!(world.one("sent").await, 0);
            }
            "plan" => {
                ok(app.plan().await);
            }
            _ => {
                accepted(app.place(1).await);
                assert_eq!(app.rest().await["failure"]["error"], "went-back");
            }
        }
        ok(app.announce(1, FIRST).await);
        world.finish().await;
    }
}

#[tokio::test]
async fn a_bundle_is_no_larger_than_the_room_that_was_asked_for() {
    let world = World::new().await;
    let app = world.app().await;
    let plan = json!({
        "format": 1, "project": "a", "files": 20_000, "bytes": 1000, "memory": "beside",
    });
    ok(app.send_json(Method::PUT, "/api/move/plan", plan).await);
    let room: u64 = 20_000 * 4096 + 1100;
    for (size, status) in [(room + 1, 413), (room, 200)] {
        let about = json!({ "size": size, "sha256": sum(FIRST) });
        let reply = app
            .send_json(Method::POST, "/api/move/bundles/1", about)
            .await;
        assert_eq!(reply.status, status, "{}", reply.text());
    }
    world.finish().await;
}

#[tokio::test]
async fn a_system_that_only_says_why_not_is_told_of() {
    let mut world = World::new().await;
    for (work, error) in [("unpack", "wrong-user"), ("place", "old-python")] {
        let app = world.unpacked().await;
        let said = json!({ "ok": false, "error": error }).to_string();
        world.mover.knobs().says = Some(Box::new(move |_| Some(said.clone())));
        let reply = app.send(Method::GET, "/api/move/system").await;
        refused(&reply, 502, "failed");
        assert_eq!(reply.json()["reason"], error);
        if work == "unpack" {
            let size = SECOND.len();
            let digest = sum(SECOND);
            world
                .run(&format!(
                    "UPDATE moves SET bundle_sha256 = '{digest}', bundle_size = {size},
                         received = {size}"
                ))
                .await;
            accepted(app.unpack(3).await);
        } else {
            accepted(app.place(2).await);
        }
        let shown = app.rest().await;
        assert_eq!(shown["failure"], json!({ "work": work, "error": error }));
        world.finish().await;
        world = World::new().await;
    }
    world.finish().await;
}

/// Whoever only looks holds the lock for a moment.
#[tokio::test]
async fn a_system_that_is_busy_at_the_first_look_is_asked_again_soon() {
    let timing = MoveTiming {
        look_later: Duration::from_secs(3600),
        ..quick()
    };
    let world = World::with(timing).await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    let mut is_first = true;
    world.mover.knobs().says = Some(Box::new(move |_| {
        let busy = r#"{"ok":true,"state":"sending","working":true,"unpacked":{"bundles":0,"files":0,"bytes":0}}"#;
        std::mem::take(&mut is_first).then(|| busy.into())
    }));
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);
    world.finish().await;
}

#[tokio::test]
async fn what_is_left_in_a_system_is_not_forgotten_however_long_it_is_away() {
    let mut world = World::new().await;
    let app = world.begun().await;
    app.send_bundle(1, FIRST, PIECE).await;
    world.stop_working().await;
    assert_eq!(app.give_up().await, StatusCode::NO_CONTENT);
    let long_ago = "UPDATE moves SET ended_at = now() - interval '400 days'";
    for (column, value, back) in [("left_over", "true", "true"), ("work", "'place'", "NULL")] {
        world
            .run(&format!(
                "{long_ago}; UPDATE moves SET left_over = false, work = NULL;
                 UPDATE moves SET {column} = {value}"
            ))
            .await;
        let now = chrono::Utc::now();
        assert_eq!(moves::prune(&world.setup.pool, now).await.unwrap(), 0);
        world
            .run(&format!("UPDATE moves SET {column} = {back}"))
            .await;
    }
    world.run("UPDATE moves SET left_over = true").await;
    world.work();
    world.until("NOT left_over").await;
    assert_eq!(world.mover.left(), 0);
    let now = chrono::Utc::now();
    assert_eq!(moves::prune(&world.setup.pool, now).await.unwrap(), 1);
    world.finish().await;
}

/// It says of a cancelled move that it is being placed, and then that it is not.
#[tokio::test]
async fn a_system_that_contradicts_itself_is_not_asked_without_a_pause() {
    let timing = MoveTiming {
        again: Duration::from_secs(3600),
        ..quick()
    };
    let world = World::with(timing).await;
    let app = world.begun().await;
    world.mover.knobs().says = Some(Box::new(|asked| {
        Some(match asked[0].as_str() {
            "cancel" => r#"{"ok":false,"error":"wrong-state","state":"placing"}"#.into(),
            _ => r#"{"ok":true,"state":"sending","unpacked":{"bundles":0,"files":0,"bytes":0}}"#
                .into(),
        })
    }));
    assert_eq!(app.give_up().await, StatusCode::NO_CONTENT);
    world
        .until("coalesce(look_at > now() + interval '30 minutes', false)")
        .await;
    assert_eq!(world.one("left_over").await, true);
    world.finish().await;
}

/// Eight whose systems are always at work, and one who comes after them by their ID.
#[tokio::test]
async fn everybody_has_their_turn() {
    let setup = Setup::empty(|state| {
        state.move_timing = MoveTiming {
            look: Duration::ZERO,
            look_later: Duration::ZERO,
            ..quick()
        }
    })
    .await;
    let mut users = Vec::new();
    for n in 0..9 {
        users.push(add_user(&setup.pool, &format!("user-{n}"), false, &[]).await);
    }
    users.sort();
    let mut all = Vec::new();
    for user in users {
        let mover = Mover::new();
        let (system, machine) = connected(&setup, user, &mover).await;
        let app = App::started(&setup.router, &setup.client(user).await, system).await;
        ok(app.plan().await);
        app.send_bundle(1, FIRST, PIECE).await;
        accepted(app.unpack(1).await);
        all.push((app, mover, machine));
    }
    for (_, mover, _) in &all {
        mover.knobs().says = Some(Box::new(|_| {
            Some(r#"{"ok":true,"state":"sending","working":true,"unpacked":{"bundles":0,"files":0,"bytes":0}}"#.into())
        }));
    }
    let state = setup.state.clone();
    let worker = tokio::spawn(moves::run(state.clone(), state.stopping.clone()));
    let asked = |n: usize| all[n].1.knobs().asked.len();
    let before = asked(8);
    soon(async {
        while asked(8) < before + 5 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    worker.abort();
    setup.finish().await;
}

#[tokio::test]
async fn who_waited_while_the_pass_ended_hears_nothing_of_the_system() {
    for path in ["/api/move/items", "/api/move/system"] {
        let world = World::new().await;
        let app = world.begun().await;
        let (is_there, go_on) = world.mover.hold_question();
        let send = |path: &'static str| {
            let app = app.clone();
            tokio::spawn(async move { app.send(Method::GET, path).await })
        };
        let first = send("/api/move/system");
        soon(is_there).await.unwrap();
        let asked = world.mover.knobs().asked.len();
        let second = send(path);
        // Should it come later than this on a slow machine, it is refused all the same.
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!second.is_finished());
        let end = world
            .client
            .send(Method::DELETE, &world.path(&format!("/{MOVE}")), None)
            .await;
        assert_eq!(end.status, StatusCode::NO_CONTENT);
        world.mover.knobs().says = Some(Box::new(|_| None));
        go_on.send(()).unwrap();
        soon(first).await.unwrap();
        let late = soon(second).await.unwrap();
        common::moves::is_over(&late);
        let asked_since = world.mover.knobs().asked[asked..].to_vec();
        assert!(
            asked_since.iter().filter(|one| one[0] == "state").count() <= 1,
            "{asked_since:?}"
        );
        world.finish().await;
    }
}

#[tokio::test]
async fn slow_pieces_leave_room_for_what_the_owner_does() {
    let world = World::new().await;
    let app = world.begun().await;
    let mut slow = Vec::new();
    for _ in 0..2 {
        let zeros = "0".repeat(64);
        let path = format!("/api/move/bundles/1/0?bundle={zeros}&sha256={zeros}");
        let mut request = app.request(Method::PUT, &path);
        let (reading, is_read) = tokio::sync::oneshot::channel();
        let mut reading = Some(reading);
        // It is read once it has its room, and never ends.
        let body = futures_util::stream::poll_fn(move |_| {
            reading.take().map(|reading| reading.send(()));
            std::task::Poll::<Option<Result<bytes::Bytes, std::io::Error>>>::Pending
        });
        *request.body_mut() = axum::body::Body::from_stream(body);
        let router = world.setup.router.clone();
        slow.push(tokio::spawn(
            async move { common::send(&router, request).await },
        ));
        soon(is_read).await.unwrap();
    }
    // It is read, and only then found to be wrong.
    let wrong = json!({ "name": "another" });
    let reply = world
        .client
        .send(Method::POST, "/api/systems", Some(wrong))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    slow.iter().for_each(|one| one.abort());
    world.finish().await;
}

/// The disk was full, and nobody has the app open any more.
#[tokio::test]
async fn the_owner_has_placing_tried_again() {
    for has_ended in [false, true] {
        let world = World::new().await;
        let app = world.unpacked().await;
        let again = world.path(&format!("/{MOVE}/place"));
        let again = async || world.client.send(Method::POST, &again, None).await;
        refused(&again().await, 409, "not_placed");
        world.mover.begin_placing(MOVE, 2);
        let full = |at: u32| {
            json!({
                "ok": true, "state": "placing", "unpacked": { "bundles": 2, "files": 0, "bytes": 0 },
                "failed": { "verb": "place", "error": "no-room", "at": at },
            })
            .to_string()
        };
        let mut at = 0;
        world.mover.knobs().cut_off = usize::MAX;
        world.mover.knobs().says = Some(Box::new(move |_| {
            at += 1;
            Some(full(at))
        }));
        accepted(app.place(2).await);
        world.until("failure IS NOT NULL").await;
        if has_ended {
            let mut tx = world.setup.pool.begin().await.unwrap();
            sqlx::query("UPDATE moves SET used_at = now() - interval '2 days'")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let now = chrono::Utc::now();
            moves::prune(&world.setup.pool, now).await.unwrap();
            assert_eq!(world.one("state").await, "ended");
            // It is tried by itself too, but only now and then.
            world
                .until("coalesce(look_at > now() + interval '30 minutes', false)")
                .await;
        }
        let list = world.client.get(&world.path("")).await.json();
        let shown = &list["moves"][0];
        assert_eq!(shown["failure"]["error"], "no-room", "{shown}");
        assert_eq!(
            (&shown["is_placing"], &shown["placed"]),
            (&json!(true), &Value::Null)
        );
        // There is room now.
        world.mover.knobs().cut_off = 0;
        world.mover.knobs().says = None;
        accepted_empty(&again().await);
        world.until("placed IS NOT NULL").await;
        assert!(world.mover.files().contains(&"plans/quiet-river.md".into()));
        refused(&again().await, 409, "placed");
        let log = world.log().await;
        let tried = log.iter().filter(|(action, ..)| action == "retry_move");
        assert_eq!(tried.count(), 1);
        world.finish().await;
    }
}

#[tokio::test]
async fn a_copy_that_can_never_be_placed_can_be_taken_back() {
    for has_ended in [false, true] {
        let world = World::new().await;
        let app = world.unpacked().await;
        world.mover.begin_placing(MOVE, 2);
        let list = world.mover.own(MOVE).join("bundles/2/list");
        std::fs::rename(&list, world.mover.own(MOVE).join("away")).unwrap();
        let back = world.path(&format!("/{MOVE}/take-back"));
        let back = async || world.client.send(Method::POST, &back, None).await;
        // Not while it is under way.
        world.mover.knobs().cut_off = usize::MAX;
        let busy = r#"{"ok":true,"state":"placing","working":true,"unpacked":{"bundles":2,"files":0,"bytes":0}}"#;
        world.mover.knobs().says = Some(Box::new(|_| Some(busy.into())));
        accepted(app.place(2).await);
        world.run("UPDATE moves SET is_placing = true").await;
        refused(&back().await, 409, "placing");
        world.mover.knobs().cut_off = 0;
        world.mover.knobs().says = None;
        world.until("failure IS NOT NULL").await;
        if has_ended {
            world
                .run("UPDATE moves SET used_at = now() - interval '2 days'")
                .await;
            let now = chrono::Utc::now();
            moves::prune(&world.setup.pool, now).await.unwrap();
        }
        // Neither the app nor the owner can cancel it, but this goes.
        accepted_empty(&back().await);
        assert!(!app.is_let_in().await);
        world.until("back IS NOT NULL").await;
        let state = if has_ended { "ended" } else { "cancelled" };
        assert_eq!(world.one("state").await, state);
        assert_eq!(world.one("work IS NULL AND NOT left_over").await, true);
        assert!(world.mover.files().is_empty());
        assert_eq!(world.mover.left(), 0);
        // And the next one is not held up.
        world.run("UPDATE moves SET id = gen_random_uuid()").await;
        let next = App::started(&world.setup.router, &world.client, world.system).await;
        ok(next.plan().await);
        world.finish().await;
    }
}

/// It was asked for, but had not begun there.
#[tokio::test]
async fn taking_back_what_never_began_to_be_placed_removes_it() {
    let world = World::new().await;
    let app = world.unpacked().await;
    world
        .run("UPDATE moves SET is_placing = true, failure = '{\"work\":\"place\",\"error\":\"cut-off\"}'")
        .await;
    let back = world.path(&format!("/{MOVE}/take-back"));
    accepted_empty(&world.client.send(Method::POST, &back, None).await);
    world.until("work IS NULL AND NOT left_over").await;
    assert!(!app.is_let_in().await);
    assert_eq!(world.one("state").await, "cancelled");
    assert_eq!(world.mover.left(), 0);
    world.finish().await;
}

#[tokio::test]
async fn an_earlier_copy_that_failed_holds_up_nobody_for_ever() {
    // The owner has it on the page, and decides.
    let world = World::new().await;
    let app = world.unpacked().await;
    world.mover.begin_placing(MOVE, 2);
    let list = world.mover.own(MOVE).join("bundles/2/list");
    std::fs::rename(&list, world.mover.own(MOVE).join("away")).unwrap();
    accepted(app.place(2).await);
    world.until("failure IS NOT NULL").await;
    world
        .run("UPDATE moves SET used_at = now() - interval '2 days'")
        .await;
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    world
        .until("coalesce(look_at > now() + interval '30 minutes', false)")
        .await;
    let reply = next.plan().await;
    refused(&reply, 409, "other_copy_failed");
    assert_eq!(
        (&reply.json()["move"], &reply.json()["reason"]),
        (&json!(MOVE), &json!("failed"))
    );

    // Nobody knows of it here any more. Then what is unchanged of it goes.
    world
        .run(&format!("DELETE FROM moves WHERE id = '{MOVE}'"))
        .await;
    assert_eq!(refused(&next.plan().await, 503, "other_copy"), 5);
    soon(async {
        while next.plan().await.status != StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    assert!(world.mover.files().is_empty());
    world.finish().await;
}

/// Half placed, and neither placing nor taking back can go on until this is moved away.
async fn stuck(world: &World) -> std::path::PathBuf {
    world.unpacked().await;
    world.mover.begin_placing(MOVE, 2);
    let log = world.mover.own(MOVE).join("log");
    std::fs::create_dir(&log).unwrap();
    let failed = world.mover.run(&["place", MOVE, "2"]).await;
    assert_eq!(failed["error"], "failed", "{failed}");
    log
}

async fn taken_back_by_itself(world: &World) -> usize {
    let log = world.log().await;
    let of = log.iter().filter(|(action, ..)| action == "take_back_move");
    let detail = json!({ "by": "service", "move": MOVE });
    of.filter(|(_, result, said)| result == "ok" && *said == detail)
        .count()
}

/// Asks again and again until this is the answer. Until then it is the one to wait.
async fn plan_until(app: &App, status: StatusCode) -> Reply {
    soon(async {
        loop {
            let reply = app.plan().await;
            if reply.status == status {
                return reply;
            }
            refused(&reply, 503, "other_copy");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
}

#[tokio::test]
async fn a_copy_that_nobody_knows_and_that_cannot_be_taken_back_says_why() {
    // What it says itself is told at once, and not only after this.
    let world = World::with(MoveTiming {
        grace: Duration::from_secs(3600),
        ..quick()
    })
    .await;
    let log = stuck(&world).await;
    world.run("DELETE FROM moves").await;
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    refused(&next.plan().await, 503, "other_copy");
    assert_eq!(taken_back_by_itself(&world).await, 1);
    for _ in 0..2 {
        let reply = plan_until(&next, StatusCode::CONFLICT).await;
        refused(&reply, 409, "other_copy_failed");
        let said = reply.json();
        assert_eq!(
            (&said["move"], &said["reason"], &said["why"]),
            (&json!(MOVE), &json!("failed"), &json!("EISDIR"))
        );
    }
    // It is tried again all the same, but is one thing in the log.
    std::fs::rename(&log, world.mover.own(MOVE).join("away")).unwrap();
    soon(async {
        while next.plan().await.status != StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert_eq!(taken_back_by_itself(&world).await, 1);
    assert!(world.mover.files().is_empty());
    world.finish().await;
}

/// Then nothing in the system changes, and the only failure there is an older one.
#[tokio::test]
async fn taking_back_that_cannot_even_begin_is_said_and_written_down_once() {
    let world = World::new().await;
    stuck(&world).await;
    let own = world.mover.own(MOVE);
    // As if nothing could be written there, also for root.
    let in_the_way = ["state.json.new", "failed.json.new"];
    for name in in_the_way {
        std::fs::create_dir(own.join(name)).unwrap();
    }
    world.run("DELETE FROM moves").await;
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    // It may only just have been started.
    refused(&next.plan().await, 503, "other_copy");
    for _ in 0..3 {
        let reply = plan_until(&next, StatusCode::CONFLICT).await;
        refused(&reply, 409, "other_copy_failed");
        assert_eq!(reply.json()["reason"], "failed");
    }
    assert_eq!(taken_back_by_itself(&world).await, 1);
    for name in in_the_way.into_iter().chain(["log"]) {
        std::fs::rename(own.join(name), own.join(format!("{name}-away"))).unwrap();
    }
    soon(async {
        while next.plan().await.status != StatusCode::OK {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert_eq!(taken_back_by_itself(&world).await, 1);
    world.finish().await;
}

/// After an older database was put back, which still wants something else of it.
#[tokio::test]
async fn a_copy_that_was_taken_back_is_not_asked_for_again() {
    for work in ["unpack", "place"] {
        for is_done in [false, true] {
            for state in ["open", "ended"] {
                let world = World::new().await;
                let app = world.unpacked().await;
                world.mover.begin_placing(MOVE, 2);
                let log = world.mover.own(MOVE).join("log");
                if !is_done {
                    std::fs::create_dir(&log).unwrap();
                }
                let back = world.mover.run(&["take-back", MOVE]).await;
                assert_eq!(back["ok"], is_done, "{back}");
                if !is_done {
                    std::fs::rename(&log, log.with_extension("away")).unwrap();
                }
                world
                    .run(&format!(
                        "UPDATE moves SET work = '{work}', is_placing = '{work}' = 'place',
                             bundle_sha256 = repeat('a', 64), bundle_size = 5, state = '{state}',
                             ended_at = CASE WHEN '{state}' = 'ended' THEN now() END,
                             pass_hash = CASE WHEN '{state}' = 'open' THEN pass_hash END"
                    ))
                    .await;
                world.until("back IS NOT NULL").await;
                assert_eq!(
                    world.one("work IS NULL AND NOT is_placing AND failure IS NULL AND ended_at IS NOT NULL").await,
                    true
                );
                let now = if state == "open" { "cancelled" } else { state };
                assert_eq!(world.one("state").await, now);
                assert!(!app.is_let_in().await);
                assert!(world.mover.files().is_empty());
                world.finish().await;
            }
        }
    }
}

/// Killed as it began to be taken back. What had failed before is no failure of that.
#[tokio::test]
async fn an_older_failure_is_not_taken_for_one_of_taking_back() {
    let world = World::new().await;
    let log = stuck(&world).await;
    let path = world.mover.own(MOVE).join("state.json");
    let state = std::fs::read_to_string(&path).unwrap();
    let state = state.replace("\"placing\"", "\"taking-back\", \"is_half\": true");
    std::fs::write(&path, state).unwrap();
    std::fs::rename(&log, world.mover.own(MOVE).join("away")).unwrap();
    world.run("DELETE FROM moves").await;
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    refused(&next.plan().await, 503, "other_copy");
    ok(plan_until(&next, StatusCode::OK).await);
    world.finish().await;
}

/// Such as after a backup of the database was put back.
#[tokio::test]
async fn a_copy_that_an_older_database_knows_is_shown_to_its_owner_again() {
    for is_taking_back in [false, true] {
        let world = World::new().await;
        let log = stuck(&world).await;
        if is_taking_back {
            let failed = world.mover.run(&["take-back", MOVE]).await;
            assert_eq!(failed["error"], "failed", "{failed}");
        }
        world
            .run(
                "UPDATE moves SET state = 'ended', ended_at = now(), pass_hash = NULL, work = NULL,
                     is_placing = false, left_over = false, failure = NULL",
            )
            .await;
        let next = App::started(&world.setup.router, &world.client, world.system).await;
        refused(&next.plan().await, 503, "other_copy");
        assert_eq!(taken_back_by_itself(&world).await, 1);
        world.until("failure IS NOT NULL").await;
        let listed = world.client.get(&world.path("")).await.json();
        let listed = listed["moves"]
            .as_array()
            .unwrap_or_else(|| listed.as_array().unwrap());
        let shown = listed.iter().find(|one| one["id"] == MOVE).unwrap();
        assert_eq!(
            shown["failure"],
            json!({ "work": "take-back", "error": "failed", "why": "EISDIR" })
        );
        let reply = plan_until(&next, StatusCode::CONFLICT).await;
        refused(&reply, 409, "other_copy_failed");
        assert_eq!(reply.json()["why"], "EISDIR");
        // Now the owner can do something about it.
        std::fs::rename(&log, world.mover.own(MOVE).join("away")).unwrap();
        let back = world.path(&format!("/{MOVE}/take-back"));
        accepted_empty(&world.client.send(Method::POST, &back, None).await);
        world.until("back IS NOT NULL").await;
        ok(next.plan().await);
        assert_eq!(taken_back_by_itself(&world).await, 1);
        world.finish().await;
    }
}

/// Others than the owner see nothing of it and change nothing.
#[tokio::test]
async fn only_the_owner_sees_the_things_and_takes_them_back() {
    let world = World::new().await;
    let app = world.unpacked().await;
    let root = add_user(&world.setup.pool, "root", true, &[]).await;
    let root = world.setup.client(root).await;
    let elsewhere = add_system(&world.setup.pool, world.setup.ann, "elsewhere").await;
    let elsewhere = format!("/api/systems/{}/moves/{MOVE}", elsewhere.0);
    let here = world.path(&format!("/{MOVE}"));
    for (client, path) in [(&root, &here), (&world.client, &elsewhere)] {
        let items = client.get(&format!("{path}/items")).await;
        assert_eq!(items.status, StatusCode::NOT_FOUND);
        let back = client
            .send(Method::POST, &format!("{path}/take-back"), None)
            .await;
        assert_eq!(back.status, StatusCode::NOT_FOUND);
        let again = client
            .send(Method::POST, &format!("{path}/place"), None)
            .await;
        assert_eq!(again.status, StatusCode::NOT_FOUND);
    }
    let back = format!("{here}/take-back");
    let early = world.client.send(Method::POST, &back, None).await;
    refused(&early, 409, "not_placed");
    accepted(app.place(2).await);
    app.rest().await;
    // The app never says that it is done. Taking it back ends it.
    accepted_empty(&world.client.send(Method::POST, &back, None).await);
    assert!(!app.is_let_in().await);
    world.until("back IS NOT NULL").await;
    assert!(world.mover.files().is_empty());
    world.finish().await;
}
