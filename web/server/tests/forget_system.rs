//! An admin makes the service forget a system whose VM it cannot remove.
//! Nothing at Proxmox is touched.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::MachineTiming;
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;

mod common;

use common::cases::{self, At};
use common::creation::{with_addresses, Site, AWAY};
use common::jobs::{age, ended, HOUR};
use common::machine::{soon, until};
use common::managed::*;
use common::proxmox::{How, FIRST, POOL, STORAGE};
use common::{process_id, wait_for_blocked, Client, Reply};

async fn forget(client: &Client, system: SystemId, name: &str) -> Reply {
    let path = format!("/api/admin/systems/{}/forget", system.0);
    let body = json!({ "name": name });
    client.send(Method::POST, &path, Some(body)).await
}

async fn run(site: &Site, sql: &str) {
    let sql = sqlx::AssertSqlSafe(sql.to_owned());
    sqlx::query(sql).execute(site.pool()).await.unwrap();
}

/// Somebody else's guest has the number now.
fn replace(site: &Site) {
    site.proxmox.remove(FIRST);
    let disk = format!("{STORAGE}:vm-{FIRST}-disk-0,size=8G");
    let config = [("name", "theirs"), ("scsi0", &*disk)];
    site.proxmox.add_guest(FIRST, Some(POOL), &config);
}

#[tokio::test]
async fn a_system_whose_number_somebody_else_has_is_forgotten_and_their_vm_kept() {
    let site = Site::with(with_addresses, |_| {}).await;
    let system = site.created("box").await;
    let address = site.row(system).await.address.unwrap();
    replace(&site);
    let (state, error) = does(&site, Does::Delete, system).await;
    assert_eq!(state, "failed");
    let error = error.unwrap();
    assert!(error.contains("may be somebody else's"), "{error}");
    assert!(error.contains("forget this system"), "{error}");
    assert!(!error.contains("remove it"), "{error}");

    let (guests, volumes) = (site.proxmox.guests(), site.proxmox.volumes());
    let calls = site.proxmox.calls().len();
    let ann = site.setup.ann().await;
    let reply = forget(&ann, system, "box").await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    for name in ["", "Box", "box "] {
        let reply = forget(&site.admin, system, name).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name:?}");
    }
    assert!(is_there(&site, system).await);
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let told = reply.json();
    let place = json!({ "platform": "Home", "vmid": FIRST, "address": address });
    for key in ["platform", "vmid", "address"] {
        assert_eq!(told[key], place[key], "{told}");
    }
    let message = told["message"].as_str().unwrap();
    assert!(
        message.contains("nothing was changed in Proxmox"),
        "{message}"
    );
    assert!(message.contains("may still be there"), "{message}");

    assert!(!is_there(&site, system).await);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM machines")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(site.proxmox.calls().len(), calls);
    assert_eq!(
        (site.proxmox.guests(), site.proxmox.volumes()),
        (guests, volumes)
    );
    let entry: (String, String, Value) = sqlx::query_as(
        "SELECT actor_label, target_label, detail FROM activity WHERE action = 'forget_system'",
    )
    .fetch_one(site.pool())
    .await
    .unwrap();
    assert_eq!(entry, ("root@example.com".into(), "box".into(), place));
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    // Its address is free, and its number is not.
    let other = site.created("other").await;
    let row = site.row(other).await;
    assert_eq!(row.address, Some(address));
    assert_eq!(row.vmid.unwrap().get(), FIRST + 1);
    site.finish().await;
}

/// It is still there, and the list of unknown guests says so.
#[tokio::test]
async fn a_vm_that_was_forgotten_is_unknown_from_then_on() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.move_to_pool(FIRST, None);
    assert_eq!(does(&site, Does::Delete, system).await.0, "failed");
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(!site.state().hub.is_connected(system));
    site.proxmox.move_to_pool(FIRST, Some(POOL));
    reconcile::once(site.state()).await;
    let shown = site.admin.get("/api/platforms").await.json();
    let unknown = &shown[0]["unknown_guests"];
    assert_eq!(unknown[0]["vmid"], FIRST, "{unknown}");
    assert_eq!(unknown[0]["marked"], true, "{unknown}");
    assert!(site.proxmox.is_running(FIRST));
    site.finish().await;
}

