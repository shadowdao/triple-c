//! What the database says of machines follows what Proxmox says, and the
//! systems of blocked users are stopped.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;

mod common;

use common::creation::Site;
use common::jobs::ended;
use common::machine::{soon, until};
use common::managed::*;
use common::proxmox::{How, FIRST, POOL, STORAGE};
use common::{add_user, Client};

async fn power(site: &Site, system: SystemId) -> (Wanted, Option<Power>) {
    let row = site.row(system).await;
    (row.wanted, row.power)
}

const RUNS: (Wanted, Option<Power>) = (Wanted::Running, Some(Power::Running));
const IS_OFF: (Wanted, Option<Power>) = (Wanted::Stopped, Some(Power::Stopped));

/// What an admin is shown of the only platform.
async fn platform(site: &Site) -> Value {
    let reply = site.admin.get("/api/platforms").await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.json()[0].clone()
}

#[tokio::test]
async fn poweroff_inside_shows_as_stopped_and_frees_the_quota() {
    let site = Site::with(|platform| platform["max_running_cores"] = json!(2), |_| {}).await;
    let system = site.created("box").await;
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, RUNS);
    let ann = site.setup.ann().await;
    assert_eq!(site.ask(&ann, "other").await.status, StatusCode::CONFLICT);

    site.proxmox.power_off(FIRST);
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, IS_OFF);
    until_shown(&site, system, "stopped").await;
    assert_eq!(does(&site, Does::Start, system).await, done());
    until_shown(&site, system, "running").await;

    site.proxmox.power_off(FIRST);
    reconcile::once(site.state()).await;
    site.created("other").await;
    site.finish().await;
}

/// The list of guests is asked for, and before it comes the system is started.
#[tokio::test]
async fn an_old_listing_does_not_undo_a_start() {
    for finished in [true, false] {
        let site = Site::new().await;
        let system = site.created("box").await;
        assert_eq!(does(&site, Does::Stop, system).await, done());
        // It stays as it is now, however long the VM runs.
        site.proxmox
            .set_statistics(common::proxmox::Statistics::Frozen);
        let next = site.proxmox.calls().len() + 1;
        site.proxmox
            .fail(next, How::Late(Duration::from_millis(300)));
        let state = site.state().clone();
        let look = tokio::spawn(async move { reconcile::once(&state).await });
        until(|| site.proxmox.calls().len() >= next).await;
        asks(&site, Does::Start, system).await;
        if finished {
            let worker = site.worker();
            assert_eq!(ended(site.pool(), system).await, done());
            worker.stop().await;
        }
        soon(look).await.unwrap();
        assert_eq!(site.row(system).await.wanted, Wanted::Running, "{finished}");
        if finished {
            assert_eq!(power(&site, system).await, RUNS);
            // One begun after the start still has the old list.
            reconcile::once(site.state()).await;
            assert_eq!(power(&site, system).await, RUNS);
        }
        site.finish().await;
    }
}

#[tokio::test]
async fn an_unreachable_platform_changes_no_state() {
    let site = Site::new().await;
    let system = site.created("box").await;
    reconcile::once(site.state()).await;
    assert_eq!(platform(&site).await["unreachable_since"], json!(null));
    for how in [
        How::Refuse(500),
        How::Refuse(403),
        How::Garble,
        How::LoseAnswer,
    ] {
        let next = site.proxmox.calls().len() + 1;
        site.proxmox.fail_from(next, how);
        site.proxmox.power_off(FIRST);
        reconcile::once(site.state()).await;
        let since = platform(&site).await["unreachable_since"].clone();
        assert!(since.is_string(), "{how:?}: {since}");
        reconcile::once(site.state()).await;
        assert_eq!(platform(&site).await["unreachable_since"], since, "{how:?}");
        assert_eq!(power(&site, system).await, RUNS, "{how:?}");
        site.proxmox.recover();
    }
    reconcile::once(site.state()).await;
    assert_eq!(platform(&site).await["unreachable_since"], json!(null));
    assert_eq!(power(&site, system).await, IS_OFF);
    site.finish().await;
}

#[tokio::test]
async fn a_power_that_proxmox_does_not_know_changes_nothing() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.hide_power(true);
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

