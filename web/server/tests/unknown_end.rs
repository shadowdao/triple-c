//! Calls that begin a task at Proxmox, and whose end nobody knows. An answer of 500 is no
//! proof that nothing began: Proxmox lets the task go, and only then writes its list of
//! tasks (`fork_worker` in `RESTEnvironment.pm`). If that fails, the task runs all the same,
//! and the list does not show it.

use std::time::Duration;

use axum::http::Method;
use axum::http::Method;
use triple_c_web::jobs::JobTiming;
use triple_c_web::machines::MachineTiming;
use triple_c_web::reconcile;
use triple_c_web::snapshots::{SnapshotId, SnapshotState};
use triple_c_web::systems::SystemId;

mod common;

use common::cases::{kind, FORWARD};
use common::creation::Site;
use common::jobs::{ended, quick};
use common::machine::until;
use common::managed::{assert_deleted, does, done, until_it_waits, Does};
use common::proxmox::{How, Snaps, FIRST};
use common::restore::{
    assert_as_before, assert_between, assert_went_back, both, bytes, site_of, stops_after_the_call,
    times, write, SINCE, THEN,
};
use common::snapshots::{
    asks_to_drop, asks_to_go_back, asks_to_take, failed, goes_back, name, states, taken, there,
};

const ROLLBACK: &str = "/rollback";
const START: &str = "/status/start";
/// What Proxmox writes at the end of another rollback.
const LATER: &str = "00000000-0000-4000-8000-000000008299";
const TAKE: &str = "/snapshot description=";

async fn a_site() -> (Site, SystemId, SnapshotId) {
    site_of(Site::new().await).await
}

/// The same with a VM that has no `vmgenid`, or one that Proxmox never changes.
async fn without_generation(value: Option<&str>) -> (Site, SystemId, SnapshotId) {
    let site = Site::new().await;
    let system = site.created("box").await;
    match value {
        Some(value) => site.proxmox.set(FIRST, "vmgenid", value),
        None => site.proxmox.unset(FIRST, "vmgenid"),
    }
    write(&site, THEN);
    let id = taken(&site, system).await;
    write(&site, SINCE);
    (site, system, id)
}

/// The first such call has this end.
fn first(site: &Site, text: &'static str, how: How) {
    site.proxmox.on_first(
        move |call| call.contains(text),
        move |proxmox, n| proxmox.fail(n, how),
    );
}

/// To the end of the job. A task takes less than the time in which a call without an answer
/// may still have its effect.
async fn goes_on(site: &Site, system: SystemId) -> (String, Option<String>) {
    let call = Duration::from_secs(2);
    let worker = site.worker_with(JobTiming { call, ..quick() });
    let ended = ended(site.pool(), system).await;
    worker.stop().await;
    ended
}

#[tokio::test]
async fn no_5xx_is_a_refusal() {
    for status in [500, 502, 503, 504, 505, 599] {
        let (site, system, id) = a_site().await;
        first(&site, ROLLBACK, How::Refuse(status));
        assert_eq!(goes_back(&site, system, id).await, done(), "{status}");
        assert_went_back(&site, system, id, true, "").await;
        assert_eq!(times(&site, 0, ROLLBACK), 2, "{status}");
        site.finish().await;
    }
    // Without a generation too: such a refusal comes before there is a task.
    for status in [400, 401, 403, 501] {
        let (site, system, id) = without_generation(None).await;
        first(&site, ROLLBACK, How::Refuse(status));
        failed(goes_back(&site, system, id).await);
        assert_as_before(&site, system, id, &format!("{status}")).await;
        assert_eq!(times(&site, 0, ROLLBACK), 1, "{status}");
        site.finish().await;
    }
}

