//! The files of a project come with a copy too (format 2), and two pieces of a bundle at once.
//! As in `moves_sending.rs` a real `triple-c-move` unpacks and places it, here with its second
//! part. Nobody is offered that yet: see "Whether a service offers it" in
//! `docs/superpowers/specs/2026-12-29-web-move-format-2.md`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::moves::MoveTiming;
use triple_c_web::routes::router;
use triple_c_web::AppState;

mod common;

use common::copying::{accepted, ok, quick, refused, World, MOVE, PIECE};
use common::machine::soon;
use common::moves::{sum, App};
use common::{process_id, wait_for_blocked};

const FIRST: &[u8] = include_bytes!("../../moves/samples-2/good-1.tar.gz");
const SECOND: &[u8] = include_bytes!("../../moves/samples-2/good-2.tar.gz");
/// What both bring into `/workspace`, but for what is in `shop/.git`.
const BROUGHT: [&str; 9] = [
    "READ-ME.txt",
    "docs/keys/.env",
    "docs/nothing",
    "docs/über uns 🍐.md",
    "shop/.git/HEAD",
    "shop/bin/new.sh",
    "shop/latest.sh",
    "shop/price.txt",
    "shop/run.sh",
];

async fn offering() -> World {
    World::of(quick(), true).await
}

async fn begun(world: &World) -> App {
    let app = world.app().await;
    ok(app.plan_files().await);
    app
}

async fn unpacked(world: &World) -> App {
    let app = begun(world).await;
    for (number, bundle) in [(1, FIRST), (2, SECOND)] {
        app.send_bundle(number, bundle, PIECE).await;
        accepted(app.unpack(number).await);
        let shown = app.rest().await;
        assert_eq!(shown["unpacked"], number, "{shown}");
    }
    app
}

async fn placed(world: &World) -> App {
    let app = unpacked(world).await;
    accepted(app.place(2).await);
    let shown = app.rest().await;
    assert!(shown["placed"].is_object(), "{shown}");
    app
}

async fn take_back(world: &World) -> StatusCode {
    let path = world.path(&format!("/{MOVE}/take-back"));
    world.client.send(Method::POST, &path, None).await.status
}

/// What the page is told.
async fn listed(world: &World) -> Value {
    ok(world.client.get(&world.path("")).await)
}

async fn can_go_back(world: &World) -> Value {
    listed(world).await["moves"][0]["can_take_back_again"].clone()
}

fn projects(world: &World) -> Vec<String> {
    let mut found = world.mover.projects();
    found.retain(|path| path == "shop/.git/HEAD" || !path.starts_with("shop/.git/"));
    found
}

/// The folder in `/workspace` where things of the move wait.
fn waiting(world: &World) -> PathBuf {
    world.mover.workspace().join(".triple-c-moves").join(MOVE)
}

async fn look(app: &App, names: &Value) -> common::Reply {
    let body = json!({ "names": names });
    app.send_json(Method::POST, "/api/move/look", body).await
}

#[tokio::test]
async fn files_of_a_project_come_and_are_taken_back() {
    let world = offering().await;
    let app = world.app().await;
    let system = ok(app.send(Method::GET, "/api/move/system").await);
    assert_eq!(system["formats"], json!([1, 2]));
    assert!(system["workspace_free"].as_u64().unwrap() > 0);
    assert_eq!(listed(&world).await["with_files"], true);

    // Before anything is sent: which folders are there already.
    let there = world.mover.workspace().join("shop");
    std::fs::create_dir(&there).unwrap();
    std::fs::write(there.join("mine"), "mine").unwrap();
    let names = json!(["shop", "docs", "über uns 🍐"]);
    assert_eq!(ok(look(&app, &names).await), json!({ "places": [1, 0, 0] }));

    ok(app.plan_files().await);
    app.send_bundle(1, FIRST, 300).await;
    // They wait where they can be renamed to their place.
    let folder = format!("/workspace/.triple-c-moves/{MOVE}/pieces");
    let pieces = world.mover.knobs().pieces.clone();
    assert!(pieces.len() > 5 && pieces.iter().all(|(of, _)| *of == folder));
    accepted(app.unpack(1).await);
    app.rest().await;
    app.send_bundle(2, SECOND, PIECE).await;
    accepted(app.unpack(2).await);
    assert_eq!(app.rest().await["unpacked"], 2);
    assert_eq!(world.mover.projects(), ["shop/mine"]);

    accepted(app.place(2).await);
    let shown = app.rest().await;
    let counts = &shown["placed"]["counts"];
    assert_eq!(counts["folder"], json!({ "placed": 2 }), "{shown}");
    assert_eq!(counts["file"], json!({ "placed": 1 }));
    assert_eq!(counts["conversation"], json!({ "placed": 1 }));
    let items = ok(app.send(Method::GET, "/api/move/items").await);
    let item = |name: &str| {
        let all = items["items"].as_array().unwrap();
        all.iter().find(|item| item["name"] == name).unwrap()
    };
    let shop = item("shop");
    assert_eq!(
        [
            &shop["kind"],
            &shop["to"],
            &shop["links"],
            &shop["repositories"]
        ],
        [
            &json!("folder"),
            &json!("shop-desktop"),
            &json!(1),
            &json!(1)
        ]
    );
    assert_eq!(item("READ-ME.txt")["kind"], "file");
    let placed = world.mover.projects();
    assert!(
        placed.contains(&"shop-desktop/price.txt".into()),
        "{placed:?}"
    );
    assert_eq!(app.finish().await, StatusCode::NO_CONTENT);

    // One of them was worked on. It stays, and only it.
    std::fs::write(world.mover.workspace().join("docs/new"), "new").unwrap();
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert_eq!(world.one("back->'stayed'").await, 1);
    let path = world.path(&format!("/{MOVE}/items"));
    let items = ok(world.client.get(&path).await);
    let docs = items["items"].as_array().unwrap();
    let docs = docs.iter().find(|item| item["name"] == "docs").unwrap();
    assert_eq!(
        [&docs["back"], &docs["back_why"]],
        [&json!("stayed"), &json!("changed")]
    );
    let left = world.mover.projects();
    assert_eq!(
        left,
        [
            "docs/keys/.env",
            "docs/new",
            "docs/nothing",
            "docs/über uns 🍐.md",
            "shop/mine"
        ]
    );

    // Without that it goes too, if somebody asks once more. Then there is nothing to ask for.
    let new = world.mover.workspace().join("docs/new");
    std::fs::rename(new, world.mover.workspace().join("elsewhere")).unwrap();
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("work IS NULL").await;
    assert_eq!(world.one("back->'stayed'").await, 0);
    assert_eq!(world.mover.projects(), ["elsewhere", "shop/mine"]);
    assert_eq!(take_back(&world).await, StatusCode::CONFLICT);

    // Admins read this.
    let log = json!(world.log().await).to_string();
    for name in ["shop", "docs", "READ-ME", "/workspace"] {
        assert!(!log.contains(name), "{name} is in the activity log");
    }
    world.finish().await;
}

