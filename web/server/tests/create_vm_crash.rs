//! The service dies at each call that a creation makes to Proxmox, and another
//! goes on with the job.

use std::time::Duration;

use triple_c_web::systems::SystemId;

mod common;

use common::cases::*;
use common::creation::Site;
use common::jobs::{ended, expire_leases, HOUR};
use common::machine::soon;
use common::proxmox::{How, FIRST};

/// When the worker dies.
#[derive(Debug, Clone, Copy)]
enum Dies {
    /// The call is done, and nobody hears it.
    WithoutAnswer,
    /// The call was never made.
    Before,
    /// The answer comes, and there is no time to do much with it.
    WithAnswer,
}

const DEATHS: [Dies; 3] = [Dies::WithoutAnswer, Dies::Before, Dies::WithAnswer];

/// Runs the job until the worker is killed at its `call`-th call, or to the end.
async fn die(site: &Site, system: SystemId, before: usize, call: At, dies: Dies) {
    match dies {
        Dies::WithoutAnswer => call.when(site, before, |p, n| p.fail(n, How::Late(HOUR))),
        Dies::Before => call.when(site, before, |p, n| {
            p.fail(n, How::Away(Duration::from_millis(1)))
        }),
        Dies::WithAnswer => {}
    }
    let worker = site.worker();
    soon(async {
        while call.number(site, before).is_none() && ended_already(site, system).await.is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    worker.kill().await;
    expire_leases(site.pool()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_may_be_the_last() {
    let hit = all(pairs(forward().await, &DEATHS), |(call, dies)| async move {
        let (site, system, before) = asked().await;
        let case = format!("{call:?} {dies:?}");
        die(&site, system, before, call, dies).await;
        let another = site.worker();
        let (state, error) = ended(site.pool(), system).await;
        assert_eq!(state, "done", "{case}: {error:?}");
        another.stop().await;
        let hit = hit(&site, before, call);
        assert_eq!(guests(&site), [FIRST], "{case}");
        site.assert_whole(system, FIRST, &case).await;
        let clones = site.proxmox.calls();
        let clones = clones.iter().filter(|call| kind(call) == FORWARD[0]);
        let most = if matches!(dies, Dies::Before) { 2 } else { 1 };
        assert!(clones.count() <= most, "{case}");
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&FORWARD, &hit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn every_call_of_going_back_may_be_the_last() {
    let hit = all(pairs(back().await, &DEATHS), |(call, dies)| async move {
        let (site, system, before) = about_to_go_back().await;
        let case = format!("{call:?} {dies:?}");
        die(&site, system, before, call, dies).await;
        let another = site.worker();
        assert_removed(&site, system, &case).await;
        another.stop().await;
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&BACK, &hit);
}