#[tokio::test]
async fn unknown_guests_are_listed_and_left_alone() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let ours = format!("triple-c;tci-{}", site.state().installation);
    let strange = format!("{ours};tcs-{}", uuid::Uuid::new_v4());
    let disk = |vmid: u32| format!("{STORAGE}:vm-{vmid}-disk-0,size=8G");
    let (lost, others) = (FIRST + 40, FIRST + 41);
    let config = [
        ("tags", &*strange),
        ("name", "lost"),
        ("scsi0", &*disk(lost)),
    ];
    site.proxmox.add_guest(lost, Some(POOL), &config);
    let elsewhere = format!("triple-c;tci-{}", uuid::Uuid::new_v4());
    site.proxmox
        .add_guest(others, Some(POOL), &[("tags", &elsewhere)]);
    let (guests, volumes) = (site.proxmox.guests(), site.proxmox.volumes());
    let changes = site.proxmox.changes().len();
    for _ in 0..3 {
        reconcile::once(site.state()).await;
    }
    let shown = platform(&site).await["unknown_guests"].clone();
    assert_eq!(shown, json!([{ "vmid": lost, "name": "lost" }]));
    assert_eq!(site.proxmox.changes().len(), changes);
    assert_eq!(
        (site.proxmox.guests(), site.proxmox.volumes()),
        (guests, volumes)
    );
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

#[tokio::test]
async fn a_machine_that_is_gone_is_shown_and_keeps_its_row() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.remove(FIRST);
    reconcile::once(site.state()).await;
    assert_eq!(
        power(&site, system).await,
        (Wanted::Stopped, Some(Power::Missing))
    );
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "failed");
    assert_eq!(shown["error"], "its machine is no longer in Proxmox");
    let row = site.row(system).await;
    assert_eq!(row.vmid.unwrap().get(), FIRST);
    assert!(row.data_volume.is_some());
    site.finish().await;
}

/// Its VMID is taken, so it is only out of sight.
#[tokio::test]
async fn a_machine_that_left_the_pool_is_not_gone() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.move_to_pool(FIRST, None);
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

/// Somebody else's guest got the number.
#[tokio::test]
async fn another_guest_with_the_same_number_says_nothing() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.remove(FIRST);
    let strange = format!("tcs-{}", uuid::Uuid::new_v4());
    site.proxmox
        .add_guest(FIRST, Some(POOL), &[("tags", &strange)]);
    reconcile::once(site.state()).await;
    assert_eq!(power(&site, system).await, RUNS);
    site.finish().await;
}

/// A left row counts until its VM was seen to be off or gone.
#[tokio::test]
async fn what_a_failed_creation_left_frees_its_room_once_it_is_off_or_gone() {
    for goes in [false, true] {
        let site = Site::with(|platform| platform["max_running_cores"] = json!(2), |_| {}).await;
        let system = site.created("box").await;
        sqlx::query(
            "UPDATE machines SET data_ready = false, failure = 'left', wanted = 'stopped',
                 power = NULL",
        )
        .execute(site.pool())
        .await
        .unwrap();
        reconcile::once(site.state()).await;
        assert_eq!(
            power(&site, system).await,
            (Wanted::Stopped, Some(Power::Running))
        );
        let ann = site.setup.ann().await;
        assert_eq!(site.ask(&ann, "other").await.status, StatusCode::CONFLICT);
        match goes {
            true => site.proxmox.remove(FIRST),
            false => site.proxmox.power_off(FIRST),
        }
        reconcile::once(site.state()).await;
        assert_eq!(site.ask(&ann, "other").await.status, StatusCode::ACCEPTED);
        let row = site.row(system).await;
        assert_eq!(row.vmid.unwrap().get(), FIRST);
        assert_eq!(row.failure.as_deref(), Some("left"));
        site.finish().await;
    }
}

