//! The code and the pass with which the desktop app gets in to copy a project into a system.
//! That they open nothing else, and that nothing else opens these routes, is in
//! `tests/access.rs`.

use axum::body::Body;
use axum::http::{header, Method, StatusCode};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::routes::router;
use triple_c_web::systems::{self, SystemId};
use triple_c_web::{activity, moves, users};
use uuid::Uuid;

mod common;

use common::enrol::add_system;
use common::moves::{code_in, is_over, new_code, App, NO_CODE, NO_PASS};
use common::{add_user, process_id, send, wait_for_blocked, Client};

struct World {
    pool: PgPool,
    router: Router,
    ann: Uuid,
    system: SystemId,
    client: Client,
}

impl World {
    async fn new() -> World {
        let pool = common::test_db().await;
        let router = router(common::state(pool.clone()));
        let ann = add_user(&pool, "ann", false, &[]).await;
        let system = add_system(&pool, ann, "box").await;
        let client = Client::signed_in(&router, &pool, ann).await;
        World {
            pool,
            router,
            ann,
            system,
            client,
        }
    }

    async fn app(&self) -> App {
        App::started(&self.router, &self.client, self.system).await
    }

    fn path(&self) -> String {
        format!("/api/systems/{}/moves", self.system.0)
    }

    async fn list(&self) -> Vec<Value> {
        let reply = self.client.get(&self.path()).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()["moves"].as_array().unwrap().clone()
    }

    async fn states(&self) -> Vec<String> {
        let list = self.list().await;
        let states = list.iter().map(|one| one["state"].as_str().unwrap().into());
        states.collect()
    }

    /// What is in the log, the oldest first, with who did it.
    async fn log(&self) -> Vec<(String, String, Value)> {
        let rows = activity::list(&self.pool, None, 200).await.unwrap();
        let rows = rows.into_iter().rev();
        rows.map(|row| (row.actor_label, row.action, row.detail))
            .collect()
    }