/// Only what the service cannot delete itself.
#[tokio::test]
async fn a_system_is_not_forgotten_before_its_deletion_has_failed() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let refused = async |case: &str| {
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{case}");
        assert!(is_there(&site, system).await, "{case}");
    };
    refused("nobody has asked for a deletion").await;
    asks(&site, Does::Delete, system).await;
    refused("the deletion has not begun").await;
    age(site.pool(), system, HOUR).await;
    refused("it has not begun for long").await;
    site.proxmox.move_to_pool(FIRST, None);
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    // A rebuild that worked has made a good system of it again.
    let rebuilt = "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label, state,
                       finished_at)
                   SELECT gen_random_uuid(), system_id, 'box', 'rebuild', '{}', 'ann', 'done',
                       clock_timestamp() FROM jobs WHERE kind = 'delete'";
    run(&site, rebuilt).await;
    refused("something else was done since").await;
    run(&site, "DELETE FROM jobs WHERE kind = 'rebuild'").await;
    // Not a stop: that is allowed after a failed deletion.
    run(&site, &rebuilt.replace("'rebuild'", "'stop'")).await;
    // While something is being done.
    asks(&site, Does::Stop, system).await;
    refused("it is being stopped").await;
    run(&site, "DELETE FROM jobs WHERE state = 'waiting'").await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    site.finish().await;
}

/// Two looks at a Proxmox that `how` goes wrong, with [`AWAY`] between them.
async fn away(site: &Site, how: How) {
    site.proxmox.fail_from(site.proxmox.calls().len() + 1, how);
    looks(site).await;
}

async fn looks(site: &Site) {
    reconcile::once(site.state()).await;
    tokio::time::sleep(AWAY).await;
    reconcile::once(site.state()).await;
}

/// Its deletion would wait for ever, and so would the platform's.
#[tokio::test]
async fn a_platform_that_is_gone_for_good_can_be_deleted() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let next = site.proxmox.calls().len() + 1;
    site.proxmox.fail_from(next, How::LoseAnswer);
    asks(&site, Does::Delete, system).await;
    let worker = site.worker();
    until_it_waits(&site, system, "check").await;
    let platform = format!("/api/platforms/{}", site.platform);
    let reply = site.admin.send(Method::DELETE, &platform, None).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    // It may answer again soon: how long the deletion waits says nothing.
    age(site.pool(), system, HOUR).await;
    reconcile::once(site.state()).await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(is_waiting(&site, system).await);

    looks(&site).await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let told = reply.text();
    assert!(told.contains("disappear by itself"), "{told}");
    assert!(!is_there(&site, system).await);
    assert!(!is_waiting(&site, system).await);
    worker.stop().await;
    let reply = site.admin.send(Method::DELETE, &platform, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    site.finish().await;
}

/// The worker is in the middle of any of its calls, and hears the answer after
/// the system is forgotten.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deletion_changes_nothing_more_once_its_system_is_forgotten() {
    let hit = cases::all(calls(Does::Delete).await, |call: At| async move {
        let (site, system, before) = asked(Does::Delete).await;
        call.when(&site, before, |proxmox, number| {
            proxmox.fail(number, How::Held);
            proxmox.fail_from(number + 1, How::Refuse(595));
        });
        let worker = site.worker();
        soon(async {
            while call.number(&site, before).is_none() && is_waiting(&site, system).await {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        if call.number(&site, before).is_none() {
            // There were not so many this time.
            worker.stop().await;
            site.finish().await;
            return None;
        }
        looks(&site).await;
        let step = site.place(system).await.0;
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::OK, "{call:?}: {}", reply.text());

        let job = async || -> Value {
            sqlx::query_scalar("SELECT to_jsonb(jobs) FROM jobs WHERE kind = 'delete'")
                .fetch_one(site.pool())
                .await
                .unwrap()
        };
        let (left, changes) = (job().await, site.proxmox.changes().len());
        assert_eq!(left["state"], "failed", "{call:?}");
        site.proxmox.recover();
        // The worker ends the look that it had begun, however long that takes here.
        soon(async {
            let (mut calls, mut since) = (0, Instant::now());
            while since.elapsed() < Duration::from_millis(200) {
                tokio::time::sleep(Duration::from_millis(5)).await;
                let now = site.proxmox.calls().len();
                if now != calls {
                    (calls, since) = (now, Instant::now());
                }
            }
        })
        .await;
        let later = site.proxmox.changes().split_off(changes);
        assert_eq!(later, [""; 0], "{call:?}");
        assert_eq!(job().await, left, "{call:?}");
        worker.stop().await;
        site.finish().await;
        Some(step)
    })
    .await;
    for step in ["check", "off", "destroy"] {
        assert!(hit.contains(step), "{step} was not among {hit:?}");
    }
}

/// Nor if it is between two tries.
#[tokio::test]
async fn a_deletion_that_waits_in_the_middle_is_given_up_too() {
    for (step, text) in [("off", "/status/stop"), ("destroy", "DELETE")] {
        let site = Site::new().await;
        let system = site.created("box").await;
        asks(&site, Does::Delete, system).await;
        site.proxmox.on_first(
            move |call| call.contains(text),
            |proxmox, call| proxmox.fail_from(call, How::Refuse(595)),
        );
        let worker = site.worker();
        until_it_waits(&site, system, step).await;
        looks(&site).await;
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::OK, "{step}: {}", reply.text());
        let changes = site.proxmox.changes().len();
        site.proxmox.recover();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(site.proxmox.changes().len(), changes, "{step}");
        assert!(site.proxmox.guests().contains(&FIRST), "{step}");
        worker.stop().await;
        site.finish().await;
    }
}

