//! This service does not update systems at AWS, nor rebuild them or go back in time with them.
//! So nothing of all that begins by itself there, nobody is shut out for it, and admins are
//! told that these systems are not covered.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::jobs::{enqueue, JobKind};
use triple_c_web::machines::{self, Power};
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::door::Shut;
use triple_c_web::updates::{door, due, look};
use uuid::Uuid;

mod common;

use common::aws::Aws;
use common::cloud::{by_hand, fields, run_instances, Cloud};
use common::creation::Site;
use common::ec2::{FakeEc2, ACCOUNT, LONG, REGION};
use common::jobs::{actor, ended};
use common::machine::{soon, until};
use common::proxmox::FIRST;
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

/// Something that only an admin does, and its ID if it makes something.
async fn asks(site: &Site, method: Method, path: &str, body: Value) -> Option<Uuid> {
    let reply = site.admin.send(method, path, Some(body)).await;
    assert!(reply.status.is_success(), "{path}: {}", reply.text());
    match reply.status {
        StatusCode::CREATED => serde_json::from_value(reply.json()["id"].clone()).ok(),
        _ => None,
    }
}

/// One service with a platform of each kind, and a system of Ann's on each: the one at Proxmox,
/// and the one at AWS.
async fn with_both() -> (Site, FakeEc2, SystemId, SystemId) {
    let aws = Aws::start_as(&[REGION], &["sts"]).await;
    let ec2 = FakeEc2::start().await;
    let (sts, elsewhere) = (Arc::new(aws.sts(LONG)), ec2.elsewhere(LONG));
    let change = |state: &mut triple_c_web::AppState| {
        state.sts = sts;
        state.ec2_elsewhere = Some(elsewhere);
    };
    let mut site = Site::with_state(|_| {}, |_| {}, &[], change).await;
    site.setup.state.update_timing = common::updates::quick();
    ec2.set_installation(site.state().installation);
    ec2.knows_role(&aws, ACCOUNT);
    run_instances(&ec2, &site.setup);

    let mut cloud = fields();
    let id = asks(&site, Method::POST, "/api/platforms", cloud.clone()).await;
    let path = format!("/api/platforms/{}", id.unwrap());
    let size = json!({ "name": "Cloud", "instance_type": "t3.medium", "data_gib": 30 });
    let size = asks(&site, Method::POST, &format!("{path}/sizes"), size).await;
    asks(&site, Method::POST, &format!("{path}/check"), json!({})).await;
    cloud.as_object_mut().unwrap().remove("key");
    cloud["enabled"] = true.into();
    asks(&site, Method::PUT, &path, cloud).await;

    let new = json!({ "name": "cloud", "size_id": size });
    let ann = site.setup.ann().await;
    let reply = ann.send(Method::POST, "/api/systems", Some(new)).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    let at_aws = SystemId(serde_json::from_value(reply.json()["id"].clone()).unwrap());
    let worker = site.worker();
    assert_eq!(ended(site.pool(), at_aws).await, ("done".into(), None));
    worker.stop().await;
    let at_home = site.created("home").await;
    let hub = site.state().hub.clone();
    until(|| hub.is_connected(at_home) && hub.is_connected(at_aws)).await;
    (site, ec2, at_home, at_aws)
}

async fn updated(site: &Site) -> Vec<Uuid> {
    let query = "SELECT system_id FROM jobs WHERE kind = 'update' ORDER BY created_at";
    let updated = sqlx::query_scalar(query).fetch_all(site.pool()).await;
    updated.unwrap()
}

/// With both kinds in one service each look finds what is so on its own platform.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn beside_a_proxmox_each_platform_is_looked_at_for_itself() {
    let (site, ec2, at_home, at_aws) = with_both().await;
    let power = async |system| {
        let row = machines::find(site.pool(), system).await.unwrap();
        row.unwrap().power
    };
    let id = machines::find(site.pool(), at_aws).await.unwrap().unwrap();
    let id = id.instance.unwrap();
    let on = Some(Power::Running);
    reconcile::once(site.state()).await;
    assert_eq!((power(at_home).await, power(at_aws).await), (on, on));
    by_hand(&ec2, "StopInstances", &id);
    reconcile::once(site.state()).await;
    let off = Some(Power::Stopped);
    assert_eq!((power(at_home).await, power(at_aws).await), (on, off));
    by_hand(&ec2, "StartInstances", &id);
    site.proxmox.power_off(FIRST);
    reconcile::once(site.state()).await;
    assert_eq!((power(at_home).await, power(at_aws).await), (off, on));
    let platforms = site.admin.get("/api/platforms").await.json();
    for platform in platforms.as_array().unwrap() {
        assert!(platform["unreachable_since"].is_null(), "{platform}");
        for unknown in ["unknown_guests", "unknown_instances", "unseen_instances"] {
            let unknown = platform[unknown].as_array();
            assert!(unknown.is_none_or(Vec::is_empty), "{platform}");
        }
    }
    site.finish().await;
}

/// The emergency closes the one until it is updated, leaves the other open, and is over then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn beside_a_proxmox_only_the_system_there_is_updated_and_closed() {
    let (site, _ec2, at_home, at_aws) = with_both().await;
    site.setup.fake.tmux().kit.waits(1);
    let hub = site.state().hub.clone();

    // A window that is open now.
    let is_due: Vec<Uuid> = look::due(site.state())
        .await
        .unwrap()
        .iter()
        .map(|one| one.system.0)
        .collect();
    assert_eq!(is_due, [at_home.0]);
    look::once(site.state()).await.unwrap();
    common::updates::window_in(&site, chrono::TimeDelta::minutes(-30)).await;
    due::once(site.state()).await.unwrap();
    assert_eq!(updated(&site).await, [at_home.0]);
    let worker = site.worker();
    assert_eq!(ended(site.pool(), at_home).await, ("done".into(), None));
    worker.stop().await;
    assert_eq!(site.setup.fake.tmux().kit.installed, 1);
    let all = site.admin.get("/api/admin/updates").await.json();
    assert_eq!(
        (&all["left_out"], &all["sums"]["all"]),
        (&json!(1), &json!(1))
    );

    site.setup.fake.tmux().kit.waits(1);
    let path = "/api/admin/emergencies";
    let body = json!({ "reason": "A hole", "systems": null, "notice_minutes": 5 });
    asks(&site, Method::POST, path, body).await;
    sqlx::query("UPDATE emergencies SET starts_at = clock_timestamp()")
        .execute(site.pool())
        .await
        .unwrap();
    let doors = common::updates::Doors::of(&site);
    until(|| hub.shut(at_home) == Some(Shut::Emergency)).await;
    assert_eq!(hub.shut(at_aws), None);
    let all = site.admin.get(path).await.json();
    assert_eq!(all["left_out"], 1);
    let concerned = all["open"][0]["systems"].as_array().unwrap();
    assert_eq!(concerned.len(), 1, "{all}");
    assert_eq!(concerned[0]["id"], json!(at_home.0));

    let worker = site.worker();
    until(|| hub.is_connected(at_home) && hub.shut(at_home).is_none()).await;
    soon(async {
        while site.admin.get(path).await.json()["open"] != json!([]) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    worker.stop().await;
    drop(doors);
    assert!(updated(&site).await.iter().all(|one| *one == at_home.0));
    assert_eq!((hub.shut(at_home), hub.shut(at_aws)), (None, None));
    assert!(hub.is_connected(at_aws));
    site.finish().await;
}