#[tokio::test]
async fn a_way_back_that_the_list_of_tasks_does_not_show() {
    let (site, system, id) = a_site().await;
    asks_to_go_back(&site, system, id).await;
    first(&site, ROLLBACK, How::LoseTask(500));
    assert_eq!(goes_on(&site, system).await, done());
    assert_went_back(&site, system, id, true, "").await;
    // The new generation says that it went back.
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    site.finish().await;

    // It is cut off, and an administrator unlocks the machine later.
    let (site, system, id) = a_site().await;
    let starts = times(&site, 0, START);
    asks_to_go_back(&site, system, id).await;
    site.proxmox.cut_next_task_after(1);
    first(&site, ROLLBACK, How::LoseTask(500));
    failed(goes_on(&site, system).await);
    site.proxmox.unlock(FIRST);
    reconcile::once(site.state()).await;
    assert_between(&site, system, starts, "cut").await;
    assert_eq!(goes_back(&site, system, id).await, done());
    assert_went_back(&site, system, id, false, "again").await;
    site.finish().await;
}

#[tokio::test]
async fn no_call_is_made_for_ever() {
    let (site, system, id) = a_site().await;
    let starts = times(&site, 0, START);
    site.proxmox.refuse(ROLLBACK, usize::MAX);
    failed(goes_back(&site, system, id).await);
    assert_between(&site, system, starts, "").await;
    assert_eq!(times(&site, 0, ROLLBACK), 3);
    assert_eq!(bytes(&site), both(SINCE));
    site.finish().await;

    for how in [
        How::Refuse(500),
        How::Refuse(504),
        How::Refuse(595),
        How::Garble,
    ] {
        let site = Site::new().await;
        let system = site.created("box").await;
        // An answer that makes no sense comes from a call that was made.
        let is_made = matches!(how, How::Garble);
        let id = asks_to_take(&site, system).await;
        site.proxmox.fail_each(TAKE, how);
        let end = goes_on(&site, system).await;
        match is_made {
            true => assert_eq!((end, times(&site, 0, TAKE)), (done(), 1)),
            false => {
                failed(end);
                assert_eq!(times(&site, 0, TAKE), 3, "{how:?}");
                // It may still come.
                let broken = [(id, SnapshotState::Broken)];
                assert_eq!(states(&site, system).await, broken, "{how:?}");
            }
        }
        site.finish().await;
    }

    let site = Site::new().await;
    let system = site.created("box").await;
    let id = taken(&site, system).await;
    asks_to_drop(&site, system, id).await;
    site.proxmox.refuse("DELETE", usize::MAX);
    failed(goes_on(&site, system).await);
    assert_eq!(times(&site, 0, "DELETE"), 3);
    assert_eq!(states(&site, system).await, [(id, SnapshotState::Ready)]);
    site.finish().await;
}

#[tokio::test]
async fn a_snapshot_that_the_list_of_tasks_does_not_show() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let id = asks_to_take(&site, system).await;
    site.proxmox.tasks_take(Duration::from_millis(500));
    first(&site, TAKE, How::LoseTask(500));
    assert_eq!(goes_on(&site, system).await, done());
    assert_eq!(times(&site, 0, TAKE), 1);
    assert_eq!(states(&site, system).await, [(id, SnapshotState::Ready)]);
    assert_eq!(there(&site), [name(id)]);

    let before = site.proxmox.calls().len();
    asks_to_drop(&site, system, id).await;
    first(&site, "DELETE", How::LoseTask(500));
    assert_eq!(goes_on(&site, system).await, done());
    assert_eq!(times(&site, before, "DELETE"), 1);
    assert_eq!(states(&site, system).await, []);
    assert_eq!(there(&site), [""; 0]);
    site.finish().await;
}