/// Whatever an app without files does, and what it hears, but for the times and the word that
/// two pieces are taken, which it does not know.
async fn as_an_older_app(copies_files: bool) -> Vec<(StatusCode, Value)> {
    let world = World::of(quick(), copies_files).await;
    let app = world.app().await;
    let (first, second) = (common::copying::FIRST, common::copying::SECOND);
    let mut heard = vec![
        app.send(Method::GET, "/api/move/system").await,
        app.plan().await,
        app.plan().await,
        app.announce(1, first).await,
        app.piece(1, first, 0, &first[..500]).await,
        // One too far, one that is there, and one that begins in what is there.
        app.piece(1, first, 700, &first[700..800]).await,
        app.piece(1, first, 100, &first[100..300]).await,
        app.piece(1, first, 400, &first[400..600]).await,
        app.unpack(1).await,
        app.piece(1, first, 500, &first[500..]).await,
        app.place(1).await,
        app.unpack(1).await,
    ];
    app.rest().await;
    app.send_bundle(2, second, PIECE).await;
    heard.push(app.unpack(2).await);
    app.rest().await;
    heard.push(app.show().await);
    heard.push(app.place(2).await);
    app.rest().await;
    heard.push(app.show().await);
    heard.push(app.send(Method::GET, "/api/move/items").await);
    heard.push(app.send(Method::DELETE, "/api/move").await);
    let files = world.mover.files();
    assert!(world.mover.projects().is_empty() && !waiting(&world).exists());
    assert_eq!(app.finish().await, StatusCode::NO_CONTENT);
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    let mut heard: Vec<_> = heard
        .into_iter()
        .map(|reply| (reply.status, reply.json()))
        .collect();
    heard.push((StatusCode::OK, json!(files)));
    heard.push((StatusCode::OK, world.one("back").await));
    let mut at_once = 0;
    for (_, said) in &mut heard {
        let Some(said) = said.as_object_mut() else {
            continue;
        };
        for name in ["free", "workspace_free", "until", "system"] {
            said.remove(name);
        }
        if let Some(formats) = said.remove("formats") {
            // It looks for its own.
            assert_eq!(formats[0], 1);
        }
        at_once += usize::from(said.remove("at_once").is_some());
    }
    assert_eq!(at_once > 0, copies_files);
    world.finish().await;
    heard
}

#[tokio::test]
async fn an_older_app_sees_no_difference() {
    let (off, on) = (as_an_older_app(false).await, as_an_older_app(true).await);
    for (off, on) in off.iter().zip(&on) {
        assert_eq!(off, on);
    }
    assert_eq!(off.len(), on.len());
    // What it was refused, so that this compares something.
    let refused = off.iter().filter(|(status, _)| status.is_client_error());
    assert!(refused.count() >= 4, "{off:?}");
}

#[tokio::test]
async fn a_service_that_does_not_offer_files_knows_nothing_of_them() {
    let world = World::of(quick(), false).await;
    let app = world.app().await;
    let system = ok(app.send(Method::GET, "/api/move/system").await);
    assert_eq!(system["formats"], json!([1]));
    assert!(system.get("workspace_free").is_none());
    assert!(listed(&world).await.get("with_files").is_none());
    for reply in [app.plan_files().await, look(&app, &json!(["shop"])).await] {
        refused(&reply, 409, "other_format");
        assert_eq!(reply.json()["formats"], json!([1]));
    }
    ok(app.plan().await);
    let there = ok(app.announce(1, FIRST).await);
    assert!(there.get("at_once").is_none(), "{there}");
    refused(
        &app.ahead(1, FIRST, 500, &FIRST[500..]).await,
        409,
        "wrong_offset",
    );
    // One at a time.
    let (is_there, go_on) = world.mover.hold_piece();
    let sender = app.clone();
    let piece = tokio::spawn(async move { sender.piece(1, FIRST, 0, &FIRST[..500]).await });
    soon(is_there).await.unwrap();
    let second = app.piece(1, FIRST, 0, &FIRST[..500]).await;
    refused(&second, 503, "one_at_a_time");
    go_on.send(()).unwrap();
    ok(piece.await.unwrap());
    world.finish().await;
}

#[tokio::test]
async fn a_copy_that_brings_files_comes_to_its_end_after_they_are_not_offered_any_more() {
    let mut world = offering().await;
    let app = unpacked(&world).await;
    world.stop_working().await;
    accepted(app.place(2).await);
    world.setup.state.copies_files = false;
    world.work();
    let older = App::with(&router(world.setup.state.clone()), &app.secret);
    assert!(older.rest().await["placed"].is_object());
    assert_eq!(projects(&world), BROUGHT);
    let items = ok(older.send(Method::GET, "/api/move/items").await);
    assert_eq!(items["items"].as_array().unwrap().len(), 4);
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert!(world.mover.projects().is_empty());
    world.finish().await;
}

#[tokio::test]
async fn one_that_has_begun_with_files_can_also_begin_anew_when_they_are_not_offered_any_more() {
    let mut world = offering().await;
    let app = begun(&world).await;
    app.send_bundle(1, FIRST, PIECE).await;
    accepted(app.unpack(1).await);
    app.rest().await;
    world.stop_working().await;
    world.setup.state.copies_files = false;
    world.work();
    let router = router(world.setup.state.clone());
    let app = App::with(&router, &app.secret);
    // The same plan once more, as after each break.
    ok(app.plan_files().await);
    assert_eq!(world.one("unpacked").await, 1);
    let system = ok(app.send(Method::GET, "/api/move/system").await);
    assert_eq!(system["formats"], json!([1, 2]));
    ok(look(&app, &json!(["shop"])).await);
    // The system has lost it.
    let own = world.mover.own(MOVE);
    std::fs::rename(&own, world.mover.workspace().join("lost")).unwrap();
    refused(&app.announce(2, SECOND).await, 409, "begin_again");
    ok(app.plan_files().await);
    assert_eq!(world.one("format").await, 2);
    ok(app.announce(1, FIRST).await);
    // But not another one.
    assert_eq!(app.give_up().await, StatusCode::NO_CONTENT);
    world.until("NOT left_over").await;
    world.run("UPDATE moves SET id = gen_random_uuid()").await;
    let next = App::started(&router, &world.client, world.system).await;
    refused(&next.plan_files().await, 409, "other_format");
    world.finish().await;
}

