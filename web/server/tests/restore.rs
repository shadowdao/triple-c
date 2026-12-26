//! A machine that may have disks of two moments is never started.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::json;
use triple_c_web::jobs::{self, JobKind};
use triple_c_web::machines::Power;
use triple_c_web::reconcile;
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;

mod common;

use common::creation::{Site, AWAY};
use common::jobs::{actor, expire_leases, HOUR};
use common::machine::{soon, until};
use common::managed::{does, done, Does};
use common::proxmox::{How, FIRST};
use common::restore::{site_of, times};
use common::snapshots::{failed, run, take_as, to_the_end};

const CUT_OFF: &str = "Going back was cut off. Go back again, or delete the system.";
const BETWEEN: &str = "Going back was cut off, so the system is not started: its disks may be of \
                       two different moments. An administrator has to look at it first. Then go \
                       back again, or delete the system.";
/// A running system with a snapshot and work done since.
async fn site() -> (Site, SystemId, SnapshotId) {
    site_of(Site::with(|_| {}, |timing| timing.lock = Duration::from_millis(50)).await).await
}

async fn is_marked(site: &Site, system: SystemId) -> bool {
    site.row(system).await.restore_unfinished
}

async fn mark(site: &Site) {
    run(site, "UPDATE machines SET restore_unfinished = true").await;
}

/// As a way back leaves it that was cut off: off and marked.
async fn cut_off(site: &Site, system: SystemId) {
    assert_eq!(does(site, Does::Stop, system).await, done());
    mark(site).await;
}

/// Whoever asks, and however the job came to be there.
#[tokio::test]
async fn the_guard_holds_without_the_409() {
    let (site, system, _) = site().await;
    cut_off(&site, system).await;
    let before = site.proxmox.calls().len();
    let mut tx = site.pool().begin().await.unwrap();
    let asked = jobs::enqueue(&mut tx, system, JobKind::Start, json!({}), actor()).await;
    asked.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(failed(to_the_end(&site, system).await), CUT_OFF);
    assert_eq!(times(&site, before, "/status/start"), 0);
    assert!(!site.proxmox.is_running(FIRST));
    assert!(is_marked(&site, system).await);
    site.finish().await;
}

/// The mark comes while a rebuild has the machine off, and is not in what the job has read.
#[tokio::test]
async fn the_guard_holds_while_a_rebuild_goes_back() {
    let (site, before) = common::rebuild::about_to_go_back().await;
    let starts = times(&site, 0, "/status/start");
    site.proxmox.on_first(
        |call| call.contains("/config") && call.contains("scsi0="),
        |proxmox, n| proxmox.fail(n, How::Late(HOUR)),
    );
    let worker = site.worker();
    until(|| times(&site, before.calls, "scsi0=") > 0).await;
    worker.kill().await;
    mark(&site).await;
    expire_leases(site.pool()).await;
    site.proxmox.recover();
    // A rebuild that cannot go back waits for an administrator.
    let tries = async || -> i32 {
        let query = "SELECT tries FROM jobs WHERE state = 'waiting'";
        sqlx::query_scalar(query)
            .fetch_one(site.pool())
            .await
            .unwrap()
    };
    let (worker, begun) = (site.worker(), tries().await);
    soon(async {
        while tries().await < begun + 5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    worker.stop().await;
    assert_eq!(times(&site, 0, "/status/start"), starts);
    assert!(!site.proxmox.is_running(FIRST));
    assert!(is_marked(&site, before.system).await);
    site.finish().await;
}

/// Whatever was the last job, and what the platform says of the VM.
#[tokio::test]
async fn a_marked_system() {
    let (site, system, id) = site().await;
    cut_off(&site, system).await;
    let ann = site.setup.ann().await;
    for reply in [
        Does::Start.ask(&ann, system).await,
        common::rebuild::ask(&site, system).await,
        take_as(&ann, system, json!({})).await,
        common::snapshots::drop_as(&ann, system, id).await,
    ] {
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert!(reply.text().contains(CUT_OFF), "{}", reply.text());
    }
    assert_eq!(does(&site, Does::Stop, system).await, done());
    reconcile::once(site.state()).await;
    assert!(is_marked(&site, system).await);
    let shown = site.shown(system).await;
    assert_eq!(
        (&shown["state"], &shown["error"]),
        (&json!("failed"), &json!(BETWEEN))
    );
    assert_eq!(does(&site, Does::Delete, system).await, done());
    site.finish().await;
}

/// Its machine is gone: that is all there is to say.
#[tokio::test]
async fn a_marked_system_without_its_vm() {
    let (site, system, _) = site().await;
    cut_off(&site, system).await;
    site.proxmox.remove(FIRST);
    soon(async {
        while site.row(system).await.power != Some(Power::Missing) {
            reconcile::once(site.state()).await;
            tokio::time::sleep(AWAY).await;
        }
    })
    .await;
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "failed");
    assert_eq!(shown["error"], "its machine is no longer in Proxmox");
    site.finish().await;
}
