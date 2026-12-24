//! Each task that a creation starts at Proxmox fails or is killed once.

mod common;

use common::cases::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_task_may_fail_or_be_killed_once() {
    let cases = pairs(forward().await, &TASKS);
    let hit = all(cases, |(call, how)| goes_on(call, how)).await;
    assert_all_hit(&FORWARD, &hit);
}