#[tokio::test]
async fn a_plan_says_what_belongs_to_its_format() {
    let world = offering().await;
    let app = world.app().await;
    let good = json!({
        "format": 2, "project": "a", "files": 10, "bytes": 1000, "memory": "beside",
        "workspace_files": 9, "workspace_bytes": 900, "largest": 700,
    });
    let with = |changes: Value| {
        let mut plan = good.clone();
        for (key, value) in changes.as_object().unwrap() {
            plan[key] = value.clone();
        }
        plan
    };
    for bad in [
        json!({ "largest": null }),
        json!({ "workspace_files": null }),
        json!({ "workspace_bytes": null }),
        json!({ "workspace_files": 11 }),
        json!({ "workspace_bytes": 1001 }),
        json!({ "largest": 0 }),
        json!({ "largest": 1u64 << 40 }),
        json!({ "format": 1 }),
        json!({ "more": 1 }),
    ] {
        let reply = app
            .send_json(Method::PUT, "/api/move/plan", with(bad.clone()))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert!(world.mover.knobs().asked.is_empty());
    ok(app
        .send_json(Method::PUT, "/api/move/plan", good.clone())
        .await);
    // No bundle is larger than what the system made room for.
    let reply = app.announce(1, FIRST).await;
    refused(&reply, 413, "too_much");
    assert_eq!(reply.json()["most"], 700);
    // A copy keeps its format.
    let reply = app.plan().await;
    refused(&reply, 409, "other_plan");
    assert_eq!(world.one("format").await, 2);
    ok(app.announce(1, &FIRST[..700]).await);
    ok(app.piece(1, &FIRST[..700], 0, &FIRST[..300]).await);
    let folder = &world.mover.knobs().pieces[0].0.clone();
    assert!(folder.starts_with("/workspace/"), "{folder}");
    world.finish().await;
}

#[tokio::test]
async fn names_are_looked_up_in_small_portions() {
    let world = offering().await;
    let app = world.app().await;
    let many: Vec<String> = (0..200).map(|n| format!("a{n}")).collect();
    let places = ok(look(&app, &json!(many)).await);
    assert_eq!(places["places"].as_array().unwrap().len(), 200);
    let asked = world.mover.knobs().asked.len();
    for bad in [
        json!([]),
        json!(vec!["a"; 201]),
        json!(vec!["é".repeat(200); 21]),
    ] {
        let reply = look(&app, &bad).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    }
    assert_eq!(world.mover.knobs().asked.len(), asked);
    // Only the program knows what a name is.
    for bad in ["../x", "a/b", ".git", ""] {
        let reply = look(&app, &json!(["shop", bad])).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    // A system that says something else.
    for said in [
        r#"{"ok":true,"places":[0]}"#,
        r#"{"ok":true,"places":[0,-1]}"#,
        r#"{"ok":true}"#,
        r#"{"ok":true,"places":["<b>",0]}"#,
    ] {
        world.mover.knobs().says = Some(Box::new(move |_| Some(said.into())));
        let reply = look(&app, &json!(["a", "b"])).await;
        refused(&reply, 502, "unexpected");
    }
    world.finish().await;
}

#[tokio::test]
async fn two_pieces_are_on_their_way_at_once_and_a_third_is_not() {
    let world = offering().await;
    let app = begun(&world).await;
    let there = ok(app.announce(1, FIRST).await);
    assert_eq!(
        (&there["received"], &there["at_once"]),
        (&json!(0), &json!(2))
    );
    let mut under_way = Vec::new();
    for (at, is_ahead) in [(0, false), (600, true)] {
        let (is_there, go_on) = world.mover.hold_piece();
        let sender = app.clone();
        let piece = tokio::spawn(async move {
            let piece = &FIRST[at..at + 600];
            match is_ahead {
                true => sender.ahead(1, FIRST, at, piece).await,
                false => sender.piece(1, FIRST, at, piece).await,
            }
        });
        soon(is_there).await.unwrap();
        under_way.push((piece, go_on));
    }
    let third = app.ahead(1, FIRST, 1200, &FIRST[1200..]).await;
    // Two bodies are all that one copy has room for.
    assert_eq!(third.status, StatusCode::TOO_MANY_REQUESTS);
    // A question waits for both, or it would hear of neither.
    let question = tokio::spawn({
        let app = app.clone();
        async move { app.send(Method::GET, "/api/move/items").await }
    });
    // The second comes first. It does not count before the other is there.
    let (first, go_on_first) = under_way.remove(0);
    let (second, go_on) = under_way.remove(0);
    go_on.send(()).unwrap();
    assert_eq!(ok(second.await.unwrap())["received"], 0);
    assert_eq!(
        world
            .one("json_build_array(received, ahead_from, ahead_to)")
            .await,
        json!([0, 600, 1200])
    );
    assert!(!question.is_finished());
    go_on_first.send(()).unwrap();
    assert_eq!(ok(first.await.unwrap())["received"], 1200);
    assert_eq!(ok(question.await.unwrap())["items"], json!([]));
    ok(app.piece(1, FIRST, 1200, &FIRST[1200..]).await);
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);
    world.finish().await;
}

/// Both are there at the same moment, and what each of them noted has to count.
#[tokio::test]
async fn of_two_that_are_noted_at_once_neither_is_forgotten() {
    for is_ahead_first in [false, true] {
        let world = offering().await;
        let app = begun(&world).await;
        ok(app.announce(1, FIRST).await);
        let mut held = world.setup.pool.begin().await.unwrap();
        let holder = process_id(&mut held).await;
        sqlx::query("SELECT FROM moves FOR UPDATE")
            .execute(&mut *held)
            .await
            .unwrap();
        let mut order = [(0, 600, false), (600, FIRST.len(), true)];
        if is_ahead_first {
            order.reverse();
        }
        let mut under_way = Vec::new();
        for (at, end, is_ahead) in order {
            let sender = app.clone();
            under_way.push(tokio::spawn(async move {
                let piece = &FIRST[at..end];
                match is_ahead {
                    true => sender.ahead(1, FIRST, at, piece).await,
                    false => sender.piece(1, FIRST, at, piece).await,
                }
            }));
            wait_for_blocked(&world.setup.pool, holder, under_way.len() as i64).await;
        }
        held.commit().await.unwrap();
        let mut most = 0;
        for piece in under_way {
            most = most.max(ok(piece.await.unwrap())["received"].as_u64().unwrap());
        }
        assert_eq!(most as usize, FIRST.len());
        accepted(app.unpack(1).await);
        assert_eq!(app.rest().await["unpacked"], 1);
        world.finish().await;
    }
}

/// Numbers that are the same each time.
struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % sides
    }
}