/// The last thing that a rollback does takes the lock away. If there is an error after
/// that, all of the work since is gone, and nothing but the generation says so.
#[tokio::test]
async fn an_error_after_everything_went_back() {
    for text in ["something new", "got timeout"] {
        let (site, system, id) = a_site().await;
        site.proxmox.fail_next_rollback_after_all(text);
        assert_eq!(goes_back(&site, system, id).await, done(), "{text}");
        assert_went_back(&site, system, id, true, text).await;
        assert_eq!(times(&site, 0, ROLLBACK), 1, "{text}");
        site.finish().await;
    }
    // Then nobody can say what became of the disks.
    for value in [None, Some("0")] {
        let (site, system, id) = without_generation(value).await;
        let starts = times(&site, 0, START);
        site.proxmox.fail_next_rollback_after_all("something new");
        failed(goes_back(&site, system, id).await);
        assert_between(&site, system, starts, "").await;
        assert_eq!(goes_back(&site, system, id).await, done());
        assert_went_back(&site, system, id, false, "").await;
        site.finish().await;
    }
}

/// Somebody else went back meanwhile, and not to this snapshot.
#[tokio::test]
async fn another_generation_is_not_always_ours() {
    // Also if the task says that it has changed nothing: whoever did it may have been cut off.
    for says in [None, Some("VM is locked (backup)")] {
        let (site, system, id) = a_site().await;
        let starts = times(&site, 0, START);
        if let Some(says) = says {
            site.proxmox.fail_next_task(0, says);
        }
        site.proxmox.on_first(
            |call| call.contains(ROLLBACK),
            move |proxmox, n| {
                proxmox.meanwhile(n, |proxmox| {
                    proxmox.set(FIRST, "vmgenid", LATER);
                    proxmox.set(FIRST, "parent", "another");
                });
                if says.is_none() {
                    proxmox.fail(n, How::Refuse(500));
                }
            },
        );
        failed(goes_back(&site, system, id).await);
        assert_between(&site, system, starts, "").await;
        assert_eq!(times(&site, 0, ROLLBACK), 1);
        site.finish().await;
    }
}

/// Another rollback to the same one runs, such as an administrator's. It is waited for.
#[tokio::test]
async fn a_rollback_that_runs_after_the_first_is_waited_for() {
    let (site, system, id) = a_site().await;
    site.proxmox
        .fail_next_rollback_after_all("cannot write: Input/output error");
    stops_after_the_call(&site, system, id).await;
    site.proxmox.set(FIRST, "lock", "rollback");
    let worker = site.worker();
    until_it_waits(&site, system, "check").await;
    let ann = site.setup.ann().await;
    let path = format!("/api/systems/{}/start", system.0);
    let reply = ann.send(Method::POST, &path, None).await;
    let said = reply.text();
    assert!(said.contains("is being taken back"), "{said}");
    assert!(!said.contains("backup"), "{said}");
    let ann = site.setup.ann().await;
    let path = format!("/api/systems/{}/start", system.0);
    let reply = ann.send(Method::POST, &path, None).await;
    let said = reply.text();
    assert!(said.contains("is being taken back"), "{said}");
    assert!(!said.contains("backup"), "{said}");
    // The last write of a rollback does both.
    site.proxmox.set(FIRST, "vmgenid", LATER);
    site.proxmox.unlock(FIRST);
    assert_went_back(&site, system, id, true, "").await;
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    worker.stop().await;
    site.finish().await;
}

