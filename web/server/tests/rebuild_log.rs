//! What an administrator finds in the log of disks that only they can judge. The
//! log belongs to the whole process, so this is the only test here.

use tracing::Level;
use triple_c_web::machines::leftover;

mod common;

use common::jobs::ended;
use common::log::Log;
use common::proxmox::{FIRST, STORAGE};
use common::rebuild::*;

#[tokio::test]
async fn an_administrator_is_told_of_a_disk_that_nobody_knows() {
    let log = Log::capture(Level::WARN);
    let (site, before) = asked().await;
    let theirs = format!("{STORAGE}:vm-{FIRST}-disk-9");
    let volume = theirs.clone();
    site.proxmox.on_first(
        |call| call.contains("import-from"),
        move |proxmox, _| proxmox.set(FIRST, "unused0", &volume),
    );
    site.proxmox.refuse("import-from", usize::MAX);
    let worker = site.worker();
    assert_eq!(ended(site.pool(), before.system).await.0, "failed");
    worker.stop().await;
    let said = log.take();
    let about: Vec<&str> = said.lines().filter(|line| line.contains(&theirs)).collect();
    assert_eq!(about.len(), 1, "{said}");
    assert!(about[0].contains("ERROR") && about[0].contains("unused0"));
    assert!(about[0].contains(&before.system.0.to_string()));

    // And of a leftover that stays, once for each reason.
    site.proxmox.recover();
    site.proxmox.unset(FIRST, "unused0");
    asks(&site, before.system).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), before.system).await.0, "done");
    worker.stop().await;
    log.take();
    site.proxmox.refuse("delete=", usize::MAX);
    for _ in 0..3 {
        clean_up_is_due(&site).await;
        leftover::once(site.state()).await;
    }
    let said = log.take();
    let about = said
        .lines()
        .filter(|line| line.contains("cannot be destroyed"));
    let about: Vec<&str> = about.collect();
    assert_eq!(about.len(), 1, "{said}");
    assert!(about[0].contains(&before.os), "{said}");
    site.finish().await;
}
