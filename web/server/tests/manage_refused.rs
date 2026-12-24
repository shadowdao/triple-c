//! A call that a start, a stop or a deletion makes to Proxmox goes wrong, and
//! the job is still done.

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At, ONCE, TASKS};
use common::managed::*;
use common::proxmox::How;

async fn may_go_wrong(what: Does) {
    // Everything that can happen to a call that changes something, and to each of
    // the others whether it is known that nothing was done.
    let how = [&ONCE[..], &TASKS[..]].concat();
    let (first, each): (Vec<At>, Vec<At>) = calls(what)
        .await
        .into_iter()
        .partition(|call| matches!(call, At::First(_)));
    let mut cases = pairs(first, &how);
    cases.extend(pairs(each, &[How::Refuse(500), How::LoseAnswer]));
    let hit = all(cases, move |(call, how)| async move {
        let (site, system, before) = asked(what).await;
        let case = format!("{call:?} {how:?}");
        call.when(&site, before, move |p, n| p.fail(n, how));
        let worker = site.worker();
        assert_done(&site, what, system, &case).await;
        worker.stop().await;
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(changes_of(what), &hit);
}

mod every_call_may_go_wrong_once {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn of_a_start() {
        may_go_wrong(Does::Start).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn of_a_stop() {
        may_go_wrong(Does::Stop).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn of_a_deletion() {
        may_go_wrong(Does::Delete).await;
    }
}
