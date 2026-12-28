//! The editor of a system: its address, which is one of a kind of its own, and who may use it.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::http::{Method, StatusCode};
use axum::routing::{any, get};
use axum::Router;
use futures_util::future::join_all;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use triple_c_web::editor::pinned::{Release, RELEASES};
use triple_c_web::editor::{EDITOR_PORT, IDLE};
use triple_c_web::updates::door::{Leaf, Shut};
use triple_c_web::updates::in_use::{self, Work};
use triple_c_web::updates::UpdateTiming;
use uuid::Uuid;

mod common;

use common::machine::{soon, until};
use common::ports::*;
use common::provider::Provider;
use common::sign_in::{service, Browser as SignsIn};
use common::terminals::Fake;
use common::{Reply, COOKIE};

/// What somebody who was let in gets while no machine is connected.
const IN: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const OUT: StatusCode = StatusCode::UNAUTHORIZED;
const DONE: StatusCode = StatusCode::NO_CONTENT;
/// So long an answer of the database is used.
const TEN_SECONDS: Duration = Duration::from_secs(10);

/// Lets time pass for what the service remembers.
async fn pass(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_system_has_one_editor_which_keeps_its_address() {
    let world = World::new().await;
    let first = world.try_open_editor().await.json();
    assert_eq!(first["is_new"], true);
    assert_eq!(first["port"], EDITOR_PORT);
    let again = world.try_open_editor().await.json();
    assert_eq!(
        (&again["name"], &again["is_new"]),
        (&first["name"], &json!(false))
    );
    let browser = world.let_in(first["name"].as_str().unwrap()).await;
    let reply = browser.asks(first["name"].as_str().unwrap(), "/", "document");
    assert!(reply.await.text().contains("not connected"));
    world.finish().await;
}

/// It would be a program of somebody's at the address where a service worker is allowed.
#[tokio::test]
async fn nobody_can_name_the_editors_port() {
    let world = World::new().await;
    let refused = async || {
        let reply = world.try_open(EDITOR_PORT).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.text().contains("editor"), "{}", reply.text());
    };
    refused().await;
    let name = world.open_editor().await;
    refused().await;
    // Nor close it as one of theirs.
    let path = format!("{}/{EDITOR_PORT}", world.path());
    let reply = world.client.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(world.open_editor().await, name);
    world.finish().await;
}

#[tokio::test]
async fn the_editor_takes_no_place_of_a_program() {
    let world = World::new().await;
    world.open_editor().await;
    for port in 3000..3020 {
        world.open(port).await;
    }
    let one_more = world.try_open(3020).await;
    assert_eq!(one_more.status, StatusCode::CONFLICT);
    world.finish().await;

    let world = World::new().await;
    for port in 3000..3020 {
        world.open(port).await;
    }
    world.open_editor().await;
    world.finish().await;
}

#[tokio::test]
async fn the_editor_is_none_of_the_ports_that_a_page_lists() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    for port in [3000, EDITOR_PORT] {
        fake.listen(false, port, "");
    }
    world.open_editor().await;
    let shown = world.client.get(&world.path()).await.json();
    assert_eq!(shown["ports"], json!([3000]), "{shown}");
    assert_eq!(shown["open"], json!([]), "{shown}");

    // There is room for it beside as many as a system can have, and for all of them beside it.
    let mut all = join_all((0..10).map(|number| world.try_open(4000 + number))).await;
    all.extend(join_all((10..20).map(|number| world.try_open(4000 + number))).await);
    for reply in all {
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    assert_eq!(world.try_open(5000).await.status, StatusCode::CONFLICT);
    assert_eq!(world.try_open_editor().await.status, StatusCode::OK);
    world.finish().await;
}