#[tokio::test]
async fn a_deletion_that_waits_for_a_backup_is_not_forgotten() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.set(FIRST, "lock", "backup");
    asks(&site, Does::Delete, system).await;
    let worker = site.worker();
    let waits = until_it_waits(&site, system, "check").await;
    age(site.pool(), system, HOUR).await;
    looks(&site).await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let told = reply.json()["error"].as_str().unwrap().to_owned();
    assert!(told.contains(&waits), "{told}");
    site.proxmox.unset(FIRST, "lock");
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    site.finish().await;
}

#[tokio::test]
async fn proxmox_must_be_out_of_reach_for_long_enough() {
    assert_eq!(MachineTiming::default().away, Duration::from_secs(600));
    let site = Site::with(|_| {}, |timing| timing.away = HOUR).await;
    let system = site.created("box").await;
    asks(&site, Does::Delete, system).await;
    away(&site, How::LoseAnswer).await;
    assert!(site.state().seen.away(site.platform, Instant::now()) >= AWAY);
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(is_waiting(&site, system).await);
    site.finish().await;
}

/// Neither a token without rights nor what one guest does.
#[tokio::test]
async fn only_a_proxmox_that_does_not_answer_is_out_of_reach() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let other = site.created("other").await;
    site.proxmox.set(FIRST, "lock", "backup");
    asks(&site, Does::Delete, system).await;
    let worker = site.worker();
    until_it_waits(&site, system, "check").await;
    worker.stop().await;
    let refused = async |case: &str| {
        let seen = site.state().seen.of(site.platform);
        assert!(seen.unreachable_since.is_some(), "{case}");
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{case}");
    };
    for how in [
        How::Refuse(401),
        How::Refuse(403),
        How::Refuse(500),
        How::Garble,
    ] {
        away(&site, how).await;
        refused(&format!("{how:?}")).await;
    }
    // The list comes, and the node answers, but nothing about the other's VM.
    site.proxmox
        .power_off(site.row(other).await.vmid.unwrap().get());
    for _ in 0..2 {
        site.proxmox.recover();
        let next = site.proxmox.calls().len() + 3;
        site.proxmox.fail_from(next, How::LoseAnswer);
        reconcile::once(site.state()).await;
        tokio::time::sleep(AWAY).await;
    }
    refused("one guest").await;

    // It must be without a break.
    away(&site, How::LoseAnswer).await;
    site.proxmox.recover();
    reconcile::once(site.state()).await;
    let next = site.proxmox.calls().len() + 1;
    site.proxmox.fail_from(next, How::LoseAnswer);
    reconcile::once(site.state()).await;
    refused("it has answered").await;
    // Another refusal is an answer too.
    away(&site, How::LoseAnswer).await;
    site.proxmox.fail_from(next, How::Refuse(403));
    reconcile::once(site.state()).await;
    site.proxmox.fail_from(next, How::LoseAnswer);
    reconcile::once(site.state()).await;
    refused("it has refused").await;

    away(&site, How::LoseAnswer).await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    site.finish().await;
}

/// Only a deletion is given up.
#[tokio::test]
async fn a_system_that_nobody_deletes_is_not_forgotten_while_proxmox_is_away() {
    let site = Site::new().await;
    let system = site.created("box").await;
    away(&site, How::LoseAnswer).await;
    for is_stopped in [false, true] {
        if is_stopped {
            asks(&site, Does::Stop, system).await;
        }
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{is_stopped}");
        assert_eq!(is_waiting(&site, system).await, is_stopped);
        assert!(is_there(&site, system).await);
    }
    site.finish().await;
}

