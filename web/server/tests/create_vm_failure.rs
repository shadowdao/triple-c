//! Each call that a creation makes to Proxmox goes wrong once.

mod common;

use common::cases::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_may_go_wrong_once() {
    let cases = pairs(forward().await, &ONCE);
    let hit = all(cases, |(call, how)| goes_on(call, how)).await;
    assert_all_hit(&FORWARD, &hit);
}