    async fn run(&self, sql: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// All of every table that these are about, as text. Bytes show as hex.
    async fn stored(&self) -> String {
        sqlx::query_scalar(
            "SELECT concat((SELECT string_agg(m::text, ';') FROM moves m),
                 (SELECT string_agg(a::text, ';') FROM activity a))",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn finish(self) {
        common::drop_test_db(self.pool).await;
    }
}

const ANN: &str = "ann@example.com";

fn in_hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

fn time(value: &Value) -> DateTime<Utc> {
    value.as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn a_code_is_shown_once_and_gives_the_app_a_pass() {
    let world = World::new().await;
    assert_eq!(world.list().await, Vec::<Value>::new());

    let made = world.client.send(Method::POST, &world.path(), None).await;
    assert_eq!(made.status, StatusCode::CREATED);
    assert_eq!(made.headers[header::CACHE_CONTROL], "no-store");
    let made = made.json();
    let code = code_in(&made);
    assert!(code.starts_with("tcwc_") && code.len() == 48, "its form");
    let lasts = time(&made["until"]) - Utc::now();
    assert!(lasts > TimeDelta::minutes(9) && lasts <= TimeDelta::minutes(10));
    let [waiting] = &world.list().await[..] else {
        panic!("there is one")
    };
    assert_eq!(
        (&waiting["id"], &waiting["state"]),
        (&made["id"], &json!("waiting"))
    );
    assert_eq!(time(&waiting["until"]), time(&made["until"]));

    let reply = App::with(&world.router, &code).start().await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
    let started = reply.json();
    let pass = started["pass"].as_str().unwrap().to_owned();
    assert!(pass.starts_with("tcwp_") && pass.len() == 48, "its form");
    let lasts = time(&started["until"]) - Utc::now();
    assert!(lasts > TimeDelta::hours(23) && lasts <= TimeDelta::hours(24));

    // What the move is for, and no more of the system or the user than their names.
    let shown = App::with(&world.router, &pass).show().await.json();
    let expected = json!({
        "id": made["id"],
        "system": { "id": world.system.0, "name": "box" },
        "account": ANN,
        "until": shown["until"],
    });
    let mut all = expected.clone();
    // And how far it is: see `tests/moves_sending.rs`.
    for (name, value) in [
        ("files", Value::Null),
        ("bytes", Value::Null),
        ("unpacked", json!(0)),
        ("bundle", Value::Null),
        ("work", Value::Null),
        ("failure", Value::Null),
        ("is_placing", json!(false)),
        ("placed", Value::Null),
        ("back", Value::Null),
        (
            "trouble",
            json!({ "code": "not_connected", "error": "the system is not connected" }),
        ),
    ] {
        all[name] = value;
    }
    assert_eq!(shown, all);
    let mut without = started.clone();
    without.as_object_mut().unwrap().remove("pass");
    without["until"] = shown["until"].clone();
    assert_eq!(without, expected);

    let list = world.list().await;
    assert_eq!(list[0]["state"], "open");
    assert_eq!(list[0]["arrived"], 0);
    // The clock of whoever looks may be wrong.
    let now = time(&world.client.get(&world.path()).await.json()["now"]);
    assert!((Utc::now() - now).abs() < TimeDelta::minutes(2));
    let stored = world.stored().await;
    assert!(stored.contains(&made["id"].as_str().unwrap().to_owned()));
    for secret in [&code, &pass] {
        for text in [
            stored.clone(),
            json!(list).to_string(),
            json!(shown).to_string(),
        ] {
            assert!(!text.contains(&secret[5..]), "a secret is there");
            assert!(!text.contains(&in_hex(secret)), "a secret is there");
        }
    }
    assert_eq!(
        world.log().await,
        [
            (ANN.into(), "create_move_code".into(), json!({})),
            (
                ANN.into(),
                "start_move".into(),
                json!({ "by": "desktop app" })
            ),
        ]
    );
    let rows = activity::list(&world.pool, None, 1).await.unwrap();
    assert_eq!(rows[0].address.as_deref(), Some("192.0.2.7"));
    assert_eq!(rows[0].target_id, Some(world.system.0));
    assert_eq!(rows[0].actor_id, Some(world.ann));
    world.finish().await;
}

#[tokio::test]
async fn a_code_is_good_once() {
    let world = World::new().await;
    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    let first = code.start().await;
    assert_eq!(first.status, StatusCode::CREATED);
    let again = code.start().await;
    is_over(&again);
    // One that never was looks the same, and so does such a pass.
    is_over(&App::with(&world.router, NO_CODE).start().await);
    is_over(&App::with(&world.router, NO_PASS).show().await);
    // The first is not harmed.
    let pass = first.json()["pass"].as_str().unwrap().to_owned();
    assert!(App::with(&world.router, &pass).is_let_in().await);
    assert_eq!(world.log().await.len(), 2);
    world.finish().await;
}

/// Runs `these` so that all of them wait for a transaction which has done `first`, and then
/// go on at once.
async fn all_at_once(world: &World, first: &str, these: Vec<(App, Method, &str)>) -> Vec<u16> {
    let mut holder = world.pool.begin().await.unwrap();
    let pid = process_id(&mut holder).await;
    let first = sqlx::AssertSqlSafe(first.to_owned());
    sqlx::raw_sql(first).execute(&mut *holder).await.unwrap();
    let count = these.len() as i64;
    let mut waiting = Vec::new();
    for (app, method, path) in these {
        let path = path.to_owned();
        waiting.push(tokio::spawn(async move {
            let reply = app.send(method, &path).await;
            // Also of what ended after it was let in.
            if reply.status == StatusCode::UNAUTHORIZED {
                is_over(&reply);
            }
            reply.status.as_u16()
        }));
    }
    wait_for_blocked(&world.pool, pid, count).await;
    holder.commit().await.unwrap();
    let mut statuses = Vec::new();
    for one in waiting {
        statuses.push(one.await.unwrap());
    }
    statuses.sort();
    statuses
}

fn lock(world: &World) -> String {
    let id = world.system.0;
    format!("SELECT FROM systems WHERE id = '{id}' FOR UPDATE")
}

#[tokio::test]
async fn of_two_uses_at_once_one_counts() {
    let world = World::new().await;
    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    let start = || (code.clone(), Method::POST, "/api/move");
    let statuses = all_at_once(&world, &lock(&world), vec![start(), start(), start()]).await;
    assert_eq!(statuses, [201, 401, 401]);
    assert_eq!(world.states().await, ["open"]);
    assert_eq!(world.log().await.len(), 2);

    // Whoever ends it, it ends once.
    let open: Uuid = world.list().await[0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(!open.is_nil());
    world.run("DELETE FROM moves").await;
    let app = world.app().await;
    let before = world.log().await.len();
    let these = vec![
        (app.clone(), Method::DELETE, "/api/move"),
        (app.clone(), Method::DELETE, "/api/move"),
        (app.clone(), Method::POST, "/api/move/finish"),
    ];
    world.run("UPDATE moves SET placed = '{}'").await;
    let statuses = all_at_once(&world, &lock(&world), these).await;
    assert_eq!(statuses, [204, 401, 401]);
    assert_eq!(world.log().await.len(), before + 1);
    assert!(!app.is_let_in().await);
    world.finish().await;
}

/// Whoever takes it away does not see what is only about to be saved.
#[tokio::test]
async fn what_is_taken_away_meanwhile_gives_no_pass() {
    for (what, sql) in [
        (
            "blocked",
            "UPDATE users SET blocked = true WHERE id = 'OWNER'",
        ),
        ("deleted", "DELETE FROM systems WHERE id = 'SYSTEM'"),
    ] {
        let world = World::new().await;
        let sql = sql.replace("OWNER", &world.ann.to_string());
        let sql = sql.replace("SYSTEM", &world.system.0.to_string());
        let code = App::with(&world.router, &new_code(&world.client, world.system).await);
        let these = vec![(code, Method::POST, "/api/move")];
        assert_eq!(all_at_once(&world, &sql, these).await, [401], "{what}");
        let open: i64 = sqlx::query_scalar("SELECT count(*) FROM moves WHERE state = 'open'")
            .fetch_one(&world.pool)
            .await
            .unwrap();
        assert_eq!(open, 0, "{what}");
        world.finish().await;

        // The same with a pass, whose request was let in before.
        let world = World::new().await;
        let app = world.app().await;
        let sql = match what {
            "blocked" => format!("UPDATE users SET blocked = true WHERE id = '{}'", world.ann),
            _ => format!("DELETE FROM systems WHERE id = '{}'", world.system.0),
        };
        let these = vec![(app, Method::POST, "/api/move/finish")];
        assert_eq!(all_at_once(&world, &sql, these).await, [401], "{what}");
        assert_eq!(world.log().await.len(), 2, "{what}");
        world.finish().await;
    }
}

/// Else hanging up early would hide a wrong one from the limit, or leave a code half used.
#[tokio::test]
async fn a_code_is_used_up_also_if_nobody_waits_for_the_answer() {
    let world = World::new().await;
    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    let mut holder = world.pool.begin().await.unwrap();
    let pid = process_id(&mut holder).await;
    let lock = sqlx::AssertSqlSafe(lock(&world));
    sqlx::raw_sql(lock).execute(&mut *holder).await.unwrap();
    let app = code.clone();
    let request = tokio::spawn(async move { app.start().await.status });
    wait_for_blocked(&world.pool, pid, 1).await;
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    holder.commit().await.unwrap();
    common::machine::soon(async {
        while world.states().await != ["open"] {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    world.finish().await;
}

#[tokio::test]
async fn a_code_ends_after_ten_minutes() {
    let world = World::new().await;
    for (age, is_good) in [("9 minutes 50 seconds", true), ("10 minutes", false)] {
        world.run("DELETE FROM moves").await;
        let code = new_code(&world.client, world.system).await;
        let older = format!("UPDATE moves SET created_at = created_at - interval '{age}'");
        world.run(&older).await;
        assert_eq!(world.list().await.len(), usize::from(is_good), "{age}");
        let status = App::with(&world.router, &code).start().await.status;
        assert_eq!(status == StatusCode::CREATED, is_good, "{age}");
        assert_eq!(status == StatusCode::UNAUTHORIZED, !is_good, "{age}");
    }
    world.finish().await;
}

#[tokio::test]
async fn a_pass_ends_when_it_is_not_used_for_a_day_and_after_a_week() {
    let world = World::new().await;
    for (started, used, is_good) in [
        ("23 hours 59 minutes", "23 hours 59 minutes", true),
        ("24 hours", "24 hours", false),
        ("6 days 23 hours 59 minutes", "1 hour", true),
        ("7 days", "1 hour", false),
    ] {
        world.run("DELETE FROM moves").await;
        let app = world.app().await;
        let older = format!(
            "UPDATE moves SET started_at = now() - interval '{started}',
                 used_at = now() - interval '{used}'"
        );
        world.run(&older).await;
        let shown = world.list().await.remove(0);
        let state = if is_good { "open" } else { "ended" };
        assert_eq!(shown["state"], state, "{started} {used}");
        assert_eq!(shown["until"].is_string(), is_good, "{started} {used}");
        assert_eq!(shown["ended_at"].is_string(), !is_good, "{started} {used}");
        assert_eq!(app.is_let_in().await, is_good, "{started} {used}");
        if !is_good {
            assert_eq!(app.finish().await, StatusCode::UNAUTHORIZED);
            // It is not in the way of a new one.
            let other = world.app().await;
            assert_eq!(world.states().await, ["open", "ended"]);
            assert!(other.is_let_in().await && !app.is_let_in().await);
        }
    }
    world.finish().await;
}

#[tokio::test]
async fn a_new_code_takes_the_place_of_one_that_was_not_used() {
    let world = World::new().await;
    let first = App::with(&world.router, &new_code(&world.client, world.system).await);
    let second = App::with(&world.router, &new_code(&world.client, world.system).await);
    assert_eq!(world.states().await, ["waiting"]);
    assert_eq!(first.start().await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(second.start().await.status, StatusCode::CREATED);

    // But not of a move that goes on. In another system there can be one.
    let reply = world.client.send(Method::POST, &world.path(), None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("is not finished"), "{}", reply.text());
    let other = add_system(&world.pool, world.ann, "other").await;
    let other = App::started(&world.router, &world.client, other).await;
    assert_eq!(other.show().await.json()["system"]["name"], "other");
    assert_eq!(world.states().await, ["open"]);
    world.finish().await;
}

#[tokio::test]
async fn the_app_ends_its_move_and_the_pass_with_it() {
    let world = World::new().await;
    for (is_finished, state, action) in [
        (true, "finished", "finish_move"),
        (false, "cancelled", "cancel_move"),
    ] {
        world.run("DELETE FROM moves; DELETE FROM activity").await;
        let app = world.app().await;
        if is_finished {
            world
                .run("UPDATE moves SET placed = '{}', is_placing = true")
                .await;
        }
        let end = async || match is_finished {
            true => app.finish().await,
            false => app.give_up().await,
        };
        assert_eq!(end().await, StatusCode::NO_CONTENT);
        assert_eq!(end().await, StatusCode::UNAUTHORIZED);
        assert!(!app.is_let_in().await);
        let shown = world.list().await.remove(0);
        assert_eq!(shown["state"], state);
        assert!(shown["ended_at"].is_string() && shown["until"].is_null());
        let log = world.log().await;
        let by_app = json!({ "by": "desktop app" });
        assert_eq!(log[2..], [(ANN.into(), action.into(), by_app)]);
    }
    world.finish().await;
}

#[tokio::test]
async fn the_owner_cancels_a_code_or_a_move() {
    let world = World::new().await;
    let bob = add_user(&world.pool, "bob", true, &[]).await;
    let bob_client = Client::signed_in(&world.router, &world.pool, bob).await;
    let of_bob = add_system(&world.pool, bob, "of-bob").await;
    let id = async || world.list().await[0]["id"].as_str().unwrap().to_owned();
    let cancel = async |client: &Client, system: SystemId, id: &str| {
        let path = format!("/api/systems/{}/moves/{id}", system.0);
        client.send(Method::DELETE, &path, None).await.status
    };

    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    let waiting = id().await;
    // An admin is no owner, and a move is only in its own system.
    for system in [world.system, of_bob] {
        let status = cancel(&bob_client, system, &waiting).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let elsewhere = add_system(&world.pool, world.ann, "elsewhere").await;
    for (system, id) in [(elsewhere, &*waiting), (world.system, "x")] {
        let status = cancel(&world.client, system, id).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let status = cancel(&world.client, world.system, &waiting).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    assert!(world.states().await.is_empty());

    let app = world.app().await;
    let open = id().await;
    let status = cancel(&world.client, elsewhere, &open).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(app.is_let_in().await);
    let status = cancel(&world.client, world.system, &open).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!app.is_let_in().await);
    assert_eq!(app.finish().await, StatusCode::UNAUTHORIZED);
    assert_eq!(world.states().await, ["cancelled"]);
    let status = cancel(&world.client, world.system, &open).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let log = world.log().await;
    let details = log.iter().filter(|(_, action, _)| action == "cancel_move");
    let details: Vec<_> = details.map(|(who, _, detail)| (&**who, detail)).collect();
    assert_eq!(
        details,
        [
            (ANN, &json!({ "had_started": false })),
            (ANN, &json!({ "had_started": true }))
        ]
    );
    world.finish().await;
}

#[tokio::test]
async fn blocking_the_user_ends_it_for_good() {
    let world = World::new().await;
    let root = add_user(&world.pool, "root", true, &[]).await;
    let root = Client::signed_in(&world.router, &world.pool, root).await;
    let other = add_system(&world.pool, world.ann, "other").await;
    let bob = add_user(&world.pool, "bob", false, &[]).await;
    let of_bob = add_system(&world.pool, bob, "of-bob").await;
    let bob = Client::signed_in(&world.router, &world.pool, bob).await;
    let bob = App::started(&world.router, &bob, of_bob).await;
    let app = world.app().await;
    let code = App::with(&world.router, &new_code(&world.client, other).await);

    let path = format!("/api/users/{}/blocked", world.ann);
    let block = async |blocked: bool| {
        let body = json!({ "blocked": blocked });
        let reply = root.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    };
    block(true).await;
    let (_, action, detail) = world.log().await.pop().unwrap();
    assert_eq!((&*action, detail), ("block", json!({ "ended_moves": 1 })));
    for _ in 0..2 {
        assert!(!app.is_let_in().await);
        assert_eq!(app.finish().await, StatusCode::UNAUTHORIZED);
        assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
        block(false).await;
    }
    assert!(bob.is_let_in().await);

    // Also if only the flag was set, by whatever else does so.
    let client = Client::signed_in(&world.router, &world.pool, world.ann).await;
    let app = App::started(&world.router, &client, world.system).await;
    let code = App::with(&world.router, &new_code(&client, other).await);
    world.run("UPDATE users SET blocked = true").await;
    assert!(!app.is_let_in().await);
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    world.finish().await;
}

#[tokio::test]
async fn a_refused_sign_in_ends_it() {
    let world = World::new().await;
    let app = world.app().await;
    let mut tx = world.pool.begin().await.unwrap();
    users::withdraw(&mut tx, world.ann, &[]).await.unwrap();
    tx.commit().await.unwrap();
    assert!(!app.is_let_in().await);
    world.finish().await;
}

/// The machine of `system`, on a platform of its own that nobody asks.
async fn add_machine(world: &World, kind: &str) {
    let platform = match kind {
        "aws" => {
            "INSERT INTO platforms (id, name, kind, region, image_id, subnets, security_group,
                 max_systems, admins_only, image, sealed, max_running_cores,
                 max_running_memory_mib, enabled)
             VALUES (gen_random_uuid(), 'Cloud', 'aws', 'us-west-2', 'ami-1', '{subnet-1}', 'sg-1',
                 1, false, 'i', 'x', 9, 9, true)"
        }
        _ => {
            "INSERT INTO platforms (id, name, url, sealed, node, pool, storage, bridge,
                 template_vmid, vmid_first, vmid_last, network, image, max_running_cores,
                 max_running_memory_mib, enabled)
             VALUES (gen_random_uuid(), 'p', 'https://127.0.0.1:1/', 'x', 'n', 'p', 's', 'b', 1, 2,
                 3, '{\"addressing\": \"dhcp\"}', 'i', 9, 9, true)"
        }
    };
    world.run(platform).await;
    let system = world.system.0;
    world
        .run(&format!(
            "INSERT INTO machines (system_id, platform_id, cores, memory_mib, data_gib, image,
                 data_ready, wanted)
             SELECT '{system}', id, 1, 2048, 1, 'i', true, 'stopped' FROM platforms"
        ))
        .await;
}

/// Wherever its machine is.
#[tokio::test]
async fn deleting_or_shutting_out_the_system_ends_it() {
    for kind in ["by hand", "proxmox", "aws"] {
        for how in ["delete", "disconnect"] {
            let world = World::new().await;
            if kind != "by hand" {
                add_machine(&world, kind).await;
            }
            let other = add_system(&world.pool, world.ann, "other").await;
            let other = App::started(&world.router, &world.client, other).await;
            let app = world.app().await;
            let path = format!("/api/systems/{}", world.system.0);
            let reply = match how {
                "delete" => {
                    let named = json!({ "name": "box" });
                    world.client.send(Method::DELETE, &path, Some(named)).await
                }
                _ => {
                    let path = format!("{path}/disconnect");
                    world.client.send(Method::POST, &path, None).await
                }
            };
            assert!(reply.status.is_success(), "{kind}: {}", reply.text());
            assert!(!app.is_let_in().await, "{kind} {how}");
            assert_eq!(app.finish().await, StatusCode::UNAUTHORIZED);
            assert_eq!(world.states().await, ["ended"], "{kind} {how}");
            assert!(other.is_let_in().await, "{kind} {how}");

            // Nor does a new one begin while it is deleted.
            let reply = world.client.send(Method::POST, &world.path(), None).await;
            match how {
                "delete" => assert!(reply.text().contains("being deleted"), "{}", reply.text()),
                _ => assert_eq!(reply.status, StatusCode::CREATED),
            }
            world
                .run(&format!(
                    "DELETE FROM systems WHERE id = '{}'",
                    world.system.0
                ))
                .await;
            assert!(!app.is_let_in().await, "{kind} {how}");
            let left: i64 = sqlx::query_scalar("SELECT count(*) FROM moves")
                .fetch_one(&world.pool)
                .await
                .unwrap();
            assert_eq!(left, 1, "{kind} {how}");
            world.finish().await;
        }
    }
}

#[tokio::test]
async fn a_code_that_was_not_used_ends_with_the_system_too() {
    let world = World::new().await;
    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    let mut tx = world.pool.begin().await.unwrap();
    systems::revoke_all(&mut tx, world.system).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    assert!(world.states().await.is_empty());
    world.finish().await;
}

/// Nothing gives a system to somebody else yet.
#[tokio::test]
async fn whoever_has_the_system_no_more_copies_nothing_into_it() {
    let world = World::new().await;
    let bob = add_user(&world.pool, "bob", false, &[]).await;
    let give = format!("UPDATE systems SET owner_id = '{bob}' WHERE name = 'box'");
    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    world.run(&give).await;
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    world
        .run(&give.replace(&bob.to_string(), &world.ann.to_string()))
        .await;
    let app = App::with(
        &world.router,
        code.start().await.json()["pass"].as_str().unwrap(),
    );
    assert!(app.is_let_in().await);
    world.run(&give).await;
    assert!(!app.is_let_in().await);
    let bob = Client::signed_in(&world.router, &world.pool, bob).await;
    let list = bob.get(&world.path()).await.json();
    assert_eq!(list["moves"], json!([]), "it is Ann's");
    world.finish().await;
}

#[tokio::test]
async fn guessing_is_limited_and_holds_up_nobody_else() {
    let world = World::new().await;
    let app = world.app().await.at("192.0.2.9");
    assert!(app.is_let_in().await);
    let code = new_code(&world.client, add_system(&world.pool, world.ann, "b").await).await;
    let guess = |number: usize| {
        let secret = match number % 2 {
            0 => format!("{}{number:02}", &NO_CODE[..46]),
            _ => format!("{}{number:02}", &NO_PASS[..46]),
        };
        App::with(&world.router, &secret).at("192.0.2.9")
    };
    let ask = async |app: App| match app.secret.starts_with("tcwc_") {
        true => app.start().await,
        false => app.show().await,
    };
    for number in 0..30 {
        let reply = ask(guess(number)).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{number}");
    }
    for number in 30..32 {
        let reply = ask(guess(number)).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
    }
    // A good code is held up there too, and is not used up by that. Elsewhere it is good.
    let code = App::with(&world.router, &code);
    let held_up = code.at("192.0.2.9").start().await.status;
    assert_eq!(held_up, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code.start().await.status, StatusCode::CREATED);
    // So is a pass that was good before, also there.
    assert!(app.is_let_in().await);
    world.finish().await;
}

/// The app comes with it for the first time from where others guessed.
#[tokio::test]
async fn a_new_pass_is_known_to_be_good() {
    let world = World::new().await;
    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    // Before the last of what this address may get wrong.
    for number in 0..29 {
        let wrong = format!("{}{number:02}", &NO_PASS[..46]);
        assert!(!App::with(&world.router, &wrong).is_let_in().await);
    }
    let started = code.start().await;
    assert_eq!(started.status, StatusCode::CREATED);
    let pass = started.json()["pass"].as_str().unwrap().to_owned();
    // The code is as wrong as any other now, and not remembered.
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(code.start().await.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(App::with(&world.router, &pass).is_let_in().await);
    world.finish().await;
}

/// It would get no pass for it.
#[tokio::test]
async fn a_code_with_a_body_is_refused_and_not_used_up() {
    let world = World::new().await;
    let code = App::with(&world.router, &new_code(&world.client, world.system).await);
    let chunked = futures_util::stream::iter([Ok::<_, std::io::Error>("{}")]);
    for body in [
        Body::from("{}"),
        Body::from(vec![b' '; 2048]),
        Body::from_stream(chunked),
    ] {
        let mut request = code.request(Method::POST, "/api/move");
        *request.body_mut() = body;
        let reply = send(&world.router, request).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.text().contains("without a body"), "{}", reply.text());
        assert_eq!(world.states().await, ["waiting"]);
    }
    assert_eq!(code.start().await.status, StatusCode::CREATED);
    world.finish().await;
}

/// They are the answer to a session that was stolen, which could have made a code.
#[tokio::test]
async fn ending_the_sessions_ends_codes_and_passes_too() {
    let world = World::new().await;
    let root = add_user(&world.pool, "root", true, &[]).await;
    let of_root = add_system(&world.pool, root, "of-root").await;
    let root = Client::signed_in(&world.router, &world.pool, root).await;
    let other = App::started(&world.router, &root, of_root).await;
    let second = add_system(&world.pool, world.ann, "second").await;
    let app = world.app().await;
    let code = App::with(&world.router, &new_code(&world.client, second).await);
    let path = format!("/api/users/{}/end-sessions", world.ann);
    let end = async || {
        let reply = root.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        (reply.json(), world.log().await.pop().unwrap())
    };

    let (answer, (_, action, detail)) = end().await;
    assert_eq!(answer, json!({ "ended": 1 }));
    let expected = json!({ "ended": 1, "ended_moves": 1 });
    assert_eq!((&*action, detail), ("end_sessions", expected));
    assert!(!app.is_let_in().await);
    assert_eq!(app.finish().await, StatusCode::UNAUTHORIZED);
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    assert!(other.is_let_in().await);
    // Without any, the entry is as it always was.
    let (_, (_, _, detail)) = end().await;
    assert_eq!(detail, json!({ "ended": 0 }));

    // Signing out in one browser is no such answer: copying goes on for hours.
    let client = Client::signed_in(&world.router, &world.pool, world.ann).await;
    let app = App::started(&world.router, &client, world.system).await;
    let reply = client.send(Method::POST, "/api/sign-out", None).await;
    assert!(!reply.status.is_client_error(), "{}", reply.status);
    let reply = client.get("/api/me").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(app.is_let_in().await);
    world.finish().await;
}

/// A page could make a visitor use up what their address may get wrong.
#[tokio::test]
async fn a_browser_is_refused_and_so_is_what_is_not_exactly_one_secret() {
    let world = World::new().await;
    let app = world.app().await;
    for (name, value) in [("origin", common::ORIGIN), ("cookie", "a=b")] {
        let mut request = app.request(Method::GET, "/api/move");
        request.headers_mut().insert(name, value.parse().unwrap());
        let reply = send(&world.router, request).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}");
    }
    let good = format!("Bearer {}", app.secret);
    let basic = good.replace("Bearer", "Basic");
    let refused: [&[&str]; 5] = [&[], &[""], &[&app.secret], &[&good, &good], &[&basic]];
    for headers in refused {
        // Also on a change, which does not have to name an origin here.
        for method in [Method::GET, Method::DELETE] {
            let mut request = app.request(method, "/api/move");
            request.headers_mut().remove(header::AUTHORIZATION);
            for value in headers {
                let value = value.parse().unwrap();
                request.headers_mut().append(header::AUTHORIZATION, value);
            }
            let reply = send(&world.router, request).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
            // Something in between may have taken it away: the pass is as good as before.
            assert_eq!(reply.json(), json!({ "error": "not signed in" }));
        }
    }
    // No body is read on any of these.
    let mut request = app.request(Method::POST, "/api/move/finish");
    *request.body_mut() = Body::from(vec![b' '; 2048]);
    let reply = send(&world.router, request).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(app.is_let_in().await);
    world.finish().await;
}

#[tokio::test]
async fn use_of_a_pass_is_noted_and_keeps_it() {
    let world = World::new().await;
    let app = world.app().await;
    let ago = async || -> f64 {
        sqlx::query_scalar("SELECT extract(epoch FROM now() - used_at)::float8 FROM moves")
            .fetch_one(&world.pool)
            .await
            .unwrap()
    };
    for (seconds, is_noted) in [(30, false), (61, true), (3600, true)] {
        world
            .run(&format!(
                "UPDATE moves SET used_at = now() - interval '{seconds} seconds',
                     started_at = now() - interval '2 days'"
            ))
            .await;
        assert!(app.is_let_in().await);
        assert_eq!(ago().await < 25.0, is_noted, "{seconds}");
    }
    world.finish().await;
}

#[tokio::test]
async fn what_is_old_is_removed() {
    let world = World::new().await;
    let now = Utc::now();
    let app = world.app().await;
    assert_eq!(moves::prune(&world.pool, now).await.unwrap(), 0);
    assert!(app.is_let_in().await);
    // The pass is over, and its move is kept to be seen.
    let later = now + TimeDelta::hours(25);
    assert_eq!(moves::prune(&world.pool, later).await.unwrap(), 0);
    assert_eq!(world.states().await, ["ended"]);
    assert!(!app.is_let_in().await);
    let later = now + TimeDelta::days(30);
    assert_eq!(moves::prune(&world.pool, later).await.unwrap(), 0);
    let later = now + TimeDelta::days(32);
    assert_eq!(moves::prune(&world.pool, later).await.unwrap(), 1);

    new_code(&world.client, world.system).await;
    let later = now + TimeDelta::minutes(9);
    assert_eq!(moves::prune(&world.pool, later).await.unwrap(), 0);
    let later = Utc::now() + TimeDelta::minutes(10);
    assert_eq!(moves::prune(&world.pool, later).await.unwrap(), 1);
    world.finish().await;
}
