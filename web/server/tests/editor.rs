//! The editor of a system: its address, which is one of a kind of its own, and who may use it.

use axum::http::{Method, StatusCode};
use futures_util::future::join_all;
use serde_json::json;
use triple_c_web::editor::EDITOR_PORT;

mod common;

use common::ports::*;
use common::terminals::Fake;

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
