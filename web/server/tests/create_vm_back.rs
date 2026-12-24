//! Something goes wrong while a failed creation is undone, or somebody else is at
//! work on the same VM.

use std::time::Duration;

use triple_c_web::systems::SystemId;

mod common;

use common::cases::*;
use common::creation::Site;
use common::jobs::ended;
use common::machine::soon;
use common::proxmox::{How, FIRST};

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_of_going_back_may_go_wrong_once() {
    let how: Vec<How> = ONCE.into_iter().chain(TASKS).collect();
    let hit = all(pairs(back().await, &how), |(call, how)| async move {
        let (site, system, before) = about_to_go_back().await;
        let case = format!("{call:?} {how:?}");
        call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
        let worker = site.worker();
        assert_removed(&site, system, &case).await;
        worker.stop().await;
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&BACK, &hit);
}

/// Somebody else is at work on the VM from the `call`-th call on, for a while.
#[derive(Debug, Clone, Copy)]
enum Busy {
    /// Holds the lock file: tasks fail.
    File,
    /// Has set a lock in the configuration, as a backup does.
    Backup,
}

async fn waits(site: &Site, system: SystemId, before: usize, call: At, busy: Busy) {
    let lock = move |site: &common::proxmox::FakeProxmox, on| match busy {
        Busy::File => site.hold_lock(FIRST, on),
        // Not before there is a VM.
        Busy::Backup if !site.config(FIRST).contains_key("scsi0") => {}
        Busy::Backup if on => site.set(FIRST, "lock", "backup"),
        Busy::Backup => site.unset(FIRST, "lock"),
    };
    call.when(site, before, move |proxmox, n| {
        proxmox.meanwhile(n, move |proxmox| lock(proxmox, true))
    });
    let worker = site.worker();
    let is_long = || {
        let begun = call.number(site, before);
        begun.is_some_and(|begun| site.proxmox.calls().len() >= begun + 40)
    };
    soon(async {
        while !is_long() && ended_already(site, system).await.is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    // It waits, and neither goes back nor destroys anything.
    lock(&site.proxmox, false);
    ended(site.pool(), system).await;
    worker.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn somebody_elses_lock_makes_every_call_wait() {
    let cases = pairs(forward().await, &[Busy::File, Busy::Backup]);
    all(cases, |(call, busy)| async move {
        let (site, system, before) = asked().await;
        let case = format!("{call:?} {busy:?}");
        waits(&site, system, before, call, busy).await;
        assert_eq!(
            ended(site.pool(), system).await,
            ("done".into(), None),
            "{case}"
        );
        assert_eq!(guests(&site), [FIRST], "{case}");
        site.assert_whole(system, FIRST, &case).await;
        site.finish().await;
        None
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn somebody_elses_lock_makes_going_back_wait() {
    let cases = pairs(back().await, &[Busy::File, Busy::Backup]);
    all(cases, |(call, busy)| async move {
        let (site, system, before) = about_to_go_back().await;
        waits(&site, system, before, call, busy).await;
        assert_removed(&site, system, &format!("{call:?} {busy:?}")).await;
        site.finish().await;
        None
    })
    .await;
}