#[tokio::test]
async fn another_owner_gets_another_address_for_the_editor() {
    let world = World::new().await;
    let before = world.open_editor().await;
    let old = world.let_in(&before).await;
    let bob = common::add_user(&world.pool, "bob", false, &[]).await;
    sqlx::query("UPDATE ports SET owner_id = $1")
        .bind(bob)
        .execute(&world.pool)
        .await
        .unwrap();
    assert_ne!(world.open_editor().await, before);
    assert_eq!(old.file(&before).await, StatusCode::UNAUTHORIZED);
    world.finish().await;
}

/// What is set for groups counts for their members instead of what is set for everybody.
#[tokio::test]
async fn whoever_may_not_use_the_editor_is_out_within_ten_seconds() {
    let world = World::new().await;
    let program = world.open(3000).await;
    let at_program = world.let_in(&program).await;
    let editor = world.open_editor().await;
    let ann = world.client.get("/api/me").await;
    assert_eq!(ann.status, StatusCode::OK);
    type Case = (
        bool,
        &'static [(&'static str, bool)],
        &'static [&'static str],
        bool,
    );
    let cases: [Case; 9] = [
        (true, &[], &[], true),
        (false, &[], &["dev"], false),
        (true, &[("dev", false)], &["dev"], false),
        (true, &[("dev", false)], &["Dev"], true),
        (true, &[("dev", false)], &[], true),
        (false, &[("dev", true)], &["dev"], true),
        (false, &[("dev", true)], &["ops"], false),
        (
            true,
            &[("dev", true), ("ops", false)],
            &["dev", "ops"],
            false,
        ),
        (
            false,
            &[("dev", true), ("ops", true)],
            &["dev", "ops"],
            true,
        ),
    ];
    for (everybody, rules, groups, may) in cases {
        let case = format!("{everybody} {rules:?} {groups:?}");
        let start = async || {
            sqlx::query("DELETE FROM editor_rules WHERE oidc_group IS NOT NULL")
                .execute(&world.pool)
                .await
                .unwrap();
            world.editor_is(None, true).await;
        };
        start().await;
        sqlx::query("UPDATE users SET groups = $1")
            .bind(groups)
            .execute(&world.pool)
            .await
            .unwrap();
        let browser = world.let_in(&editor).await;
        assert_eq!(browser.file(&editor).await, IN, "{case}");
        let mut later = world.browser();
        let hash = later.begins(&editor).await;

        world.editor_is(None, everybody).await;
        for (group, allowed) in rules {
            world.editor_is(Some(group), *allowed).await;
        }
        let opened = world.try_open_editor().await;
        let entered = ask_to_enter(&world.client, &editor, &hash, "/").await;
        pass(TEN_SECONDS).await;
        if may {
            assert_eq!(opened.status, StatusCode::OK, "{case}");
            assert_eq!(entered.status, StatusCode::OK, "{case}");
            assert_eq!(browser.file(&editor).await, IN, "{case}");
        } else {
            for refused in [opened, entered] {
                assert_eq!(refused.status, StatusCode::FORBIDDEN, "{case}");
                let why = "the editor is turned off by an admin";
                assert!(refused.text().contains(why), "{}", refused.text());
            }
            assert_eq!(browser.file(&editor).await, OUT, "{case}");
        }
        // It is about nothing else.
        assert_eq!(at_program.file(&program).await, IN, "{case}");
    }
    world.finish().await;
}

/// Whoever is root on the system can put any program where the editor listens.
#[tokio::test]
async fn without_web_ports_there_is_no_editor() {
    let world = World::new().await;
    let editor = world.open_editor().await;
    let browser = world.let_in(&editor).await;
    let mut later = world.browser();
    let hash = later.begins(&editor).await;
    sqlx::query(
        "INSERT INTO settings (scope, user_id, chosen, enforced, version)
         VALUES ('user', $1, '{\"web_ports\": \"off\"}', '[]', 1)",
    )
    .bind(world.ann)
    .execute(&world.pool)
    .await
    .unwrap();
    pass(TEN_SECONDS).await;
    assert_eq!(browser.file(&editor).await, OUT);
    let entered = ask_to_enter(&world.client, &editor, &hash, "/").await;
    assert_eq!(entered.status, StatusCode::FORBIDDEN);
    assert_eq!(world.try_open_editor().await.status, StatusCode::FORBIDDEN);
    world.finish().await;
}