async fn block(site: &Site, blocked: bool) {
    let path = format!("/api/users/{}/blocked", site.setup.ann);
    let body = Some(json!({ "blocked": blocked }));
    let reply = site.admin.send(Method::PUT, &path, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
}

#[tokio::test]
async fn blocking_stops_the_machines_and_keeps_the_disks() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let bob = add_user(site.pool(), "bob", false, &[]).await;
    let bob = site.setup.client(bob).await;
    let bobs = site.create_as(&bob, "bobs").await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), bobs).await, done());
    let volumes = site.volumes();

    // It is told, and does not wait for its minute.
    let state = site.state().clone();
    let run = tokio::spawn(reconcile::run(state.clone(), state.stopping.clone()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    block(&site, true).await;
    until(|| !site.proxmox.is_running(FIRST)).await;
    assert_eq!(ended(site.pool(), system).await, done());
    assert_eq!(power(&site, system).await, IS_OFF);
    assert_eq!(site.volumes(), volumes);
    assert!(site.proxmox.is_running(FIRST + 1));
    let actor: String = sqlx::query_scalar(
        "SELECT actor_label FROM activity WHERE action = 'stop_system' ORDER BY at LIMIT 1",
    )
    .fetch_one(site.pool())
    .await
    .unwrap();
    assert_eq!(actor, "the service");

    block(&site, false).await;
    reconcile::once(site.state()).await;
    assert!(!is_waiting(&site, system).await);
    assert!(!site.proxmox.is_running(FIRST));
    state.stopping.cancel();
    soon(run).await.unwrap();
    worker.stop().await;
    site.finish().await;
}

#[tokio::test]
async fn a_stop_for_a_blocked_user_is_asked_for_once() {
    let site = Site::new().await;
    let system = site.created("box").await;
    block(&site, true).await;
    for _ in 0..3 {
        reconcile::once(site.state()).await;
    }
    let count = "SELECT count(*) FROM jobs WHERE system_id = $1 AND kind = 'stop'";
    let stops: i64 = sqlx::query_scalar(count)
        .bind(system)
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(stops, 1);
    // One that failed is not asked for again every minute, but later.
    sqlx::query("UPDATE jobs SET state = 'failed', finished_at = now() WHERE kind = 'stop'")
        .execute(site.pool())
        .await
        .unwrap();
    reconcile::once(site.state()).await;
    assert!(!is_waiting(&site, system).await);
    sqlx::query("UPDATE jobs SET finished_at = now() - interval '11 minutes' WHERE kind = 'stop'")
        .execute(site.pool())
        .await
        .unwrap();
    reconcile::once(site.state()).await;
    assert!(is_waiting(&site, system).await);
    site.finish().await;
}

#[tokio::test]
async fn an_admin_stops_and_deletes_but_sees_no_terminal() {
    let mut site = Site::new().await;
    let system = site.created("box").await;
    site.setup.system = system;
    let terminal = site.setup.terminal().await;
    let admin: &Client = &site.admin;

    let reply = admin.get("/api/admin/systems").await;
    let owner = json!({ "id": site.setup.ann, "label": "ann@example.com" });
    let size = json!({ "cores": 2, "memory_mib": 4096, "data_gib": 20 });
    assert_eq!(
        reply.json(),
        json!([{ "id": system.0, "name": "box", "owner": owner, "state": "running",
                 "size": size, "platform": "Home" }])
    );
    // Everything else about it is its owner's.
    for (method, path) in [
        (Method::GET, String::new()),
        (Method::GET, "/terminals".into()),
        (Method::POST, "/start".into()),
        (Method::POST, "/stop".into()),
        (Method::POST, "/disconnect".into()),
    ] {
        let path = format!("/api/systems/{}{path}", system.0);
        let reply = admin.send(method, &path, None).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
    }
    let refused = site
        .setup
        .open(admin, &site.setup.attach_path(terminal))
        .await;
    assert_eq!(refused.err(), Some(404));
    let reply = post(admin, &format!("/api/admin/systems/{}/start", system.0)).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    let path = format!("/api/admin/systems/{}", system.0);
    let ann = site.setup.ann().await;
    assert_eq!(
        ann.get("/api/admin/systems").await.status,
        StatusCode::FORBIDDEN
    );
    let reply = post(&ann, &format!("{path}/stop")).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(
        delete(&ann, &path, "box").await.status,
        StatusCode::FORBIDDEN
    );

    let worker = site.worker();
    let reply = post(admin, &format!("{path}/stop")).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    assert_eq!(ended(site.pool(), system).await, done());
    assert_eq!(power(&site, system).await, IS_OFF);
    let reply = delete(admin, &path, "box").await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_deleted(&site, system, "by an admin").await;
    let actors: Vec<String> = sqlx::query_scalar(
        "SELECT actor_label FROM activity WHERE action IN ('stop_system', 'delete_system')",
    )
    .fetch_all(site.pool())
    .await
    .unwrap();
    assert_eq!(actors, ["root@example.com"; 2]);
    site.finish().await;
}
