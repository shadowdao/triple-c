//! Something goes wrong while a failed creation is undone.

mod common;

use common::cases::*;
use common::proxmox::How;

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