/// The platform's address leads to another member of the cluster.
#[tokio::test]
async fn a_platform_whose_node_is_dead_can_be_deleted() {
    for step in ["check", "destroy"] {
        let site = Site::new().await;
        let system = site.created("box").await;
        asks(&site, Does::Delete, system).await;
        if step == "check" {
            site.proxmox.kill_node();
        } else {
            let is_it = |call: &str| call.contains("DELETE");
            site.proxmox
                .on_first(is_it, |proxmox, _| proxmox.kill_node());
        }
        let worker = site.worker();
        until_it_waits(&site, system, step).await;
        reconcile::once(site.state()).await;
        let shown = site.admin.get("/api/platforms").await.json()[0].clone();
        assert!(shown["unreachable_since"].is_string(), "{step}: {shown}");
        assert_eq!(shown["unreachable_node"], "node1", "{step}: {shown}");
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{step}");

        looks(&site).await;
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::OK, "{step}: {}", reply.text());
        worker.stop().await;
        let platform = format!("/api/platforms/{}", site.platform);
        let reply = site.admin.send(Method::DELETE, &platform, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{step}");
        site.finish().await;
    }
}

/// Nobody has looked since, so it may answer again.
#[tokio::test]
async fn an_old_look_does_not_say_that_proxmox_is_out_of_reach() {
    let site = Site::new().await;
    away(&site, How::LoseAnswer).await;
    let away = |later: u64| {
        let now = Instant::now() + Duration::from_secs(later);
        site.state().seen.away(site.platform, now)
    };
    assert!(away(0) >= AWAY);
    assert!(away(170) >= AWAY);
    assert_eq!(away(181), Duration::ZERO);
    site.finish().await;
}

/// The service tries to stop it as long as its owner is blocked.
#[tokio::test]
async fn a_stop_that_the_service_asked_for_is_not_in_the_way() {
    let site = Site::new().await;
    let system = site.created("box").await;
    replace(&site);
    assert_eq!(does(&site, Does::Delete, system).await.0, "failed");
    run(&site, "UPDATE users SET blocked = true WHERE NOT is_admin").await;
    run(&site, "UPDATE machines SET wanted = 'running'").await;
    reconcile::once(site.state()).await;
    assert!(is_waiting(&site, system).await);
    // Somebody else's is.
    run(
        &site,
        "UPDATE jobs SET actor_label = 'ann' WHERE state = 'waiting'",
    )
    .await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(
        reply.text().contains("something else is being done"),
        "{}",
        reply.text()
    );
    run(
        &site,
        "UPDATE jobs SET actor_label = 'the service' WHERE state = 'waiting'",
    )
    .await;
    let changes = site.proxmox.changes().len();
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert!(!is_waiting(&site, system).await);
    let worker = site.worker();
    tokio::time::sleep(Duration::from_millis(100)).await;
    worker.stop().await;
    assert_eq!(site.proxmox.changes().len(), changes);
    site.finish().await;
}

const FAILED: &str =
    "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label, state,
        finished_at)
    SELECT gen_random_uuid(), id, 'box', 'delete', '{}', 'ann', 'failed', clock_timestamp()
    FROM systems";

#[tokio::test]
async fn a_system_that_is_forgotten_is_disconnected() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let hub = &site.state().hub;
    until(|| hub.is_connected(system)).await;
    run(&site, FAILED).await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert!(!hub.is_connected(system));
    site.finish().await;
}

/// Whoever begins something has the system locked until it is saved.
#[tokio::test]
async fn what_is_begun_at_the_same_moment_is_seen() {
    let site = Site::new().await;
    let system = site.created("box").await;
    run(&site, FAILED).await;
    let mut tx = site.pool().begin().await.unwrap();
    triple_c_web::systems::lock(&mut tx, system).await.unwrap();
    let holder = process_id(&mut tx).await;
    let begins = async {
        wait_for_blocked(site.pool(), holder, 1).await;
        let begun = FAILED.replace("'failed', clock_timestamp()", "'waiting', NULL");
        let begun = begun.replace("'delete'", "'start'");
        sqlx::query(sqlx::AssertSqlSafe(begun))
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    let (reply, ()) = tokio::join!(forget(&site.admin, system, "box"), begins);
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert!(is_there(&site, system).await);
    site.finish().await;
}
