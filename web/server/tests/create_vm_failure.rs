//! Each call that a creation makes to Proxmox goes wrong, once or from then on.

mod common;

use common::cases::*;
use common::jobs::ended;
use common::proxmox::{How, FIRST};

/// A creation, one call of which goes wrong, is finished all the same.
async fn goes_on(call: At, how: How) -> Option<String> {
    let (site, system, before) = asked().await;
    let case = format!("{call:?} {how:?}");
    call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
    let worker = site.worker();
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "done", "{case}: {error:?}");
    worker.stop().await;
    let hit = hit(&site, before, call);
    let vmids = guests(&site);
    assert_eq!(vmids.len(), 1, "{case}: {vmids:?}");
    site.assert_whole(system, vmids[0], &case).await;
    // Another VMID only after a clone that was killed.
    let is_killed = matches!(how, How::KillTask) && hit.as_deref() == Some(FORWARD[0]);
    assert_eq!(vmids[0], FIRST + u32::from(is_killed), "{case}");
    site.finish().await;
    hit
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_may_go_wrong_once() {
    let cases = pairs(forward().await, &ONCE);
    let hit = all(cases, |(call, how)| goes_on(call, how)).await;
    assert_all_hit(&FORWARD, &hit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_task_may_fail_or_be_killed_once() {
    let cases = pairs(forward().await, &TASKS);
    let hit = all(cases, |(call, how)| goes_on(call, how)).await;
    assert_all_hit(&FORWARD, &hit);
}
