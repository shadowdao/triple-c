//! This service does not update systems at AWS, nor rebuild them or go back in time with them.
//! So nothing of all that begins by itself there, nobody is shut out for it, and admins are
//! told that these systems are not covered.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::jobs::{enqueue, JobKind};
use triple_c_web::updates::{door, due, look};

mod common;

use common::cloud::Cloud;
use common::jobs::actor;
use common::machine::until;
use common::sign_in::count;

async fn run(cloud: &Cloud, sql: &'static str) {
    sqlx::query(sql).execute(cloud.pool()).await.unwrap();
}

/// A window for everybody that is open now, and updates before anybody gets in at a start.
async fn with_every_update(cloud: &Cloud) {
    run(
        cloud,
        "INSERT INTO update_windows (id, days, starts, minutes, zone, at_start)
         VALUES (gen_random_uuid(), 127, ((now() - interval '30 minutes') AT TIME ZONE 'UTC')::time,
             120, 'UTC', true)
         ON CONFLICT ((true)) WHERE user_id IS NULL AND oidc_group IS NULL
         DO UPDATE SET starts = excluded.starts, at_start = true",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn neither_a_window_nor_a_start_updates_it() {
    let cloud = Cloud::new().await;
    with_every_update(&cloud).await;
    // Its first set-up does not wait for updates either.
    let (system, _) = cloud.created("box").await;
    cloud.assert_whole(system, "").await;
    let hub = cloud.state().hub.clone();
    for what in ["stop", "start"] {
        cloud.ask_for(system, what).await;
        assert_eq!(cloud.run(system).await.0, "done", "{what}");
    }
    until(|| hub.is_connected(system)).await;
    assert!(look::due(cloud.state()).await.unwrap().is_empty());
    look::once(cloud.state()).await.unwrap();
    // As if something were known all the same, and there were something to do.
    run(
        &cloud,
        "INSERT INTO system_updates (system_id, off_since, facts)
         SELECT system_id, now(), '{\"old_runs\": true}' FROM machines
         ON CONFLICT (system_id) DO UPDATE
         SET off_since = now(), updated_at = NULL, facts = excluded.facts",
    )
    .await;
    due::once(cloud.state()).await.unwrap();
    for _ in 0..2 {
        door::once(cloud.state()).await.unwrap();
    }
    assert_eq!(hub.shut(system), None);
    assert_eq!(updates(&cloud).await, 0);

    let all = cloud.admin.get("/api/admin/updates").await.json();
    assert_eq!(all["left_out"], 1, "{all}");
    assert_eq!(
        (&all["systems"], &all["platforms"]),
        (&json!([]), &json!([]))
    );
    assert_eq!(all["sums"]["all"], 0);
    cloud.finish().await;
}

async fn updates(cloud: &Cloud) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'update'")
        .fetch_one(cloud.pool())
        .await
        .unwrap()
}

/// Its door would wait for an update that never comes, so it stays open. Whoever declares the
/// emergency sees that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_emergency_does_not_reach_it_and_says_so() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    let path = "/api/admin/emergencies";
    let declare = |systems: Value| {
        let body = json!({ "reason": "A hole", "systems": systems, "notice_minutes": 5 });
        cloud.admin.send(Method::POST, path, Some(body))
    };
    let reply = declare(json!([system.0])).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(reply.text().contains("not updated by this service"));
    let reply = declare(Value::Null).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    run(
        &cloud,
        "UPDATE emergencies SET starts_at = clock_timestamp()",
    )
    .await;
    door::once(cloud.state()).await.unwrap();
    assert_eq!(cloud.state().hub.shut(system), None);
    assert_eq!(updates(&cloud).await, 0);
    let all = cloud.admin.get(path).await.json();
    assert_eq!(all["left_out"], 1);
    // There is nobody else whom it concerns, so it is over.
    assert_eq!(all["open"], json!([]), "{all}");
    assert_eq!(all["over"].as_array().unwrap().len(), 1, "{all}");
    let ann = cloud.setup.ann().await.get("/api/emergencies").await;
    assert_eq!(ann.json(), json!([]));
    cloud.finish().await;
}

/// Wherever such a job comes from, it ends and says why, and AWS is not even asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_for_what_there_is_not_ends_without_a_call() {
    let cloud = Cloud::new().await;
    let (system, _) = cloud.created("box").await;
    let calls = cloud.ec2.calls().len();
    for kind in [
        JobKind::Rebuild,
        JobKind::Update,
        JobKind::Snapshot,
        JobKind::Restore,
        JobKind::DropSnapshot,
    ] {
        let mut tx = cloud.pool().begin().await.unwrap();
        enqueue(&mut tx, system, kind, json!({}), actor())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (state, error) = cloud.run(system).await;
        assert_eq!(state, "failed", "{kind:?}");
        assert!(error.unwrap().contains("this platform"), "{kind:?}");
    }
    assert_eq!(cloud.ec2.calls().len(), calls);
    assert_eq!(count(cloud.pool(), "jobs").await, 6);
    cloud.assert_whole(system, "").await;
    cloud.finish().await;
}
