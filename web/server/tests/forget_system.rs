//! An admin makes the service forget a system whose VM it cannot remove.
//! Nothing at Proxmox is touched.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;

mod common;

use common::creation::{with_addresses, Site};
use common::jobs::{age, ended, HOUR};
use common::managed::*;
use common::proxmox::{How, FIRST, POOL, STORAGE};
use common::{Client, Reply};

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
    // It may answer again soon.
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(is_waiting(&site, system).await);

    age(site.pool(), system, HOUR).await;
    let reply = forget(&site.admin, system, "box").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert!(!is_there(&site, system).await);
    assert!(!is_waiting(&site, system).await);
    // The worker may have been at it, and leaves it.
    site.proxmox.recover();
    let changes = site.proxmox.changes().len();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(site.proxmox.changes().len(), changes);
    assert!(site.proxmox.is_running(FIRST));
    worker.stop().await;
    let reply = site.admin.send(Method::DELETE, &platform, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    site.finish().await;
}

/// What it began may still take effect, on whoever has the number then.
#[tokio::test]
async fn a_deletion_that_has_begun_to_change_something_is_not_given_up() {
    for step in ["off", "destroy"] {
        let site = Site::new().await;
        let system = site.created("box").await;
        asks(&site, Does::Delete, system).await;
        let text = if step == "off" {
            "/status/stop"
        } else {
            "DELETE"
        };
        site.proxmox.on_first(
            move |call| call.contains(text),
            |proxmox, call| proxmox.fail_from(call, How::Refuse(595)),
        );
        let worker = site.worker();
        until_it_waits(&site, system, step).await;
        age(site.pool(), system, HOUR).await;
        let reply = forget(&site.admin, system, "box").await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{step}");
        site.proxmox.recover();
        assert_eq!(ended(site.pool(), system).await, done(), "{step}");
        worker.stop().await;
        site.finish().await;
    }
}
