//! What an admin and the owner are told when a creation cannot be undone. A test
//! binary of its own, since the log belongs to the process.

use std::time::Duration;

use triple_c_web::systems::SystemId;

mod common;

use common::cases::*;
use common::creation::Site;
use common::jobs::ended;
use common::log::Log;
use common::machine::{soon, until};
use common::proxmox::{How, FIRST};

async fn shown(site: &Site, system: SystemId) -> String {
    let shown = site.shown(system).await;
    shown["error"].as_str().unwrap_or_default().into()
}

#[tokio::test]
async fn somebody_learns_that_a_vm_cannot_be_removed() {
    let log = Log::capture(tracing::Level::INFO);
    let (site, system, _) = about_to_go_back().await;
    // Nothing is stuck yet.
    assert!(!log.take().contains("ERROR"));
    // The token was revoked meanwhile.
    let before = site.proxmox.calls().len();
    site.proxmox.fail_from(before + 1, How::Refuse(401));
    let worker = site.worker();
    until(|| site.proxmox.calls().len() > before + 20).await;
    soon(async {
        while !shown(&site, system)
            .await
            .contains("an administrator has to")
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let error = shown(&site, system).await;
    assert!(error.contains("verify"), "why it goes back: {error}");
    let text = log.take();
    let errors = || text.lines().filter(|line| line.contains("ERROR"));
    assert!(
        errors().any(|line| line.contains("remove must not fail")),
        "{text}"
    );
    assert!(ended_already(&site, system).await.is_none());

    // It is seen to, and nothing says so any more.
    site.proxmox.on_first(
        |call| kind(call) == BACK[2],
        |proxmox, _| proxmox.tasks_take(Duration::from_secs(2)),
    );
    site.proxmox.recover();
    let is_asked = || {
        site.proxmox
            .calls()
            .iter()
            .any(|call| kind(call) == BACK[2])
    };
    until(is_asked).await;
    let error = shown(&site, system).await;
    assert!(!error.contains("administrator"), "{error}");
    assert!(ended_already(&site, system).await.is_none());
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    let error = shown(&site, system).await;
    assert!(!error.contains("administrator"), "{error}");
    site.assert_nothing(system, "").await;
    site.finish().await;

    // Without the row nobody else would ever say which VM is left.
    let (site, system, _) = about_to_go_back().await;
    log.take();
    sqlx::query("DELETE FROM machines")
        .execute(site.pool())
        .await
        .unwrap();
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    let text = log.take();
    let mut lines = text.lines();
    let said = format!("VMID {FIRST} was left alone");
    assert!(
        lines.any(|l| l.contains("ERROR") && l.contains(&said)),
        "{text}"
    );
    assert!(site.proxmox.guests().contains(&FIRST));
    site.finish().await;
}
