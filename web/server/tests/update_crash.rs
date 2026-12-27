//! An update that is interrupted, or gets no good answer, at each of its calls to the kit
//! and to Proxmox: it is installed exactly once.

use triple_c_web::systems::SystemId;

mod common;

use common::cases::{all, assert_all_hit, go_to, hit, pairs, At};
use common::creation::Site;
use common::jobs::{ended, expire_leases};
use common::kit::{Stage, Trouble};
use common::machine::soon;
use common::managed::{die, is_waiting, DEATHS};
use common::proxmox::{How, FIRST};
use common::updates::{
    asks_to_update, goes_to, known, plays, site, switched, until_waits_for, updated,
};

/// How often the kit is asked when all goes well.
async fn questions() -> usize {
    let (site, system) = site().await;
    assert_eq!(updated(&site, system).await.0, "done");
    let count = site.setup.fake.tmux().kit.asked.len();
    site.finish().await;
    // A few more than there were this time.
    count + 3
}

async fn assert_updated(site: &Site, system: SystemId, case: &str) {
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "done", "{case}: {error:?}");
    let runs = {
        let tmux = site.setup.fake.tmux();
        assert_eq!(tmux.kit.installed, 1, "{case}: {:?}", tmux.kit.asked);
        tmux.kit.runs.len()
    };
    assert_eq!(runs, 1, "{case}");
    let known = known(site, system).await;
    assert!(known.updated_at.is_some(), "{case}");
    assert_eq!(known.failure, None, "{case}");
    assert!(site.proxmox.is_running(FIRST), "{case}");
    assert_eq!(site.shown(system).await["state"], "running", "{case}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn no_answer_is_asked_again() {
    let bad = [
        Trouble::Code(125),
        Trouble::Says("{\"kit\":1,\"boot\":\"00"),
        Trouble::Says(""),
        Trouble::Lost,
    ];
    let calls = 1..=questions().await;
    let cases = calls.flat_map(|call| bad.map(|bad| (call, bad))).collect();
    let verbs = all(cases, |(call, trouble)| async move {
        let (site, system) = site().await;
        site.setup.fake.tmux().kit.breaks = Some((call, trouble));
        asks_to_update(&site, system).await;
        let worker = site.worker();
        assert_updated(&site, system, &format!("{call} {trouble:?}")).await;
        worker.stop().await;
        assert_eq!(switched(&site), (0, 0));
        let asked = site.setup.fake.tmux().kit.asked.clone();
        site.finish().await;
        asked.get(call - 1).map(|call| call[0].clone())
    })
    .await;
    let expected = ["check", "prepare", "run", "state"];
    assert_eq!(verbs.into_iter().collect::<Vec<_>>(), expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_service_stops_at_every_step() {
    let calls = 1..=questions().await;
    let how = [None, Some(Trouble::Lost)];
    let cases = calls.flat_map(|call| how.map(|how| (call, how))).collect();
    all(cases, |(call, trouble)| async move {
        let (site, system) = site().await;
        site.setup.fake.tmux().kit.breaks = trouble.map(|trouble| (call, trouble));
        asks_to_update(&site, system).await;
        let worker = site.worker();
        let count = || site.setup.fake.tmux().kit.asked.len();
        soon(async {
            while count() < call && is_waiting(&site, system).await {
                tokio::time::sleep(std::time::Duration::from_micros(200)).await;
            }
        })
        .await;
        worker.kill().await;
        expire_leases(site.pool()).await;
        let worker = site.worker();
        assert_updated(&site, system, &format!("{call} {trouble:?}")).await;
        worker.stop().await;
        assert_eq!(switched(&site), (0, 0));
        site.finish().await;
        None
    })
    .await;
}

const CHANGES: [&str; 2] = [
    "POST nodes/node1/qemu/n/status/shutdown",
    "POST nodes/node1/qemu/n/status/start",
];

/// A system that gives no sign, whose job is about to switch it off and on. Nobody works on
/// it. Its start has repaired it.
async fn about_to_switch() -> (Site, SystemId, usize) {
    let (site, system) = site().await;
    plays(&site, &[&[Stage::Installing]]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    worker.kill().await;
    expire_leases(site.pool()).await;
    goes_to(&site, Stage::Ended("ok", Some(0)));
    go_to(&site, "forward", "back").await;
    let before = site.proxmox.calls().len();
    (site, system, before)
}

async fn calls_of_switching() -> Vec<At> {
    let (site, system, before) = about_to_switch().await;
    let worker = site.worker();
    assert_updated(&site, system, "nothing goes wrong").await;
    worker.stop().await;
    assert_eq!(switched(&site), (1, 1));
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    At::all(calls, &CHANGES)
}

/// The rest is the same as for every other job, see `tests/manage_crash.rs`.
const BAD: [How; 3] = [How::Refuse(500), How::Refuse(403), How::LoseAnswer];

/// Its first start is its creation's.
fn assert_started_once(site: &Site, case: &str) {
    assert_eq!(site.proxmox.started_with().len(), 2, "{case}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_crash_at_any_point_switches_it_on_once() {
    let cases = pairs(calls_of_switching().await, &DEATHS);
    let hit = all(cases, |(call, dies)| async move {
        let (site, system, before) = about_to_switch().await;
        die(&site, system, before, call, dies).await;
        let worker = site.worker();
        let case = format!("{call:?} {dies:?}");
        assert_updated(&site, system, &case).await;
        worker.stop().await;
        assert_started_once(&site, &case);
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&CHANGES, &hit);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_answer_that_goes_wrong_switches_it_on_once() {
    let cases = pairs(calls_of_switching().await, &BAD);
    let hit = all(cases, |(call, how)| async move {
        let (site, system, before) = about_to_switch().await;
        call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
        let worker = site.worker();
        let case = format!("{call:?} {how:?}");
        assert_updated(&site, system, &case).await;
        worker.stop().await;
        assert_started_once(&site, &case);
        let hit = hit(&site, before, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&CHANGES, &hit);
}