/// An app that has two pieces on their way, as large as it likes, of which some come late,
/// twice or never.
#[tokio::test]
async fn pieces_come_in_any_order_twice_or_never_and_the_bundle_is_whole() {
    let world = offering().await;
    let app = begun(&world).await;
    let mut unpacked = 0;
    for (number, bundle) in [(1, FIRST), (2, SECOND)] {
        for seed in 1..=12 {
            let mut dice = Dice(seed);
            // From the beginning again, as if the system had lost all of it.
            let pieces = waiting(&world).join("pieces");
            for piece in std::fs::read_dir(&pieces).unwrap() {
                let name = piece.unwrap().file_name();
                let to = format!("lost-{seed}-{}", name.to_string_lossy());
                std::fs::rename(pieces.join(&name), world.mover.claude().join(to)).unwrap();
            }
            let mut received = ok(app.announce(number, bundle).await)["received"]
                .as_u64()
                .unwrap() as usize;
            assert_eq!(received, 0);
            while received < bundle.len() {
                let end = |at: usize, dice: &mut Dice| (at + 1 + dice.throw(400)).min(bundle.len());
                let middle = end(received, &mut dice);
                let last = end(middle, &mut dice);
                let mut order = vec![(received, middle, false)];
                if middle < bundle.len() {
                    order.push((middle, last, true));
                }
                match dice.throw(5) {
                    0 => order.reverse(),
                    // Lost on the way.
                    1 => drop(order.remove(0)),
                    2 => drop(order.pop()),
                    // Twice.
                    3 => order.extend(order.clone()),
                    _ => {}
                }
                let sent = order.iter().map(|&(at, end, is_ahead)| {
                    let app = app.clone();
                    async move {
                        match is_ahead {
                            true => app.ahead(number, bundle, at, &bundle[at..end]).await,
                            false => app.piece(number, bundle, at, &bundle[at..end]).await,
                        }
                    }
                });
                // At once, or one after another.
                let replies = match dice.throw(2) {
                    0 => futures_util::future::join_all(sent).await,
                    _ => {
                        let mut replies = Vec::new();
                        for one in sent {
                            replies.push(one.await);
                        }
                        replies
                    }
                };
                let before = received;
                for reply in replies {
                    let text = reply.text().to_owned();
                    let is_fine = [StatusCode::OK, StatusCode::TOO_MANY_REQUESTS]
                        .contains(&reply.status)
                        || [Some("one_at_a_time"), Some("wrong_offset")]
                            .contains(&reply.json()["code"].as_str());
                    assert!(is_fine, "{text}");
                    let now = reply.json()["received"].as_u64().unwrap_or(0) as usize;
                    received = received.max(now);
                }
                assert!(received >= before);
                if dice.throw(4) == 0 {
                    // The app was closed, or did not hear the answer. The system never has less
                    // than the service said.
                    let now = ok(app.announce(number, bundle).await)["received"].clone();
                    assert!(
                        now.as_u64().unwrap() as usize >= received,
                        "{now} {received}"
                    );
                    received = now.as_u64().unwrap() as usize;
                }
            }
        }
        accepted(app.unpack(number).await);
        let shown = app.rest().await;
        unpacked += 1;
        assert_eq!(shown["unpacked"], unpacked, "{shown}");
    }
    world.finish().await;
}

#[tokio::test]
async fn a_gap_that_is_never_filled_holds_nothing_and_ends_nothing() {
    let world = offering().await;
    let app = begun(&world).await;
    ok(app.announce(1, FIRST).await);
    assert_eq!(
        ok(app.ahead(1, FIRST, 500, &FIRST[500..900]).await)["received"],
        0
    );
    // Again, it changes nothing, and is not even passed on.
    ok(app.ahead(1, FIRST, 500, &FIRST[500..900]).await);
    assert_eq!(world.mover.knobs().pieces.len(), 1);
    // Another one is not taken, however long nobody fills the gap.
    for (at, end) in [(900, 1000), (300, 600), (1000, FIRST.len())] {
        let reply = app.ahead(1, FIRST, at, &FIRST[at..end]).await;
        refused(&reply, 409, "wrong_offset");
        assert_eq!(reply.json()["received"], 0);
    }
    assert_eq!(world.mover.knobs().pieces.len(), 1);
    let reply = app.unpack(1).await;
    refused(&reply, 409, "incomplete");
    assert_eq!(reply.json()["received"], 0);
    assert_eq!(world.arrived().await, 0);
    // Smaller ones fill it too, also one that goes over its end.
    assert_eq!(
        ok(app.piece(1, FIRST, 0, &FIRST[..200]).await)["received"],
        200
    );
    assert_eq!(
        ok(app.piece(1, FIRST, 200, &FIRST[200..700]).await)["received"],
        900
    );
    // Only as far ahead as one piece can fill.
    let large = vec![7; 2 * PIECE];
    ok(app.announce(1, &large).await);
    let far = app.ahead(1, &large, PIECE + 1, &large[..10]).await;
    refused(&far, 409, "wrong_offset");
    ok(app.ahead(1, &large, PIECE, &large[..10]).await);
    // Of another bundle in its place nothing is there, and nothing is ahead.
    ok(app.announce(1, FIRST).await);
    assert_eq!(world.one("ahead_from").await, Value::Null);
    ok(app.piece(1, FIRST, 0, &FIRST[..400]).await);
    ok(app.ahead(1, FIRST, 500, &FIRST[500..]).await);
    assert_eq!(world.one("ahead_from").await, 500);
    // And if the system has less than it had, that is gone too, as far as anybody knows.
    let pieces = waiting(&world).join("pieces");
    std::fs::rename(&pieces, world.mover.claude().join("pieces")).unwrap();
    std::fs::create_dir(&pieces).unwrap();
    assert_eq!(ok(app.announce(1, FIRST).await)["received"], 0);
    assert_eq!(world.one("ahead_from").await, Value::Null);
    // Nor does it count for a size that it does not fit in.
    ok(app.ahead(1, FIRST, 500, &FIRST[500..900]).await);
    let smaller = async |size: usize| {
        let about = json!({ "size": size, "sha256": sum(FIRST) });
        let path = "/api/move/bundles/1";
        ok(app.send_json(Method::POST, path, about).await)
    };
    smaller(900).await;
    assert_eq!(world.one("ahead_to").await, 900);
    assert_eq!(smaller(899).await["received"], 0);
    assert_eq!(world.one("ahead_from").await, Value::Null);
    ok(app.announce(1, FIRST).await);
    // What ends with a gap leaves nothing.
    ok(app.ahead(1, FIRST, 500, &FIRST[500..]).await);
    assert_eq!(app.give_up().await, StatusCode::NO_CONTENT);
    world.until("NOT left_over").await;
    assert!(!waiting(&world).exists());
    world.finish().await;
}

