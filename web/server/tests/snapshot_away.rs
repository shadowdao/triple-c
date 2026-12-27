//! Proxmox is gone for good while a snapshot is taken, deleted or gone back to. The job
//! ends by itself, and then the system can be deleted, and forgotten by an administrator.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::machines::MachineTiming;
use triple_c_web::reconcile;
use triple_c_web::snapshots::{SnapshotId, SnapshotState};
use triple_c_web::systems::SystemId;

mod common;

use common::cases::all;
use common::creation::{Site, AWAY};
use common::jobs::{age, ended, expire_leases, HOUR};
use common::machine::{soon, until};
use common::managed::{asks, does, done, is_there, is_waiting, reason, until_it_waits, Does};
use common::proxmox::{never_two_moments, How};
use common::restore::site_of;
use common::snapshots::{asks_to_drop, asks_to_go_back, asks_to_take, failed, run, states, taken};

/// How long Proxmox may be silent: less than an hour.
const LOCK: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    Take,
    Drop,
    Restore,
    /// The machine is between two moments already.
    RestoreAgain,
}

impl What {
    async fn asks(self, site: &Site, system: SystemId, old: SnapshotId) {
        match self {
            What::Take => drop(asks_to_take(site, system).await),
            What::Drop => asks_to_drop(site, system, old).await,
            What::Restore | What::RestoreAgain => asks_to_go_back(site, system, old).await,
        }
    }
}