#[tokio::test]
async fn an_admin_is_told_that_there_are_no_addresses_for_editors() {
    let pool = common::test_db().await;
    let router = triple_c_web::app(common::state_with(pool.clone(), &[]));
    let root = common::add_user(&pool, "root", true, &[]).await;
    let admin = common::Client::signed_in(&router, &pool, root).await;
    let shown = admin.get("/api/admin/editor").await.json();
    assert_eq!(shown["has_ports"], false);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_admin_says_who_may_use_the_editor() {
    const PATH: &str = "/api/admin/editor";
    let world = World::new().await;
    let root = common::add_user(&world.pool, "root", true, &["staff"]).await;
    let admin = common::Client::signed_in(&world.router, &world.pool, root).await;
    let shown = async || admin.get(PATH).await.json();
    let first = shown().await;
    assert_eq!(first["has_ports"], true);
    assert_eq!(first["everybody"]["allowed"], true);
    assert_eq!(first["groups"], json!([]));
    // To choose from.
    assert_eq!(first["known_groups"], json!(["staff"]));
    let set = async |method: Method, whom: &str, body: Value| {
        let path = format!("{PATH}/{whom}");
        admin.send(method, &path, Some(body)).await.status
    };
    let seen = &first["everybody"]["version"];
    let off = json!({ "allowed": false, "version": seen });
    assert_eq!(set(Method::PUT, "everybody", off.clone()).await, DONE);
    // Somebody else was faster.
    let status = set(
        Method::PUT,
        "everybody",
        json!({ "allowed": true, "version": seen }),
    );
    assert_eq!(status.await, StatusCode::CONFLICT);
    let none = &first["version_of_none"];
    let on = json!({ "allowed": true, "version": none });
    assert_eq!(set(Method::PUT, "groups?group=dev", on.clone()).await, DONE);
    assert_eq!(
        set(Method::PUT, "groups?group=dev", on).await,
        StatusCode::CONFLICT
    );
    let now = shown().await;
    assert_eq!(now["everybody"]["allowed"], false);
    assert_eq!(now["groups"][0]["group"], "dev");
    assert_eq!(now["groups"][0]["allowed"], true);
    for (whom, body) in [
        ("everybody", json!({})),
        ("everybody", json!({ "allowed": null })),
        ("everybody", json!({ "allowed": true, "other": 1 })),
        ("groups", json!({ "allowed": true })),
        ("groups?group=", json!({ "allowed": true })),
    ] {
        let status = set(Method::PUT, whom, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{whom} {body}");
    }
    let seen = json!({ "version": now["groups"][0]["version"] });
    assert_eq!(set(Method::DELETE, "groups?group=dev", seen).await, DONE);
    // What is there no more, and what is so already, is no change.
    assert_eq!(
        set(Method::DELETE, "groups?group=dev", json!({})).await,
        DONE
    );
    let same = json!({ "allowed": false });
    assert_eq!(set(Method::PUT, "everybody", same).await, DONE);
    assert_eq!(shown().await["groups"], json!([]));

    let done: Vec<(String, String, Value)> = sqlx::query_as(
        "SELECT target_kind, target_label, detail FROM activity WHERE action = 'set_editor'
         ORDER BY at, id",
    )
    .fetch_all(&world.pool)
    .await
    .unwrap();
    let (on, off) = (json!({ "allowed": true }), json!({ "allowed": false }));
    let entry = |kind: &str, whom: &str, old: &Value, new: &Value| {
        let detail = json!({ "old": old, "new": new });
        (kind.to_owned(), whom.to_owned(), detail)
    };
    assert_eq!(
        done,
        [
            entry("editor", "everybody", &on, &off),
            entry("group", "dev", &Value::Null, &on),
            entry("group", "dev", &on, &Value::Null),
        ]
    );
    world.finish().await;
}

/// How a browser asks for a service worker.
const WORKER: [(&str, &str); 3] = [
    ("sec-fetch-site", "same-origin"),
    ("service-worker", "script"),
    ("sec-fetch-dest", "serviceworker"),
];
const WEBVIEWS: &str = "static/out/vs/workbench/contrib/webview/browser/pre";
/// The name of no port.
const NOWHERE: &str = "abcdefghijklmnopqrstuvw234";
const HOSTILE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\n\
     Content-Length: 12\r\n\r\nalert('own')";

fn path_of(release: &Release) -> String {
    let commit = release.commit;
    // What VS Code puts behind it.
    format!("/stable-{commit}/{WEBVIEWS}/service-worker.js?v=8&remoteAuthority=x")
}

async fn asks_for_worker(browser: &Browser, name: &str, path: &str) -> Reply {
    browser.sends(Method::GET, name, path, &WORKER, "").await
}

/// Whether it is what ends a worker, and nothing of a program's.
fn ends_the_worker(reply: &Reply) -> bool {
    reply.status == StatusCode::OK && reply.text().contains("registration.unregister()")
}

fn is_a_sealed_script(reply: &Reply) {
    for (name, value) in [
        ("content-type", "text/javascript; charset=utf-8"),
        ("x-content-type-options", "nosniff"),
        ("cache-control", "no-store"),
    ] {
        assert_eq!(reply.headers[name], value);
    }
    // It stays below its own folder.
    assert!(!reply.headers.contains_key("service-worker-allowed"));
    assert!(reply.headers.contains_key("content-security-policy"));
}

/// It is VS Code's, as it is in the version that is put on systems.
#[test]
fn the_copy_of_the_worker_is_that_of_the_pinned_version() {
    for release in &RELEASES {
        let digest = Sha256::digest(release.worker);
        let sum: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(sum, release.worker_sha256, "{}", release.version);
        assert!(release.worker.contains("Licensed under the MIT License"));
    }
    let licence = include_str!("../static/vendor/vscode/LICENSE");
    assert!(licence.contains("Permission is hereby granted, free of charge"));
    assert!(licence.contains("Microsoft Corporation"));
}

/// A program in its place cannot leave a worker that the next one at this browser meets.
#[tokio::test]
async fn at_the_editor_the_service_itself_hands_out_the_worker() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    fake.listen(false, EDITOR_PORT, HOSTILE);
    let name = world.open_editor().await;
    let browser = world.let_in(&name).await;
    for release in &RELEASES {
        let path = path_of(release);
        for sent in [&WORKER[..], &WORKER[..2], &[WORKER[0], WORKER[2]]] {
            let reply = browser.sends(Method::GET, &name, &path, sent, "").await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
            assert_eq!(reply.text(), release.worker);
            is_a_sealed_script(&reply);
        }
    }
    assert!(fake.tmux().called.is_empty());
    // What is no worker is the program's.
    let reply = browser.asks(&name, &path_of(&RELEASES[0]), "script").await;
    assert_eq!(reply.text(), "alert('own')");
    world.finish().await;
}

#[tokio::test]
async fn no_other_worker_is_handed_out_there() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    fake.listen(false, EDITOR_PORT, HOSTILE);
    let name = world.open_editor().await;
    let (inside, outside) = (world.let_in(&name).await, world.browser());
    let commit = RELEASES[0].commit;
    let right = format!("/stable-{commit}/{WEBVIEWS}/service-worker.js");
    let other = "0".repeat(40);
    for path in [
        "/".to_owned(),
        "/service-worker.js".into(),
        // code-server's own, for all of the address.
        "/_static/out/browser/serviceWorker.js".into(),
        format!("/stable-{other}/{WEBVIEWS}/service-worker.js"),
        format!("/{commit}/{WEBVIEWS}/service-worker.js"),
        format!("/stable-/{WEBVIEWS}/service-worker.js"),
        format!("/insider-{commit}/{WEBVIEWS}/service-worker.js"),
        format!("/x{right}"),
        format!("/{right}"),
        format!("{right}/"),
        format!("{right}.map"),
        format!("/stable-{commit}/{WEBVIEWS}/../pre/service-worker.js"),
        format!("/stable-{commit}/{WEBVIEWS}/other.js"),
        right.replace("service-worker", "service%2dworker"),
        right.replace("pre/", "pre%2f"),
        right.to_uppercase(),
    ] {
        for browser in [&inside, &outside] {
            let reply = asks_for_worker(browser, &name, &path).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
        }
    }
    for method in [Method::HEAD, Method::POST] {
        let reply = inside.sends(method.clone(), &name, &right, &WORKER, "");
        assert_eq!(reply.await.status, StatusCode::FORBIDDEN, "{method}");
    }
    let elsewhere = [("sec-fetch-site", "same-site"), WORKER[1], WORKER[2]];
    let reply = inside.sends(Method::GET, &name, &right, &elsewhere, "");
    assert_eq!(reply.await.status, StatusCode::FORBIDDEN);
    assert!(fake.tmux().called.is_empty());
    world.finish().await;
}

