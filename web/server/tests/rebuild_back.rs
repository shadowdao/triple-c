//! Each call that going back from a rebuild makes to Proxmox goes wrong once, and
//! that changes nothing about how it ends.

mod common;

use common::cases::{all, assert_all_hit, hit, ONCE, TASKS};
use common::jobs::ended;
use common::proxmox::How;
use common::rebuild::*;

fn once() -> Vec<How> {
    ONCE.into_iter().chain(TASKS).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_of_going_back_may_go_wrong_once() {
    let hit = all(mixed(back().await, &once()), |(call, how)| async move {
        let (site, before) = about_to_go_back().await;
        let case = format!("{call:?} {how:?}");
        call.when(&site, before.calls, move |p, n| p.fail(n, how));
        let worker = site.worker();
        assert_eq!(ended(site.pool(), before.system).await.0, "failed");
        worker.stop().await;
        assert_old(&site, &before, &case).await;
        let hit = hit(&site, before.calls, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&BACK, &hit);
}
