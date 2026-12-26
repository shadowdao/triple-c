//! Creations that are given up halfway, and what is left of them.

use std::time::Duration;

mod common;

use common::cases::*;
use common::jobs::{age, ended, HOUR};
use common::machine::soon;
use common::ports::{add_used_port, count};
use common::proxmox::How;

/// From the `call`-th call on everything goes wrong, until the job goes back.
async fn leaves_nothing(call: At, how: How) -> Option<String> {
    let (site, system, before) = asked().await;
    let case = format!("from {call:?} {how:?}");
    // Its owner need not wait for it with that.
    add_used_port(site.pool(), site.setup.ann, system).await;
    call.when(&site, before, move |proxmox, n| proxmox.fail_from(n, how));
    let worker = site.worker();
    let state = soon(async {
        loop {
            if let Some(state) = ended_already(&site, system).await {
                return state;
            }
            if is_back(&site, system).await {
                break;
            }
            // What nobody counts goes on until the step's time is over.
            let begun = call.number(&site, before);
            if begun.is_some_and(|begun| site.proxmox.calls().len() > begun + 20) {
                age(site.pool(), system, HOUR).await;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        site.proxmox.recover();
        ended(site.pool(), system).await.0
    })
    .await;
    worker.stop().await;
    let hit = hit(&site, before, call);
    if state == "done" {
        // It had asked for all it needed before that.
        assert!(site.row(system).await.data_ready, "{case}");
    } else {
        match site.row(system).await.vmid {
            // What is left of the clone was not seen to be gone.
            Some(vmid) => {
                assert!(is_ruin(&site, vmid.get()), "{case}");
                assert!(site.row(system).await.address.is_some(), "{case}");
                assert_eq!(site.good_credentials(system).await, 0, "{case}");
            }
            None => site.assert_nothing(system, &case).await,
        }
        assert_eq!(guests(&site), [0; 0], "{case}");
        assert_eq!(site.shown(system).await["state"], "failed", "{case}");
        assert_eq!(count(site.pool(), system).await, (1, 0, 0), "{case}");
    }
    site.finish().await;
    hit
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_failure_leaves_nothing() {
    let how = [How::Refuse(500), How::Refuse(403), How::LoseAnswer];
    let hit = all(pairs(forward().await, &how), |(call, how)| {
        leaves_nothing(call, how)
    })
    .await;
    assert_all_hit(&FORWARD, &hit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_failure_of_tasks_leaves_nothing() {
    let hit = all(pairs(forward().await, &TASKS), |(call, how)| {
        leaves_nothing(call, how)
    })
    .await;
    assert_all_hit(&FORWARD, &hit);
}