/// Tries the job until it ends, with an hour between two tries that fail.
async fn ends(site: &Site, system: SystemId, case: &str) -> String {
    let worker = site.worker();
    soon(async {
        while is_waiting(site, system).await {
            if reason(site, system).await.is_some() {
                age(site.pool(), system, HOUR).await;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    worker.stop().await;
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "failed", "{case}");
    error.unwrap()
}

/// As for any other platform that is gone for good.
async fn assert_can_be_forgotten(site: &Site, system: SystemId, case: &str) {
    asks(site, Does::Delete, system).await;
    let worker = site.worker();
    until_it_waits(site, system, "check").await;
    reconcile::once(site.state()).await;
    tokio::time::sleep(AWAY).await;
    reconcile::once(site.state()).await;
    let path = format!("/api/admin/systems/{}/forget", system.0);
    let body = Some(json!({ "name": "box" }));
    let reply = site.admin.send(Method::POST, &path, body).await;
    assert_eq!(reply.status, StatusCode::OK, "{case}: {}", reply.text());
    assert!(!is_there(site, system).await, "{case}");
    worker.stop().await;
}

/// The first call with this in it is the last that Proxmox hears: it does what is asked,
/// or does not even that.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn proxmox_is_gone_for_good_at_each_step() {
    let short = How::Away(Duration::from_millis(1));
    let mut cases = Vec::new();
    for (what, at) in [
        (What::Take, "/permissions"),
        (What::Take, "/snapshot description="),
        (What::Take, "/tasks/UPID"),
        (What::Drop, "/permissions"),
        (What::Drop, "DELETE "),
        (What::Drop, "/tasks/UPID"),
        (What::Restore, "/permissions"),
        (What::Restore, "/status/shutdown"),
        (What::Restore, "/rollback"),
        (What::Restore, "/tasks/UPID"),
        (What::Restore, "/status/start"),
        (What::RestoreAgain, "/permissions"),
        (What::RestoreAgain, "/status/current"),
    ] {
        for how in [short, How::LoseAnswer] {
            cases.push((what, at, how));
        }
    }
    all(
        cases,
        |(what, at, how): (What, &'static str, How)| async move {
            let case = format!("{what:?} {at} {how:?}");
            let site = Site::with(|_| {}, |timing| timing.lock = LOCK).await;
            let system = site.created("box").await;
            let old = taken(&site, system).await;
            if what == What::RestoreAgain {
                assert_eq!(does(&site, Does::Stop, system).await, done());
                run(&site, "UPDATE machines SET restore_unfinished = true").await;
            }
            what.asks(&site, system, old).await;
            site.proxmox.on_first(
                move |call| call.contains(at),
                move |proxmox, n| proxmox.fail_from(n, how),
            );
            let error = ends(&site, system, &case).await;
            let is_marked = site.row(system).await.restore_unfinished;
            // Nobody knows what became of the call.
            let is_unknown = what == What::RestoreAgain || at == "/rollback";
            assert_eq!(is_marked, is_unknown, "{case}");
            if is_marked {
                assert!(!error.contains("Nothing was changed"), "{case}: {error}");
            }
            let states = states(&site, system).await;
            let one_of_old = (old, SnapshotState::Ready);
            assert!(states.contains(&one_of_old), "{case}: {states:?}");
            // One that may be there, or come, is not forgotten.
            let was_asked_for = what == What::Take && at != "/permissions";
            assert_eq!(states.len(), 1 + usize::from(was_asked_for), "{case}");
            if was_asked_for {
                assert_eq!(states[0].1, SnapshotState::Broken, "{case}");
            }
            assert_can_be_forgotten(&site, system, &case).await;
            never_two_moments(&site.proxmox);
            site.finish().await;
            None
        },
    )
    .await;
}

/// Only silence counts. A task may take as long as it takes, whatever is lost in between.
#[tokio::test]
async fn a_task_that_runs_for_hours_is_waited_for() {
    for (what, step) in [(What::Take, "take"), (What::Drop, "drop")] {
        let short = |timing: &mut MachineTiming| {
            timing.task_most = Duration::from_millis(20);
            timing.lock = LOCK;
        };
        let site = Site::with(|_| {}, short).await;
        let system = site.created("box").await;
        let old = taken(&site, system).await;
        site.proxmox.tasks_take(HOUR);
        what.asks(&site, system, old).await;
        let worker = site.worker();
        let says = async |text: &str| {
            soon(async {
                loop {
                    let (at, why) = (site.place(system).await.0, reason(&site, system).await);
                    if at == step && why.is_some_and(|why| why.contains(text)) {
                        break;
                    }
                    assert!(is_waiting(&site, system).await, "{what:?}");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
        };
        for _ in 0..3 {
            says("still running at Proxmox").await;
            age(site.pool(), system, HOUR).await;
            // A try that runs already does not notice, so the next one has to begin.
            let begun = tries(&site).await;
            soon(async {
                while tries(&site).await < begun + 2 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
            let next = site.proxmox.calls().len() + 1;
            let short = How::Away(Duration::from_millis(1));
            site.proxmox.fail_from(next, short);
            says("Proxmox cannot be reached").await;
            site.proxmox.recover();
        }
        assert!(is_waiting(&site, system).await, "{what:?}");
        worker.stop().await;
        site.finish().await;
    }
}

/// Each answer that came begins the time anew, also one to a call that went well.
#[tokio::test]
async fn an_answer_forgets_the_silence_before() {
    for what in [What::Take, What::Restore] {
        let long = |timing: &mut MachineTiming| timing.lock = 10 * MINUTE;
        let (site, system, old) = site_of(Site::with(|_| {}, long).await).await;
        let (step, call) = match what {
            What::Restore => ("roll_back", "/rollback"),
            _ => ("take", "/snapshot description="),
        };
        site.proxmox.on_first(
            move |seen| seen.contains(call),
            |proxmox, n| proxmox.fail_from(n, How::Away(Duration::from_millis(1))),
        );
        what.asks(&site, system, old).await;
        let worker = site.worker();
        until_silent(&site, system, step).await;
        worker.kill().await;
        age(site.pool(), system, 9 * MINUTE).await;
        // The call is taken now, and what follows is not answered again.
        site.proxmox.recover();
        let calls = site.proxmox.calls().len();
        site.proxmox.on_first(
            |call| call.contains("/tasks/UPID"),
            |proxmox, n| proxmox.fail_from(n, How::Away(Duration::from_millis(1))),
        );
        expire_leases(site.pool()).await;
        let worker = site.worker();
        until(|| {
            // Only the next try asks for the task, so the one that made the call is saved.
            let is_made = |seen: &String| seen.contains("/tasks/UPID");
            site.proxmox.calls()[calls..].iter().any(is_made)
        })
        .await;
        until_silent(&site, system, step).await;
        worker.kill().await;
        age(site.pool(), system, 2 * MINUTE).await;
        expire_leases(site.pool()).await;
        let worker = site.worker();
        let begun = tries(&site).await;
        soon(async {
            while tries(&site).await < begun + 3 {
                tokio::time::sleep(Duration::from_millis(5)).await
            }
        })
        .await;
        assert_eq!(site.place(system).await.0, step, "{what:?}");
        site.proxmox.recover();
        assert_eq!(ended(site.pool(), system).await, done(), "{what:?}");
        worker.stop().await;
        site.finish().await;
    }
}

const MINUTE: Duration = Duration::from_secs(60);

async fn tries(site: &Site) -> i32 {
    let query = "SELECT tries FROM jobs WHERE state = 'waiting'";
    let tries = sqlx::query_scalar(query).fetch_one(site.pool());
    tries.await.unwrap()
}

/// The last try of `step` was not answered, and that is saved.
async fn until_silent(site: &Site, system: SystemId, step: &str) {
    soon(async {
        loop {
            let why = reason(site, system).await.unwrap_or_default();
            if site.place(system).await.0 == step && why.contains("Proxmox cannot be reached") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Its VM is not proven to be ours any more, so its deletion has failed. That the owner
/// tries something with a snapshot after that changes nothing about it.
#[tokio::test]
async fn work_on_snapshots_does_not_take_the_forgetting_away() {
    for what in [What::Take, What::Drop, What::Restore] {
        let site = Site::new().await;
        let system = site.created("box").await;
        let old = taken(&site, system).await;
        site.proxmox.set(common::proxmox::FIRST, "tags", "triple-c");
        failed(does(&site, Does::Delete, system).await);
        what.asks(&site, system, old).await;
        failed(common::snapshots::to_the_end(&site, system).await);
        reconcile::once(site.state()).await;
        tokio::time::sleep(AWAY).await;
        reconcile::once(site.state()).await;
        let path = format!("/api/admin/systems/{}/forget", system.0);
        let body = Some(json!({ "name": "box" }));
        let reply = site.admin.send(Method::POST, &path, body).await;
        assert_eq!(reply.status, StatusCode::OK, "{what:?}: {}", reply.text());
        site.finish().await;
    }
}