#[tokio::test]
async fn after_a_restart_of_the_service_the_piece_that_was_ahead_still_counts() {
    let mut world = offering().await;
    let app = begun(&world).await;
    ok(app.announce(1, FIRST).await);
    ok(app.ahead(1, FIRST, 500, &FIRST[500..]).await);
    // Nothing is left of the service but its database, and the systems that connect again.
    world.stop_working().await;
    let state = AppState {
        hub: world.setup.state.hub.clone(),
        move_timing: quick(),
        copies_files: true,
        ..common::state(world.setup.pool.clone())
    };
    let app = App::with(&router(state.clone()), &app.secret);
    world.setup.state = state;
    world.work();
    let there = ok(app.piece(1, FIRST, 0, &FIRST[..500]).await);
    assert_eq!(there["received"], FIRST.len());
    assert_eq!(world.mover.knobs().pieces.len(), 2);
    accepted(app.unpack(1).await);
    assert_eq!(app.rest().await["unpacked"], 1);

    // The app asks after a break, and only the system knows then.
    ok(app.announce(2, SECOND).await);
    ok(app.ahead(2, SECOND, 300, &SECOND[300..]).await);
    assert_eq!(ok(app.announce(2, SECOND).await)["received"], 0);
    // What was ahead is still there, so another one beside it is not taken.
    let another = app.ahead(2, SECOND, 301, &SECOND[301..]).await;
    assert_eq!(ok(another)["received"], 0);
    refused(
        &app.ahead(2, SECOND, 299, &SECOND[299..]).await,
        409,
        "wrong_offset",
    );
    let there = ok(app.piece(2, SECOND, 0, &SECOND[..300]).await);
    assert_eq!(there["received"], SECOND.len());
    // The front came, and the service ended before it could say so.
    world
        .run("UPDATE moves SET received = 0, ahead_from = 300, ahead_to = bundle_size")
        .await;
    assert_eq!(ok(app.announce(2, SECOND).await)["received"], SECOND.len());
    assert_eq!(world.one("ahead_from").await, Value::Null);
    accepted(app.unpack(2).await);
    assert_eq!(app.rest().await["unpacked"], 2);
    world.finish().await;
}

#[tokio::test]
async fn while_somebody_types_only_one_piece_is_asked_for() {
    let world = offering().await;
    let app = begun(&world).await;
    assert_eq!(ok(app.announce(1, FIRST).await)["at_once"], 2);
    let spec = triple_c_web::agent::ExecSpec {
        cmd: vec!["cat".into()],
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    };
    let client = world.setup.state.hub.agent(world.system).unwrap();
    let mut terminal = client.attach(&spec, 80, 24).await.unwrap();
    terminal.input.send("x".into()).await.unwrap();
    let there = ok(app.piece(1, FIRST, 0, &FIRST[..500]).await);
    assert_eq!(
        (&there["typing"], &there["at_once"]),
        (&json!(true), &json!(1))
    );
    world.finish().await;
}

/// A system that answers this to `state`, with the number of questions so far.
fn says(world: &World, said: impl Fn(u64) -> Value + Send + 'static) -> Arc<AtomicU64> {
    let count = Arc::new(AtomicU64::new(0));
    let asked = count.clone();
    world.mover.knobs().says = Some(Box::new(move |arguments| {
        (arguments[0] == "state" && arguments.len() == 2)
            .then(|| said(asked.fetch_add(1, Ordering::Relaxed)).to_string())
    }));
    count
}

fn state(stage: &str, more: Value) -> Value {
    let mut said = json!({ "ok": true, "state": stage, "free": 1, "workspace_free": 1,
        "unpacked": { "bundles": 2, "files": 16, "bytes": 1300 } });
    for (key, value) in more.as_object().unwrap() {
        said[key] = value.clone();
    }
    said
}

fn asked_for(world: &World, verb: &str) -> usize {
    let knobs = world.mover.knobs();
    let all = knobs.asked.iter().chain(&knobs.begun);
    all.filter(|one| one[0] == verb).count()
}

fn begun_as(world: &World, verb: &str) -> usize {
    let knobs = world.mover.knobs();
    knobs.begun.iter().filter(|one| one[0] == verb).count()
}

fn time_ran_out(at: u64) -> Value {
    json!({ "verb": "place", "error": "failed", "why": "time", "at": at })
}

#[tokio::test]
async fn a_system_that_always_says_that_the_time_ran_out_is_not_asked_for_ever() {
    let world = offering().await;
    let app = unpacked(&world).await;
    world.mover.knobs().cut_off = usize::MAX;
    says(&world, |n| {
        state("placing", json!({ "steps": 3, "failed": time_ran_out(n) }))
    });
    accepted(app.place(2).await);
    let shown = app.rest().await;
    assert_eq!(
        shown["failure"],
        json!({ "work": "place", "error": "failed", "why": "time" })
    );
    assert_eq!(begun_as(&world, "place"), 4);
    world.finish().await;
}

