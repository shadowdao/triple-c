//! Going back to a snapshot, interrupted or refused something at each of its calls before
//! the one that matters: nothing is lost, and the system runs again.

use std::time::Duration;

use triple_c_web::machines::{Power, Wanted};
use triple_c_web::reconcile;
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At, ONCE};
use common::creation::Site;
use common::jobs::{age, ended, HOUR};
use common::machine::until;
use common::managed::{die, does, done, is_waiting, reason, Dies, Does, DEATHS};
use common::proxmox::{never_two_moments, How, FIRST};
use common::rebuild::mixed;
use common::restore::{assert_all_bytes, assert_as_before, site_of};
use common::snapshots::{asks_to_go_back, failed, to_the_end};

const SHUTDOWN: &str = "POST nodes/node1/qemu/n/status/shutdown";
const START: &str = "POST nodes/node1/qemu/n/status/start";

/// The job is asked for, and how many calls there were before it.
async fn asked() -> (Site, SystemId, SnapshotId, usize) {
    let (site, system, id) = site_of(Site::new().await).await;
    asks_to_go_back(&site, system, id).await;
    let before = site.proxmox.calls().len();
    (site, system, id, before)
}

async fn calls() -> Vec<At> {
    let (site, system, id, before) = asked().await;
    failed(to_the_end(&site, system).await);
    assert_as_before(&site, system, id, "").await;
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    At::all(calls, &[SHUTDOWN, START])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_crash_at_any_point_leaves_it_as_it_was() {
    let cases = pairs(calls().await, &DEATHS);
    let hit = all(cases, |(call, dies): (At, Dies)| async move {
        let (site, system, id, before) = asked().await;
        die(&site, system, before, call, dies).await;
        let worker = site.worker();
        assert_as_before(&site, system, id, &format!("{call:?} {dies:?}")).await;
        worker.stop().await;
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[SHUTDOWN, START], &hit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_answer_that_goes_wrong_leaves_it_as_it_was() {
    let cases = mixed(calls().await, &ONCE);
    let hit = all(cases, |(call, how): (At, How)| async move {
        let (site, system, id, before) = asked().await;
        call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
        to_the_end(&site, system).await;
        assert_as_before(&site, system, id, &format!("{call:?} {how:?}")).await;
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[SHUTDOWN, START], &hit);
}

/// Proxmox stays away at any point. The job ends by itself, the machine is not marked, and
/// its owner can start it once Proxmox is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn proxmox_away_for_an_hour_loses_nothing() {
    let hit = all(calls().await, |call: At| async move {
        let (site, system, _, before) = asked().await;
        let case = format!("{call:?}");
        call.when(&site, before, |proxmox, n| {
            proxmox.fail_from(n, How::Away(Duration::from_millis(1)))
        });
        let worker = site.worker();
        let limit = tokio::time::Instant::now() + Duration::from_secs(40);
        while is_waiting(&site, system).await {
            assert!(
                tokio::time::Instant::now() < limit,
                "{case}: it does not end"
            );
            if reason(&site, system).await.is_some() {
                age(site.pool(), system, HOUR).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        worker.stop().await;
        failed(ended(site.pool(), system).await);
        let hit = hit(&site, before, call);
        site.proxmox.recover();
        until(|| site.proxmox.is_idle()).await;
        assert!(!site.row(system).await.restore_unfinished, "{case}");
        reconcile::once(site.state()).await;
        let row = site.row(system).await;
        let is_running = site.proxmox.is_running(FIRST);
        assert_eq!(row.power == Some(Power::Running), is_running, "{case}");
        let wanted = row.wanted == Wanted::Running;
        assert_eq!(wanted, is_running, "{case}");
        assert_eq!(does(&site, Does::Start, system).await, done(), "{case}");
        assert_all_bytes(&site, &case);
        never_two_moments(&site.proxmox);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[SHUTDOWN, START], &hit);
}
