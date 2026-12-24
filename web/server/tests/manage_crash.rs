//! The service dies at each call that a start, a stop or a deletion makes to
//! Proxmox, and another goes on with the job.

mod common;

use common::cases::{all, assert_all_hit, hit, pairs};
use common::managed::*;

async fn may_die(what: Does) {
    let hit = all(
        pairs(calls(what).await, &DEATHS),
        move |(call, dies)| async move {
            let (site, system, before) = asked(what).await;
            let case = format!("{call:?} {dies:?}");
            die(&site, system, before, call, dies).await;
            let another = site.worker();
            assert_done(&site, what, system, &case).await;
            another.stop().await;
            let hit = hit(&site, before, call);
            site.finish().await;
            hit
        },
    )
    .await;
    assert_all_hit(changes_of(what), &hit);
}

mod every_call_may_be_the_last {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn of_a_start() {
        may_die(Does::Start).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn of_a_stop() {
        may_die(Does::Stop).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn of_a_deletion() {
        may_die(Does::Delete).await;
    }
}
