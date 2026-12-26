//! Taking and deleting a snapshot, interrupted or refused something at each of their calls
//! to Proxmox: exactly one is taken, and what is deleted is gone.

use triple_c_web::snapshots::{SnapshotId, SnapshotState};
use triple_c_web::systems::SystemId;

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At, ONCE};
use common::creation::Site;
use common::jobs::ended;
use common::managed::{die, done, DEATHS};
use common::proxmox::{How, FIRST};
use common::snapshots::{
    asked, asks_to_drop, asks_to_take, failed, name, rows, states, taken, there, to_the_end,
};

const TAKE: &str = "POST nodes/node1/qemu/n/snapshot";

/// How many calls the job makes, and the first that asks for the snapshot.
async fn calls_of_taking() -> Vec<At> {
    let site = Site::new().await;
    let system = site.created("box").await;
    asks_to_take(&site, system).await;
    let before = site.proxmox.calls().len();
    assert_eq!(to_the_end(&site, system).await, done());
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    At::all(calls, &[TAKE])
}

async fn assert_one(site: &Site, system: SystemId, id: SnapshotId, case: &str) {
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "done", "{case}: {error:?}");
    let ready = [(id, SnapshotState::Ready)];
    assert_eq!(states(site, system).await, ready, "{case}");
    assert_eq!(there(site), [name(id)], "{case}");
    assert!(!site.proxmox.config(FIRST).contains_key("lock"), "{case}");
    assert!(site.proxmox.is_running(FIRST), "{case}");
    assert_eq!(site.shown(system).await["state"], "running", "{case}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_crash_at_any_point_takes_exactly_one() {
    let cases = pairs(calls_of_taking().await, &DEATHS);
    let hit = all(cases, |(call, dies)| async move {
        let site = Site::new().await;
        let system = site.created("box").await;
        let id = asks_to_take(&site, system).await;
        let before = site.proxmox.calls().len();
        die(&site, system, before, call, dies).await;
        let worker = site.worker();
        assert_one(&site, system, id, &format!("{call:?} {dies:?}")).await;
        worker.stop().await;
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[TAKE], &hit);
}

/// The answer to one call goes wrong. Only what was refused is not asked for again.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_answer_that_goes_wrong_takes_exactly_one() {
    let cases = pairs(calls_of_taking().await, &ONCE);
    let hit = all(cases, |(call, how)| async move {
        let site = Site::new().await;
        let system = site.created("box").await;
        let id = asks_to_take(&site, system).await;
        let before = site.proxmox.calls().len();
        call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
        let ended = to_the_end(&site, system).await;
        let case = format!("{call:?} {how:?}");
        let hit = hit(&site, before, call);
        let was_refused = matches!(how, How::Refuse(status) if status != 595);
        if hit.as_deref() == Some(TAKE) && was_refused {
            failed(ended);
            assert_eq!(asked(&site, before).len(), 1, "{case}");
            assert_eq!(rows(&site, system).await, [], "{case}");
            assert_eq!(there(&site), [""; 0], "{case}");
        } else {
            assert_one(&site, system, id, &case).await;
        }
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&[TAKE], &hit);
}

/// Of two snapshots the older one is to be deleted. The other stays.
async fn about_to_drop() -> (Site, SystemId, SnapshotId, SnapshotId) {
    let site = Site::new().await;
    let system = site.created("box").await;
    let old = taken(&site, system).await;
    let new = taken(&site, system).await;
    asks_to_drop(&site, system, old).await;
    (site, system, old, new)
}

async fn calls_of_dropping() -> Vec<At> {
    let (site, system, ..) = about_to_drop().await;
    let before = site.proxmox.calls().len();
    assert_eq!(to_the_end(&site, system).await, done());
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    At::all(calls, &[])
}

/// Their kind has the name of a snapshot in it.
fn is_drop(hit: Option<&str>) -> bool {
    hit.is_some_and(|kind| kind.starts_with("DELETE "))
}

fn assert_no_force(site: &Site, before: usize, case: &str) {
    let calls = asked(site, before);
    let forced = calls.iter().any(|call| call.contains("force"));
    assert!(!calls.is_empty() && !forced, "{case}: {calls:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_crash_at_any_point_deletes_only_that_one() {
    let cases = pairs(calls_of_dropping().await, &DEATHS);
    let hit = all(cases, |(call, dies)| async move {
        let (site, system, _, new) = about_to_drop().await;
        let before = site.proxmox.calls().len();
        die(&site, system, before, call, dies).await;
        let worker = site.worker();
        let case = format!("{call:?} {dies:?}");
        assert_one(&site, system, new, &case).await;
        worker.stop().await;
        assert_no_force(&site, before, &case);
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert!(hit.iter().any(|kind| is_drop(Some(kind))), "{hit:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_answer_that_goes_wrong_deletes_only_that_one() {
    let cases = pairs(calls_of_dropping().await, &ONCE);
    let hit = all(cases, |(call, how)| async move {
        let (site, system, old, new) = about_to_drop().await;
        let before = site.proxmox.calls().len();
        call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
        let ended = to_the_end(&site, system).await;
        let case = format!("{call:?} {how:?}");
        let hit = hit(&site, before, call);
        assert_no_force(&site, before, &case);
        let was_refused = matches!(how, How::Refuse(status) if status != 595);
        if is_drop(hit.as_deref()) && was_refused {
            failed(ended);
            assert_eq!(asked(&site, before).len(), 1, "{case}");
            let ready = SnapshotState::Ready;
            let both = [(new, ready), (old, ready)];
            assert_eq!(states(&site, system).await, both, "{case}");
        } else {
            assert_one(&site, system, new, &case).await;
        }
        site.finish().await;
        hit
    })
    .await;
    assert!(hit.iter().any(|kind| is_drop(Some(kind))), "{hit:?}");
}
