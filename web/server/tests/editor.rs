//! The editor of a system: its address, which is one of a kind of its own, and who may use it.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use futures_util::future::join_all;
use serde_json::{json, Value};
use triple_c_web::editor::EDITOR_PORT;

mod common;

use common::ports::*;
use common::terminals::Fake;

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