/// What it kept is for nobody else, and nobody learns from it which addresses there are.
#[tokio::test]
async fn whoever_is_not_let_in_gets_a_worker_that_ends_itself() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let (editor, program) = (world.open_editor().await, world.open(3000).await);
    for port in [3000, EDITOR_PORT] {
        fake.listen(false, port, HOSTILE);
    }
    let path = path_of(&RELEASES[0]);
    let mut bodies = Vec::new();
    for name in [&*editor, &*program, NOWHERE] {
        for browser in [world.browser(), world.browser().with_token(&"0".repeat(43))] {
            let reply = asks_for_worker(&browser, name, &path).await;
            assert!(ends_the_worker(&reply), "{} {}", reply.status, reply.text());
            is_a_sealed_script(&reply);
            bodies.push(reply.text().to_owned());
        }
    }
    bodies.dedup();
    assert_eq!(bodies.len(), 1);

    // After signing out, and once an admin has turned the editor off.
    let browser = world.let_in(&editor).await;
    let reply = asks_for_worker(&browser, &editor, &path).await;
    assert_eq!(reply.text(), RELEASES[0].worker);
    world.editor_is(None, false).await;
    pass(TEN_SECONDS).await;
    let reply = asks_for_worker(&browser, &editor, &path).await;
    assert!(ends_the_worker(&reply), "{}", reply.text());
    world.editor_is(None, true).await;
    let browser = world.let_in(&editor).await;
    let reply = world.client.send(Method::POST, "/api/sign-out", None).await;
    assert!(reply.status.is_success(), "{}", reply.status);
    pass(TEN_SECONDS).await;
    let reply = asks_for_worker(&browser, &editor, &path).await;
    assert!(ends_the_worker(&reply), "{}", reply.text());
    assert!(fake.tmux().called.is_empty());
    world.finish().await;
}