#[tokio::test]
async fn placing_goes_on_by_itself_as_often_as_git_needs_more_time() {
    let world = offering().await;
    let app = unpacked(&world).await;
    world.mover.knobs().cut_off = 9;
    says(&world, |n| {
        state("placing", json!({ "steps": n, "failed": time_ran_out(n) }))
    });
    accepted(app.place(2).await);
    soon(async {
        while begun_as(&world, "place") < 9 {
            let shown = ok(app.show().await);
            // That is no failure for anybody.
            assert_eq!(
                (&shown["work"], &shown["failure"]),
                (&json!("place"), &Value::Null)
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    world.mover.knobs().says = None;
    let shown = app.rest().await;
    assert!(shown["placed"].is_object(), "{shown}");
    assert_eq!(projects(&world), BROUGHT);
    world.finish().await;
}

#[tokio::test]
async fn what_is_cut_off_counts_only_if_it_got_no_further() {
    // The time that it may take to be seen at work passes at once here.
    let timing = MoveTiming {
        grace: Duration::ZERO,
        ..quick()
    };
    let world = World::of(timing, true).await;
    let app = unpacked(&world).await;
    world.mover.knobs().cut_off = usize::MAX;
    // With each question something more is done, for a while.
    says(&world, |n| state("placing", json!({ "steps": n.min(12) })));
    accepted(app.place(2).await);
    let shown = app.rest().await;
    assert_eq!(
        shown["failure"],
        json!({ "work": "place", "error": "cut-off" })
    );
    let begun = begun_as(&world, "place");
    assert!((10..=17).contains(&begun), "{begun}");
    world.finish().await;
}

/// What it says now and then does not count twice.
#[tokio::test]
async fn a_system_that_goes_back_and_forth_gets_no_further() {
    let grace = Duration::ZERO;
    let timing = MoveTiming { grace, ..quick() };
    let world = World::of(timing, true).await;
    let app = unpacked(&world).await;
    world.mover.knobs().cut_off = usize::MAX;
    says(&world, |n| {
        state("placing", json!({ "steps": 9 - 5 * (n % 2) }))
    });
    accepted(app.place(2).await);
    assert_eq!(app.rest().await["failure"]["error"], "cut-off");
    assert_eq!(begun_as(&world, "place"), 4);
    world.finish().await;
}

/// Its owner has to get out of that: while something is placed, nobody can cancel it.
#[tokio::test]
async fn a_system_that_always_says_that_it_got_further_is_not_begun_for_ever() {
    let grace = Duration::ZERO;
    let timing = MoveTiming { grace, ..quick() };
    let world = World::of(timing, true).await;
    let app = unpacked(&world).await;
    let sent = world.path(&format!("/{MOVE}/place"));
    let place = async || world.client.send(Method::POST, &sent, None).await;
    world.mover.knobs().cut_off = usize::MAX;
    // As often as this, whether it says that the time ran out or nothing.
    says(&world, |n| {
        let failed = (n < 100).then(|| time_ran_out(n));
        state("placing", json!({ "steps": n, "failed": failed }))
    });
    accepted(app.place(2).await);
    let shown = app.rest().await;
    assert_eq!(
        shown["failure"],
        json!({ "work": "place", "error": "cut-off" })
    );
    assert_eq!(begun_as(&world, "place"), 200);
    // Whoever asks for it gets as many again.
    assert_eq!(place().await.status, StatusCode::ACCEPTED);
    world.until("failure IS NOT NULL").await;
    assert_eq!(begun_as(&world, "place"), 400);
    says(&world, |n| state("taking-back", json!({ "steps": n })));
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("failure IS NOT NULL").await;
    assert_eq!(
        (begun_as(&world, "take-back"), begun_as(&world, "cancel")),
        (200, 3)
    );
    world.mover.knobs().cut_off = 0;
    world.mover.knobs().says = None;
    world
        .mover
        .change_state(MOVE, json!({ "state": "sending" }));
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    world.finish().await;
}

#[tokio::test]
async fn whoever_waits_sees_that_it_goes_on() {
    let world = offering().await;
    let app = unpacked(&world).await;
    let mine = world.path("");
    let steps = async || {
        let listed = ok(world.client.send(Method::GET, &mine, None).await);
        let shown = ok(app.show().await);
        (
            shown.get("steps").cloned(),
            listed.to_string().contains("\"steps\""),
        )
    };
    assert_eq!(steps().await, (None, false));
    world.mover.knobs().cut_off = usize::MAX;
    says(&world, |n| {
        state("placing", json!({ "steps": n.min(12), "working": true }))
    });
    accepted(app.place(2).await);
    world.until("steps_seen = 12").await;
    assert_eq!(steps().await, (Some(json!(12)), true));
    // It ended, and that it was seen is no reason to count this as nothing.
    world.run("UPDATE moves SET tries = 4").await;
    says(&world, |_| state("placing", json!({ "steps": 12 })));
    world
        .run("UPDATE moves SET begun_at = now() - interval '1 minute'")
        .await;
    world.until("tries = 1 AND steps = 12").await;
    world.mover.knobs().cut_off = 0;
    world.mover.knobs().says = None;
    world
        .run("UPDATE moves SET begun_at = now() - interval '1 minute'")
        .await;
    assert!(app.rest().await["placed"].is_object());
    assert_eq!(steps().await, (None, false));
    world.finish().await;
}

#[tokio::test]
async fn placing_that_cannot_go_on_is_taken_back_and_not_cancelled() {
    let world = offering().await;
    let app = unpacked(&world).await;
    // It had begun, and then our own folder is somebody's link: nothing is done there.
    world.mover.begin_placing(MOVE, 2);
    let away = world.mover.workspace().join("away");
    let own = world.mover.workspace().join(".triple-c-moves");
    std::fs::rename(&own, &away).unwrap();
    std::os::unix::fs::symlink(&away, &own).unwrap();
    world.mover.knobs().asked.clear();
    accepted(app.place(2).await);
    let shown = app.rest().await;
    assert_eq!(
        shown["failure"]["why"], "our own folder is a link",
        "{shown}"
    );
    std::fs::rename(&own, world.mover.workspace().join("link")).unwrap();
    std::fs::rename(&away, &own).unwrap();
    refused(&app.send(Method::DELETE, "/api/move").await, 409, "placing");
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert_eq!(world.one("state").await, "cancelled");
    assert_eq!(world.mover.projects(), ["link"]);
    assert_eq!(begun_as(&world, "take-back"), 1);
    assert_eq!(asked_for(&world, "cancel"), 0);
    world.finish().await;
}

/// Until it is seen at work, the system still says what came of the time before.
#[tokio::test]
async fn the_answer_of_the_first_time_is_not_taken_for_that_of_the_second() {
    let timing = MoveTiming {
        grace: Duration::from_secs(60),
        ..quick()
    };
    let world = World::of(timing, true).await;
    let app = placed(&world).await;
    assert_eq!(app.finish().await, StatusCode::NO_CONTENT);
    let new = world.mover.workspace().join("docs/new");
    std::fs::write(&new, "new").unwrap();
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert_eq!(world.one("back->'stayed'").await, 1);

    std::fs::rename(&new, world.mover.workspace().join("elsewhere")).unwrap();
    world.mover.knobs().cut_off = usize::MAX;
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("tries = 1").await;
    let before = asked_for(&world, "state");
    soon(async {
        while asked_for(&world, "state") < before + 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(world.one("work").await, "take-back");
    // Now it has come to its end.
    world.mover.knobs().cut_off = 0;
    world.mover.run(&["take-back", MOVE]).await;
    world
        .run("UPDATE moves SET begun_at = now() - interval '2 minutes'")
        .await;
    world.until("work IS NULL").await;
    assert_eq!(world.one("back->'stayed'").await, 0);
    world.finish().await;
}

/// Placed but for the last words, so that it counts as half of it.
async fn half_placed(world: &World) {
    placed(world).await;
    world
        .mover
        .change_state(MOVE, json!({ "state": "placing" }));
    world
        .run(
            "UPDATE moves SET placed = NULL,
                 failure = '{\"work\":\"place\",\"error\":\"cut-off\"}'",
        )
        .await;
}

#[tokio::test]
async fn what_stayed_of_a_copy_that_was_only_half_placed_can_be_taken_back_again() {
    let world = offering().await;
    half_placed(&world).await;
    let new = world.mover.workspace().join("docs/new");
    std::fs::write(&new, "new").unwrap();
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert_eq!(world.one("back->'stayed'").await, 1);
    assert_eq!(can_go_back(&world).await, true);
    std::fs::rename(&new, world.mover.workspace().join("elsewhere")).unwrap();
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back->'stayed' = '0'").await;
    assert_eq!(world.mover.projects(), ["elsewhere"]);
    // Now there is nothing more to do.
    assert_eq!(can_go_back(&world).await, Value::Null);
    assert_eq!(take_back(&world).await, StatusCode::CONFLICT);
    world.finish().await;
}

#[tokio::test]
async fn what_was_given_up_of_a_half_placed_copy_can_be_taken_back_again() {
    let grace = Duration::from_secs(2);
    let timing = MoveTiming { grace, ..quick() };
    let world = World::of(timing, true).await;
    half_placed(&world).await;
    let half = json!({ "state": "taking-back", "is_half": true });
    world.mover.change_state(MOVE, half);
    // It never gets anywhere, until it is ended.
    world.mover.knobs().cut_off = 4;
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert_eq!(begun_as(&world, "cancel"), 1);
    assert_eq!(projects(&world), BROUGHT);
    // The conversation too.
    assert_eq!(world.one("back->'stayed'").await, 4);
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back->'stayed' = '0'").await;
    assert!(world.mover.projects().is_empty());
    world.finish().await;
}

/// Else nobody would hear that nothing was done: the answer of the first time is still there.
#[tokio::test]
async fn a_second_time_whose_start_was_lost_is_begun_again() {
    let grace = Duration::from_secs(2);
    let timing = MoveTiming { grace, ..quick() };
    let world = World::of(timing, true).await;
    let app = placed(&world).await;
    assert_eq!(app.finish().await, StatusCode::NO_CONTENT);
    let new = world.mover.workspace().join("docs/new");
    std::fs::write(&new, "new").unwrap();
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    std::fs::rename(&new, world.mover.workspace().join("elsewhere")).unwrap();
    world.mover.knobs().cut_off = 1;
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("work IS NULL").await;
    assert_eq!(world.one("back->'stayed'").await, 0);
    assert_eq!(begun_as(&world, "take-back"), 3);
    world.finish().await;
}

/// What is not in `/workspace` is not looked at again, as in format 1.
#[tokio::test]
async fn a_second_time_with_nothing_to_do_is_over_too() {
    let world = offering().await;
    let app = placed(&world).await;
    assert_eq!(app.finish().await, StatusCode::NO_CONTENT);
    let files = world.mover.files();
    assert_eq!(files.len(), 1);
    std::fs::write(world.mover.claude().join(&files[0]), "changed").unwrap();
    for _ in 0..3 {
        assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
        world.until("work IS NULL").await;
        assert_eq!(world.one("back->'stayed'").await, 1);
        assert_eq!(world.one("failure IS NULL").await, true);
    }
    // Each time once.
    assert_eq!(begun_as(&world, "take-back"), 3);
    world.finish().await;
}

/// The program says so first, and removes its bundles after that.
#[tokio::test]
async fn it_is_over_when_the_program_has_cleared_up_too() {
    let world = offering().await;
    let app = unpacked(&world).await;
    world.mover.knobs().cut_off = usize::MAX;
    let count = says(&world, |n| {
        state("done", json!({ "steps": 4, "working": n < 5 }))
    });
    accepted(app.place(2).await);
    assert!(app.rest().await["placed"].is_object());
    assert_eq!(count.load(Ordering::Relaxed), 6);
    let count = says(&world, |n| {
        state("taken-back", json!({ "steps": 4, "working": n < 5 }))
    });
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert_eq!(count.load(Ordering::Relaxed), 6);
    world.finish().await;
}

/// Three times more, and then it is given up: that leaves everything where people see it.
#[tokio::test]
async fn taking_back_that_fails_again_and_again_is_given_up_in_the_end() {
    let world = offering().await;
    let app = placed(&world).await;
    assert_eq!(app.finish().await, StatusCode::NO_CONTENT);
    // The record is no file, so nothing can be read or noted.
    let record = world.mover.own(MOVE).join("folders");
    std::fs::rename(&record, record.with_extension("away")).unwrap();
    std::fs::create_dir(&record).unwrap();
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert_eq!(
        (begun_as(&world, "take-back"), begun_as(&world, "cancel")),
        (4, 1)
    );
    assert_eq!(world.one("failure IS NULL AND work IS NULL").await, true);
    assert_eq!(projects(&world), BROUGHT);
    // Nothing is in the way of another one.
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    ok(next.plan_files().await);
    world.finish().await;
}

#[tokio::test]
async fn if_even_that_does_not_work_it_is_said_and_asked_for_only_so_often() {
    let timing = MoveTiming {
        grace: Duration::ZERO,
        ..quick()
    };
    let world = World::of(timing, true).await;
    placed(&world).await;
    world.mover.knobs().cut_off = usize::MAX;
    says(&world, |_| state("taking-back", json!({ "steps": 3 })));
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("failure IS NOT NULL").await;
    // The first look saw it further than nothing.
    assert_eq!(
        (begun_as(&world, "take-back"), begun_as(&world, "cancel")),
        (4, 3)
    );
    assert_eq!(
        world.one("failure").await,
        json!({ "work": "take-back", "error": "cut-off" })
    );
    // The owner can ask for it once more.
    world.mover.knobs().cut_off = 0;
    world.mover.knobs().says = None;
    assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
    world.until("back IS NOT NULL").await;
    assert!(world.mover.projects().is_empty());
    world.finish().await;
}

/// Nobody can ask for anything then, and whatever is in the way would keep everybody out.
#[tokio::test]
async fn one_that_nobody_knows_and_that_cannot_be_taken_back_is_given_up() {
    let begin = std::time::Instant::now();
    let grace = Duration::from_secs(2);
    let timing = MoveTiming { grace, ..quick() };
    let mut world = World::of(timing, true).await;
    placed(&world).await;
    world.stop_working().await;
    let half = json!({ "state": "taking-back", "is_half": false });
    world.mover.change_state(MOVE, half);
    let record = world.mover.own(MOVE).join("folders");
    std::fs::rename(&record, record.with_extension("away")).unwrap();
    std::fs::create_dir(&record).unwrap();
    world.run("DELETE FROM moves").await;
    let next = App::started(&world.setup.router, &world.client, world.system).await;
    let mut said = Vec::new();
    soon(async {
        loop {
            let reply = next.plan_files().await;
            if reply.status == StatusCode::OK {
                return;
            }
            said.push(reply.json()["code"].as_str().unwrap().to_owned());
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await;
    assert!(said.contains(&"other_copy_failed".into()), "{said:?}");
    // Not as soon as it failed once: what was in the way may go.
    assert!(begin.elapsed() > grace);
    assert_eq!(asked_for(&world, "cancel"), 1);
    assert_eq!(projects(&world), BROUGHT);
    world.setup.finish().await;
}

/// `cancel` would end that where it is, and leave what could still be removed.
#[tokio::test]
async fn who_begins_another_copy_gives_up_nothing_of_the_one_that_is_being_taken_back() {
    for is_known in [true, false] {
        let mut world = offering().await;
        placed(&world).await;
        world.stop_working().await;
        assert_eq!(take_back(&world).await, StatusCode::ACCEPTED);
        // It had begun, and was cut off.
        let half = json!({ "state": "taking-back", "is_half": false });
        world.mover.change_state(MOVE, half);
        assert_eq!(
            world.mover.run(&["state", MOVE]).await["state"],
            "taking-back"
        );
        world.mover.knobs().asked.clear();
        if !is_known {
            world.run("DELETE FROM moves").await;
        }
        let next = App::started(&world.setup.router, &world.client, world.system).await;
        assert_eq!(refused(&next.plan_files().await, 503, "other_copy"), 5);
        world.work();
        soon(async {
            loop {
                let reply = next.plan_files().await;
                if reply.status == StatusCode::OK {
                    return;
                }
                let code = reply.json()["code"].clone();
                assert!(code == "other_copy" || code == "busy", "{}", reply.text());
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        assert!(
            world.mover.projects().is_empty(),
            "{:?}",
            world.mover.projects()
        );
        world.finish().await;
    }
}

/// The service knows no files any more, but there they are.
#[tokio::test]
async fn one_with_files_that_nobody_knows_is_in_nobodys_way_when_they_are_not_offered() {
    for stage in ["placing", "sending"] {
        let mut world = offering().await;
        unpacked(&world).await;
        if stage == "placing" {
            world.mover.begin_placing(MOVE, 2);
        }
        world.stop_working().await;
        world.run("DELETE FROM moves").await;
        world.setup.state.copies_files = false;
        world.work();
        let router = router(world.setup.state.clone());
        let next = App::started(&router, &world.client, world.system).await;
        let mut said = Vec::new();
        soon(async {
            loop {
                let reply = next.plan().await;
                if reply.status == StatusCode::OK {
                    return;
                }
                said.push(reply.json()["code"].as_str().unwrap().to_owned());
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        said.dedup();
        assert!(!said.contains(&"other_format".into()), "{said:?}");
        assert_eq!(said.contains(&"other_copy".into()), stage == "placing");
        // What had begun to be placed comes to its end. Of the other nothing is left.
        assert_eq!(projects(&world).is_empty(), stage == "sending");
        assert!(!waiting(&world).join("pieces").exists());
        world.setup.finish().await;
    }
}

/// `cancel` would give up what is still being taken back. If nobody knows whether it is, that
/// can wait.
#[tokio::test]
async fn nothing_is_cancelled_before_the_system_has_said_how_it_is() {
    let mut world = offering().await;
    placed(&world).await;
    world.stop_working().await;
    let half = json!({ "state": "taking-back", "is_half": false });
    world.mover.change_state(MOVE, half);
    world
        .run(
            "UPDATE moves SET state = 'ended', ended_at = now(), pass_hash = NULL, work = NULL,
                 is_placing = false, placed = NULL, left_over = true",
        )
        .await;
    let asked = Arc::new(AtomicU64::new(0));
    let count = asked.clone();
    world.mover.knobs().says = Some(Box::new(move |arguments| {
        let is_first = arguments[0] == "state" && count.fetch_add(1, Ordering::Relaxed) < 3;
        is_first.then(|| "nothing sensible".into())
    }));
    world.work();
    world.until("back IS NOT NULL").await;
    assert!(asked.load(Ordering::Relaxed) > 3);
    assert_eq!(asked_for(&world, "cancel"), 0);
    assert_eq!(world.one("back->'stayed'").await, 0);
    assert!(world.mover.projects().is_empty());
    world.finish().await;
}

#[tokio::test]
async fn what_an_older_database_took_for_ended_is_taken_back_to_its_end() {
    let mut world = offering().await;
    placed(&world).await;
    world.stop_working().await;
    let half = json!({ "state": "taking-back", "is_half": false });
    world.mover.change_state(MOVE, half);
    world
        .run(
            "UPDATE moves SET state = 'ended', ended_at = now(), pass_hash = NULL, work = NULL,
                 is_placing = false, placed = NULL, left_over = true",
        )
        .await;
    world.work();
    world.until("back IS NOT NULL AND NOT left_over").await;
    assert_eq!(world.one("back->'stayed'").await, 0);
    assert!(world.mover.projects().is_empty());
    world.finish().await;
}

#[tokio::test]
async fn a_full_disk_is_named_if_there_are_two() {
    let world = offering().await;
    let app = begun(&world).await;
    app.send_bundle(1, FIRST, PIECE).await;
    world.mover.knobs().cut_off = usize::MAX;
    let failed = json!({ "verb": "unpack", "error": "no-room", "disk": "workspace", "at": 7.5,
        "needed": 9, "free": 1, "bundle": 1 });
    says(&world, move |n| {
        let mut said = state("sending", json!({}));
        said["unpacked"]["bundles"] = 0.into();
        if n > 0 {
            said["failed"] = failed.clone();
        }
        said
    });
    accepted(app.unpack(1).await);
    let shown = app.rest().await;
    assert_eq!(
        shown["failure"],
        json!({ "work": "unpack", "error": "no-room", "disk": "workspace", "needed": 9, "free": 1 })
    );
    // And of a piece, where only the usual reason can be asked for.
    ok(app.announce(1, &[FIRST, FIRST].concat()).await);
    world.mover.knobs().is_full = true;
    world.mover.knobs().says = Some(Box::new(|_| {
        Some(json!({ "ok": true, "free": 1u64 << 40, "workspace_free": 5 }).to_string())
    }));
    let both = [FIRST, FIRST].concat();
    let reply = app.piece(1, &both, 0, &both[..100]).await;
    refused(&reply, 507, "no_room");
    assert_eq!(
        [&reply.json()["disk"], &reply.json()["free"]],
        [&json!("workspace"), &json!(5)]
    );
    world.finish().await;
}
