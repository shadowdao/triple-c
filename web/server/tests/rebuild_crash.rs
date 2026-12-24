//! The service dies at each call that a rebuild makes to Proxmox, and another
//! goes on with the job.

mod common;

use common::cases::{all, assert_all_hit, hit};
use common::jobs::ended;
use common::rebuild::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_may_be_the_last() {
    let hit = all(mixed(forward().await, &DEATHS), |(call, dies)| async move {
        let (site, before) = asked().await;
        let case = format!("{call:?} {dies:?}");
        die(&site, &before, call, dies).await;
        let another = site.worker();
        let ended = ended(site.pool(), before.system).await;
        assert_eq!(ended, ("done".into(), None), "{case}");
        another.stop().await;
        assert_new(&site, &before, &case).await;
        let hit = hit(&site, before.calls, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&FORWARD, &hit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_of_going_back_may_be_the_last() {
    let hit = all(mixed(back().await, &DEATHS), |(call, dies)| async move {
        let (site, before) = about_to_go_back().await;
        let case = format!("{call:?} {dies:?}");
        die(&site, &before, call, dies).await;
        let another = site.worker();
        let (state, error) = ended(site.pool(), before.system).await;
        assert_eq!(state, "failed", "{case}");
        assert!(error.unwrap().contains("verify"), "{case}");
        another.stop().await;
        assert_old(&site, &before, &case).await;
        let hit = hit(&site, before.calls, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&BACK, &hit);
}