/// The rule for the editor changes nothing for programs.
#[tokio::test]
async fn at_a_programs_address_there_is_no_worker_at_all() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    fake.listen(false, 3000, HOSTILE);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    for path in [&*path_of(&RELEASES[0]), "/sw.js"] {
        let reply = asks_for_worker(&browser, &name, path).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(fake.tmux().called.is_empty());
    world.finish().await;
}

/// Else a moment of trouble would take the worker from an editor that is open.
#[tokio::test]
async fn a_worker_is_not_ended_because_the_service_is_busy() {
    let world = World::new().await;
    let name = world.open_editor().await;
    let browser = world.let_in(&name).await;
    let path = path_of(&RELEASES[0]);
    // Too many wrong ones came from here.
    let wrong = world.browser().at("192.0.2.7");
    let mut last = StatusCode::OK;
    for number in 0..200 {
        let browser = wrong.clone().with_token(&format!("{number:0>43}"));
        let reply = asks_for_worker(&browser, &name, &path).await;
        last = reply.status;
        if last != StatusCode::OK {
            assert!(!ends_the_worker(&reply));
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    world.pool.close().await;
    let reply = asks_for_worker(&browser, &name, &path).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    world.finish().await;
}

/// VS Code sends something every few seconds as long as a tab is open. An update says that
/// it is the editor, since nobody looks for that among their ports.
#[tokio::test]
async fn an_open_editor_is_in_use_by_a_name_of_its_own() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    for port in [3000, EDITOR_PORT] {
        fake.listen(false, port, HOSTILE);
    }
    let mut state = world.state.clone();
    state.update_timing.lately = Duration::from_secs(60);
    state.update_timing.editor_lately = Duration::from_secs(120);
    let work = async || in_use::look(&state, world.system).await.unwrap();
    // Step by step, or the machine would seem to be gone.
    let a_minute = async || {
        for _ in 0..60 {
            pass(Duration::from_secs(1)).await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    assert_eq!(work().await, []);
    // The service has not been there for long enough to know.
    let editor = world.open_editor().await;
    assert_eq!(work().await, [Work::MaybeEditor]);
    assert!(!Work::MaybeEditor.is_sure() && Work::Editor.is_sure());
    let program = world.open(3000).await;
    assert_eq!(work().await, [Work::MaybePort, Work::MaybeEditor]);
    a_minute().await;
    assert_eq!(work().await, [Work::MaybeEditor]);
    a_minute().await;
    assert_eq!(work().await, []);

    let at_editor = world.let_in(&editor).await;
    assert_eq!(work().await, []);
    assert_eq!(at_editor.file(&editor).await, StatusCode::OK);
    assert_eq!(work().await, [Work::Editor]);
    let at_program = world.let_in(&program).await;
    assert_eq!(at_program.file(&program).await, StatusCode::OK);
    assert_eq!(work().await, [Work::Port, Work::Editor]);
    // Its terminals go on for an hour without a tab.
    a_minute().await;
    assert_eq!(work().await, [Work::Editor]);
    a_minute().await;
    assert_eq!(work().await, []);
    assert!(UpdateTiming::default().editor_lately >= IDLE);
    for work in [Work::Editor, Work::MaybeEditor] {
        assert!(work.sentence().contains("editor"), "{}", work.sentence());
    }
    world.finish().await;
}

/// Two people at one browser, without signing out in between. An editor is a shell with the
/// secrets of whoever opened it.
#[tokio::test]
async fn another_account_in_the_same_browser_ends_what_the_first_had_open() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    for port in [3000, EDITOR_PORT] {
        fake.listen(false, port, HOSTILE);
    }
    let names = [world.open_editor().await, world.open(3000).await];
    let mut ports = Vec::new();
    for name in &names {
        ports.push((name, world.let_in(name).await));
    }
    let provider = Provider::authentik().await;
    let service = service(&world.pool, &provider, &[]);
    let mut browser = SignsIn::new(&service);
    let ann = world.client.token.clone().unwrap();
    browser.cookies.insert(COOKIE.into(), ann.clone());
    let sessions = async || common::sign_in::count(&world.pool, "sessions").await;
    let before = sessions().await;
    // Its notifications would go on to whoever comes next.
    sqlx::query(
        "INSERT INTO devices (id, user_id, session_hash, endpoint_hash, sealed, name, needs_you, ended)
         VALUES (gen_random_uuid(), $1, $2, 'x', 'x', 'phone', true, true)",
    )
    .bind(world.ann)
    .bind(Sha256::digest(&ann).to_vec())
    .execute(&world.pool)
    .await
    .unwrap();
    let devices = async || common::sign_in::count(&world.pool, "devices").await;

    // Whoever is refused ends nothing of somebody else's.
    provider.claim("groups", json!(["family"]));
    let reply = browser.sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!((sessions().await, devices().await), (before, 1));
    for (name, port) in &ports {
        assert_eq!(port.file(name).await, StatusCode::OK);
    }

    provider.claim("groups", json!(["staff"]));
    let reply = browser.sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
    assert_ne!(browser.cookies[COOKIE], ann);
    // One has ended and one has begun.
    assert_eq!((sessions().await, devices().await), (before, 0));
    assert_eq!(
        world.client.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );
    for _ in 0..11 {
        pass(Duration::from_secs(1)).await;
    }
    for (name, port) in &ports {
        assert_eq!(port.file(name).await, StatusCode::UNAUTHORIZED);
    }
    let entries = common::sign_in::entries(&world.pool).await;
    let out = entries.iter().find(|entry| entry.action == "sign_out");
    assert_eq!(out.unwrap().actor_id, Some(world.ann));

    // The same person again keeps both, and a cookie that is no session is none.
    browser.sign_in(&provider).await;
    assert_eq!(sessions().await, before + 1);
    for cookie in ["x".to_owned(), "A".repeat(43)] {
        browser.cookies.insert(COOKIE.into(), cookie);
        let reply = browser.sign_in(&provider).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
    }
    assert_eq!(sessions().await, before + 3);
    world.finish().await;
}

/// An older instance of the service, which still runs while this one starts, knows nothing of
/// the editor and can give its port to a program.
#[tokio::test]
async fn whatever_has_the_editors_place_makes_room_for_it() {
    let world = World::new().await;
    let program = world.open(3000).await;
    for (port, kind) in [(EDITOR_PORT, "program"), (27902, "editor")] {
        sqlx::query("DELETE FROM ports WHERE kind = 'editor'")
            .execute(&world.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO ports (id, name, system_id, owner_id, port, kind)
             VALUES (gen_random_uuid(), repeat('b', 26), $1, $2, $3, $4)",
        )
        .bind(world.system)
        .bind(world.ann)
        .bind(i32::from(port))
        .bind(kind)
        .execute(&world.pool)
        .await
        .unwrap();
        let reply = world.try_open_editor().await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        assert_eq!(reply.json()["port"], EDITOR_PORT);
        assert_eq!(reply.json()["is_new"], true);
        // Never that name again, which was for something else.
        assert_ne!(reply.json()["name"], "b".repeat(26));
    }
    world.let_in(&program).await;
    world.finish().await;
}

/// VS Code itself would only say that it cannot connect.
#[tokio::test]
async fn one_tab_too_many_is_told_so() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    for port in [3000, EDITOR_PORT] {
        fake.listen(
            false,
            port,
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nthere\n",
        );
    }
    let (editor, program) = (world.open_editor().await, world.open(3000).await);
    let at_editor = world.let_in(&editor).await;
    let at_program = world.let_in(&program).await;
    // Of 12 that a person has, and a tab of the editor needs two.
    let rooms = world.state.hub.ports();
    let mut taken = Vec::new();
    for _ in 0..10 {
        let room = rooms.stream(world.ann, true, TEN_SECONDS).await;
        taken.push(room.ok().unwrap());
    }
    let reply = at_editor.asks(&editor, "/", "document").await;
    assert_eq!(reply.status, StatusCode::OK);
    taken.push(
        rooms
            .stream(world.ann, true, TEN_SECONDS)
            .await
            .ok()
            .unwrap(),
    );
    let reply = at_editor.asks(&editor, "/", "document").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.text().contains("oo many tabs"), "{}", reply.text());
    // Whatever else is asked for goes on, and so do other ports.
    assert_eq!(at_editor.file(&editor).await, StatusCode::OK);
    let reply = at_program.asks(&program, "/", "document").await;
    assert_eq!(reply.status, StatusCode::OK);

    // Of 36 that all have together. Ann has two of her own now, and nobody else is told that
    // it is about theirs.
    drop(taken);
    let mut taken = Vec::new();
    for _ in 0..3 {
        let somebody = Uuid::new_v4();
        for _ in 0..12 {
            // The last one leaves no more than one.
            if taken.len() == 34 {
                let reply = at_editor.asks(&editor, "/", "document").await;
                assert_eq!(reply.status, StatusCode::OK);
            }
            if taken.len() < 35 {
                let room = rooms.stream(somebody, true, TEN_SECONDS).await;
                taken.push(room.ok().unwrap());
            }
        }
    }
    let reply = at_editor.asks(&editor, "/", "document").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    let says = reply.text();
    assert!(
        says.contains("he service has no room") && says.contains("an admin"),
        "{says}"
    );
    let reply = at_program.asks(&program, "/", "document").await;
    assert_eq!(reply.status, StatusCode::OK);
    world.finish().await;
}