/// It was cut off too, and an administrator unlocks the VM while it is waited for. One disk may
/// be of now. Its lock may be seen only before `check`, or in it.
#[tokio::test]
async fn another_rollback_that_was_cut_off_is_not_taken_for_done() {
    for (is_seen_at_check, has_generation) in [(false, true), (true, true), (true, false)] {
        let case = format!("{is_seen_at_check} {has_generation}");
        let (site, system, id) = a_site().await;
        let before = times(&site, 0, START);
        if !is_seen_at_check {
            site.proxmox
                .fail_next_rollback_after_all("cannot write: Input/output error");
        }
        stops_after_the_call(&site, system, id).await;
        if !has_generation {
            site.proxmox.unset(FIRST, "vmgenid");
        }
        site.proxmox.set(FIRST, "lock", "rollback");
        let worker = if is_seen_at_check {
            let worker = site.worker();
            until_it_waits(&site, system, "check").await;
            worker.stop().await;
            site.proxmox.unlock(FIRST);
            site.worker()
        } else {
            site.proxmox.on_first(
                |call| call.starts_with("GET") && call.ends_with("/snapshot"),
                |proxmox, n| {
                    proxmox.unlock(FIRST);
                    proxmox.fail(n, How::LoseAnswer);
                },
            );
            site.worker()
        };
        let error = assert_between(&site, system, before, &case).await;
        assert!(error.contains("another rollback"), "{case}: {error}");
        worker.stop().await;

        // The owner goes back again.
        assert_eq!(goes_back(&site, system, id).await, done(), "{case}");
        assert!(!site.row(system).await.restore_unfinished, "{case}");
        site.finish().await;
    }
}

/// On a storage that can, a second call would go back past it.
#[tokio::test]
async fn a_newer_snapshot_before_the_second_call() {
    let (site, system, id) = a_site().await;
    let starts = times(&site, 0, START);
    site.proxmox.snapshots_can(Snaps::Any);
    site.proxmox.on_first(
        |call| call.contains(ROLLBACK),
        |proxmox, n| {
            proxmox.fail(n, How::Refuse(500));
            proxmox.on_first(
                |call| call.contains("source=active"),
                |proxmox, _| proxmox.take_snapshot(FIRST, "newer"),
            );
        },
    );
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.contains("a newer snapshot"), "{error}");
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    assert_eq!(bytes(&site), both(SINCE));
    assert_between(&site, system, starts, "").await;
    site.finish().await;
}

/// Each call of a creation that begins a task, and those of a deletion.
#[tokio::test]
async fn no_task_of_a_creation_runs_twice() {
    for call in FORWARD {
        if ["/clone", "firewall", "agent"]
            .iter()
            .any(|one| call.contains(one))
        {
            continue;
        }
        let site = Site::new().await;
        site.proxmox.tasks_take(Duration::from_millis(300));
        let system = site.create("box").await;
        let is_this = move |made: &str| kind(made) == call;
        site.proxmox
            .on_first(is_this, |proxmox, n| proxmox.fail(n, How::LoseTask(500)));
        assert_eq!(goes_on(&site, system).await, done(), "{call}");
        site.assert_whole(system, FIRST, call).await;
        site.finish().await;
    }
}

/// The clone is out of sight until it is done, and its VMID is taken from the start. Another
/// one would leave this one behind.
#[tokio::test]
async fn a_clone_that_the_list_of_tasks_does_not_show() {
    let site = Site::new().await;
    let system = site.create("box").await;
    site.proxmox.hold_next_task();
    first(&site, "/clone ", How::LoseTask(500));
    let worker = site.worker();
    until(|| times(&site, 0, "/cluster/nextid") >= 12).await;
    site.proxmox.let_task_go();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(times(&site, 0, "/clone "), 1);
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;

    // It is not waited for without an end.
    let quickly = |timing: &mut MachineTiming| timing.clone = Duration::from_millis(300);
    let site = Site::with(|_| {}, quickly).await;
    let system = site.create("box").await;
    site.proxmox.hold_next_task();
    first(&site, "/clone ", How::LoseTask(500));
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(times(&site, 0, "/clone "), 2);
    assert_eq!(site.row(system).await.vmid.unwrap().get(), FIRST + 1);
    site.finish().await;
}

#[tokio::test]
async fn a_deletion_that_the_list_of_tasks_does_not_show() {
    let site = Site::new().await;
    let system = site.created("box").await;
    first(&site, "purge=1", How::LoseTask(500));
    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert_deleted(&site, system, "").await;
    assert_eq!(times(&site, 0, "purge=1"), 1);
    site.finish().await;
}