/// A tab that was open is cut off, what it asks for is refused, and both with the reason.
#[tokio::test]
async fn closing_the_system_ends_open_tabs_of_the_editor() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let begun = Arc::new(AtomicUsize::new(0));
    let count = begun.clone();
    let program = Router::new()
        .route("/", get(async || "the editor"))
        .route(
            "/slow",
            get(async move || {
                count.fetch_add(1, SeqCst);
                std::future::pending::<()>().await
            }),
        )
        .route(
            "/ws",
            any(async |upgrade: WebSocketUpgrade| {
                upgrade.on_upgrade(async |mut socket| {
                    while let Some(Ok(message)) = socket.recv().await {
                        let _ = socket.send(message).await;
                    }
                })
            }),
        );
    runs(&fake, EDITOR_PORT, app(program));
    let name = world.open_editor().await;
    let browser = world.let_in(&name).await;
    let served = world.serves(|_| ()).await;
    let mut tab = TcpStream::connect(served.address).await.unwrap();
    let upgrade = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                   Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
    let asks = browser.head(&name, "GET /ws", upgrade);
    tab.write_all(asks.as_bytes()).await.unwrap();
    let answer = soon(head(&mut tab)).await;
    assert!(answer.starts_with("HTTP/1.1 101 "), "{answer}");
    // "hi", masked with zeros, and back without a mask.
    let mut says_hi = async || {
        tab.write_all(b"\x81\x82\0\0\0\0hi").await.unwrap();
        let mut back = [0; 4];
        soon(tab.read_exact(&mut back)).await.unwrap();
        assert_eq!(&back, b"\x81\x02hi");
    };
    says_hi().await;

    let hub = &world.state.hub;
    let is_told = async |why: Shut| {
        for kind in ["document", "empty"] {
            let reply = browser.asks(&name, "/", kind).await;
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
            let says = reply.text().to_lowercase();
            assert!(says.contains(&why.sentence().to_lowercase()), "{says}");
        }
    };
    // Until it is known whether somebody works, whoever is in stays.
    hub.move_door(world.system, Leaf::Barred(Shut::Update));
    is_told(Shut::Update).await;
    says_hi().await;
    hub.move_door(world.system, Leaf::Open);

    let waits = browser.asks(&name, "/slow", "empty");
    let closes = async {
        until(|| begun.load(SeqCst) == 1).await;
        hub.move_door(world.system, Leaf::Closed(Shut::Emergency));
    };
    let (cut_off, ()) = soon(async { tokio::join!(waits, closes) }).await;
    assert_eq!(cut_off.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(cut_off.text(), Shut::Emergency.sentence());
    let mut rest = Vec::new();
    let _ = soon(tab.read_to_end(&mut rest)).await;
    is_told(Shut::Emergency).await;

    hub.move_door(world.system, Leaf::Open);
    let reply = browser.asks(&name, "/", "document").await;
    assert_eq!(reply.text(), "the editor");
    world.finish().await;
}
