//! Going back to a snapshot: the call to Proxmox and what follows. A machine whose disks may
//! be of two moments is marked, never started, and can go back again.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::{MachineTiming, Power, Wanted};
use triple_c_web::reconcile;
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::creation::{Site, AWAY};
use common::jobs::{age, ended, expire_leases, HOUR};
use common::machine::{soon, until};
use common::managed::{
    does, done, is_there, is_waiting, reason, until_it_waits, until_shown, Does,
};
use common::proxmox::{never_two_moments, FakeProxmox, How, FIRST, POOL};
use common::restore::{
    asked_ago, assert_as_before, assert_between, assert_went_back, both, bytes, hold, let_go,
    site_of, stops_after_the_call, times, until_step, write, SINCE, THEN, UNCHANGED,
};
use common::snapshots::{asks_to_go_back, drop_as, failed, goes_back, run, to_the_end};

const ROLLBACK: &str = "/rollback";
const START: &str = "/status/start";
const HALF: [&[u8]; 2] = [THEN, SINCE];

/// A running system with a snapshot and work done since.
async fn a_site() -> (Site, SystemId, SnapshotId) {
    site_of(Site::new().await).await
}

fn starts(site: &Site) -> usize {
    times(site, 0, START)
}

fn half() -> [Option<Vec<u8>>; 2] {
    HALF.map(|bytes| Some(bytes.into()))
}

/// Goes on after the service has stopped, to the end of the job.
async fn goes_on(site: &Site, system: SystemId) {
    let worker = site.worker();
    ended(site.pool(), system).await;
    worker.stop().await;
}

/// The owner's next request brings both disks back, and leaves the system off.
async fn goes_back_again(site: &Site, system: SystemId, id: SnapshotId, case: &str) {
    assert_eq!(goes_back(site, system, id).await, done(), "{case}");
    assert_went_back(site, system, id, false, case).await;
    assert_eq!(does(site, Does::Start, system).await, done(), "{case}");
    never_two_moments(&site.proxmox);
}

#[tokio::test]
async fn a_system_goes_back() {
    let (site, system, id) = a_site().await;
    until_shown(&site, system, "running").await;
    let credentials = async || -> Vec<Uuid> {
        let query = "SELECT id FROM credentials WHERE state <> 'revoked'";
        sqlx::query_scalar(query)
            .fetch_all(site.pool())
            .await
            .unwrap()
    };
    let credential = credentials().await;
    run(&site, "CREATE TABLE steps (n serial, step text)").await;
    run(
        &site,
        "CREATE FUNCTION step() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             INSERT INTO steps (step) VALUES (NEW.step); RETURN NEW; END $$",
    )
    .await;
    run(
        &site,
        "CREATE TRIGGER step AFTER UPDATE ON jobs FOR EACH ROW
         WHEN (OLD.step <> NEW.step) EXECUTE FUNCTION step()",
    )
    .await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let before = site.proxmox.calls().len();
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    assert_eq!(site.shown(system).await["state"], "restoring");
    site.proxmox.on_first(
        |call| call.contains(START),
        |proxmox, n| proxmox.fail(n, How::Held),
    );
    let_go(&site).await;
    until(|| times(&site, before, START) == 1).await;
    // It went back already, and that is saved.
    assert_eq!(site.shown(system).await["state"], "starting");
    assert!(!site.row(system).await.restore_unfinished);
    site.proxmox.recover();
    assert_went_back(&site, system, id, true, "").await;
    worker.stop().await;
    until_shown(&site, system, "running").await;
    assert_eq!(credentials().await, credential);
    let steps: Vec<String> = sqlx::query_scalar("SELECT step FROM steps ORDER BY n")
        .fetch_all(site.pool())
        .await
        .unwrap();
    assert_eq!(steps, ["prepare", "off", "roll_back", "check", "start"]);
    let changes = site.proxmox.changes();
    let asked: Vec<_> = changes.iter().filter(|c| c.contains(ROLLBACK)).collect();
    // Proxmox does not start it.
    assert_eq!(asked.len(), 1);
    assert!(asked[0].ends_with(ROLLBACK), "{asked:?}");

    // The snapshot is still there, and does it a second time.
    write(&site, SINCE);
    assert_eq!(goes_back(&site, system, id).await, done());
    assert_went_back(&site, system, id, true, "again").await;

    // A stopped one stays stopped.
    write(&site, SINCE);
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = starts(&site);
    // It is never shown as one that starts, also not while that step is under way.
    run(
        &site,
        "CREATE FUNCTION stay() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'held by the test'; END $$",
    )
    .await;
    run(
        &site,
        "CREATE TRIGGER stay BEFORE UPDATE ON jobs FOR EACH ROW
         WHEN (OLD.step = 'start' AND NEW.state = 'done') EXECUTE FUNCTION stay()",
    )
    .await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "start").await;
    assert_eq!(site.shown(system).await["state"], "restoring");
    run(&site, "DROP TRIGGER stay ON jobs").await;
    assert_went_back(&site, system, id, false, "stopped").await;
    worker.stop().await;
    assert_eq!(starts(&site), before);
    assert_eq!(site.shown(system).await["state"], "stopped");
    site.finish().await;
}

#[tokio::test]
async fn switching_off_by_force_is_no_rollback() {
    let slow = Site::with(|_| {}, |timing| timing.shutdown = Duration::from_secs(1)).await;
    let (site, system, id) = site_of(slow).await;
    site.proxmox.ignore_shutdown(true);
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    assert!(times(&site, 0, "/status/stop") > 0);
    worker.kill().await;
    assert_eq!(times(&site, 0, ROLLBACK), 0);
    let_go(&site).await;
    expire_leases(site.pool()).await;
    goes_on(&site, system).await;
    assert_went_back(&site, system, id, true, "").await;
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    site.finish().await;
}

/// Each of these is said before the first disk is touched, and seen at once.
#[tokio::test]
async fn a_refusal_changes_nothing() {
    type Refuses = fn(&FakeProxmox);
    let migration = "can't lock file '/var/lock/pve-manager/pve-migrate-8200' - got timeout";
    let cases: [(&str, Refuses); 5] = [
        ("hidden", |proxmox| proxmox.hide_snapshot(FIRST, "autosnap")),
        ("403", |proxmox| {
            proxmox.on_first(
                |call| call.contains(ROLLBACK),
                |proxmox, n| proxmox.fail(n, How::Refuse(403)),
            )
        }),
        ("501", |proxmox| {
            proxmox.on_first(
                |call| call.contains(ROLLBACK),
                |proxmox, n| proxmox.fail(n, How::Refuse(501)),
            )
        }),
        ("unknown", |proxmox| {
            proxmox.fail_next_task(0, "something new")
        }),
        ("file", |proxmox| {
            proxmox.fail_next_task(
                0,
                "can't lock file '/var/lock/pve-manager/pve-migrate-8200' - got timeout",
            )
        }),
    ];
    for (case, refuses) in cases {
        let (site, system, id) = a_site().await;
        refuses(&site.proxmox);
        failed(goes_back(&site, system, id).await);
        let error = assert_as_before(&site, system, id, case).await;
        assert_eq!(times(&site, 0, ROLLBACK), 1, "{case}");
        // What Proxmox says is not for everybody.
        for said in [
            "autosnap",
            "something new",
            migration,
            "refused by the test",
        ] {
            assert!(!error.contains(said), "{case}: {error}");
            assert!(!error.contains(AGAIN), "{case}: {error}");
        }
        site.finish().await;
    }
}

/// Proxmox refuses the call itself, so whatever lock there is then is not of this call.
#[tokio::test]
async fn a_refused_call_is_a_proof_also_with_a_lock() {
    let (site, system, id) = a_site().await;
    site.proxmox.on_first(
        |call| call.contains(ROLLBACK),
        |proxmox, n| {
            proxmox.meanwhile(n, |proxmox| proxmox.set(FIRST, "lock", "backup"));
            proxmox.fail(n, How::Refuse(403));
        },
    );
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "restart").await;
    assert!(!site.row(system).await.restore_unfinished);
    site.proxmox.unlock(FIRST);
    assert_as_before(&site, system, id, "").await;
    worker.stop().await;
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    site.finish().await;
}

const AGAIN: &str = "for example with a backup. The system starts again as soon as that is done.";

fn begins_with_the_next_look(proxmox: &FakeProxmox) {
    proxmox.on_first(
        |call| call.contains("source=active"),
        |proxmox, _| drop(proxmox.back_up(FIRST)),
    );
}

/// It went back, and only then a backup begins that takes hours.
#[tokio::test]
async fn a_backup_that_begins_once_it_went_back() {
    for step in ["check", "start"] {
        let short = |timing: &mut MachineTiming| {
            timing.lock = Duration::from_millis(50);
            timing.busy = 12 * HOUR;
        };
        let (site, system, id) = site_of(Site::with(|_| {}, short).await).await;
        // The last call of the step before, and the first one of this step.
        let last = match step {
            "check" => "/tasks/UPID",
            _ => "/config cores=",
        };
        site.proxmox.on_first(
            |call| call.contains(ROLLBACK),
            move |proxmox, _| {
                proxmox.on_first(
                    move |call| call.contains(last),
                    |proxmox, _| begins_with_the_next_look(proxmox),
                )
            },
        );
        asks_to_go_back(&site, system, id).await;
        let worker = site.worker();
        until_it_waits(&site, system, step).await;
        let first = site.row(system).await.seen_lock.unwrap();
        for _ in 0..3 {
            age(site.pool(), system, HOUR).await;
            more_tries(&site, 3).await;
        }
        assert!(is_waiting(&site, system).await, "{step}");
        assert_eq!(site.place(system).await.0, step);
        let row = site.row(system).await;
        assert_eq!(row.restore_unfinished, step == "check");
        let lock = row.seen_lock.unwrap();
        assert_eq!(lock["name"], "backup", "{step}");
        assert_eq!(lock, first, "since when it is there, for {step}");
        // It is not said to be cut off, which it is not.
        let ann = site.setup.ann().await;
        let path = |what: &str| format!("/api/systems/{}/{what}", system.0);
        for what in ["start", "snapshots", "rebuild"] {
            // That one names the snapshots, once it went back.
            if what == "rebuild" && step == "start" {
                continue;
            }
            let body = (what == "snapshots").then(|| json!({}));
            let reply = ann.send(Method::POST, &path(what), body).await;
            assert_eq!(reply.status, StatusCode::CONFLICT, "{step}: {what}");
            let said = reply.text();
            assert!(
                said.contains("is being taken back to a snapshot (since 20")
                    && said.contains("waits for a backup"),
                "{step}: {what}: {said}"
            );
        }
        let reply = drop_as(&ann, system, id).await.text().to_owned();
        assert!(reply.contains("waits for a backup"), "{step}: {reply}");
        worker.stop().await;
        site.proxmox.power_off(FIRST);
        site.proxmox.unlock(FIRST);
        // The hours of the backup are not taken for time in which it could not be started.
        site.proxmox.on_first(
            |call| call.contains(START),
            |proxmox, call| proxmox.fail(call, How::Refuse(500)),
        );
        let worker = site.worker();
        assert_went_back(&site, system, id, true, step).await;
        assert_eq!(site.row(system).await.seen_lock, None, "{step}");
        worker.stop().await;
        site.finish().await;
    }
}

/// While a system that is off is backed up, Proxmox runs its VM, without the system in it.
#[tokio::test]
async fn it_stays_off_if_it_is_asked_for_during_a_backup() {
    let (site, system, id) = a_site().await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = starts(&site);
    let end = site.proxmox.back_up(FIRST);
    assert!(site.proxmox.is_running(FIRST));
    reconcile::once(site.state()).await;
    reconcile::once(site.state()).await;
    assert_eq!(site.shown(system).await["state"], "stopped");
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "prepare").await;
    end();
    assert_went_back(&site, system, id, false, "").await;
    worker.stop().await;
    assert_eq!(starts(&site), before);
    site.finish().await;
}

/// A backup begins once the machine is off, and takes hours.
#[tokio::test]
async fn a_backup_that_begins_once_it_is_off() {
    // Seen by `off`, or only by the step after it.
    for at in ["/status/current", ROLLBACK] {
        let short = |timing: &mut MachineTiming| {
            timing.lock = Duration::from_millis(50);
            timing.busy = 12 * HOUR;
        };
        let (site, system, id) = site_of(Site::with(|_| {}, short).await).await;
        if at == ROLLBACK {
            hold(&site).await;
        }
        asks_to_go_back(&site, system, id).await;
        if at != ROLLBACK {
            site.proxmox.on_first(
                |call| call.contains("/status/shutdown"),
                |proxmox, _| locks_once_it_is_off(proxmox),
            );
        }
        let worker = site.worker();
        if at == ROLLBACK {
            until_it_waits(&site, system, "roll_back").await;
            site.proxmox.set(FIRST, "lock", "backup");
            let_go(&site).await;
        }
        until_it_waits(&site, system, "restart").await;
        let before = starts(&site);
        let end = site.proxmox.back_up(FIRST);
        for _ in 0..3 {
            age(site.pool(), system, HOUR).await;
            more_tries(&site, 3).await;
        }
        assert!(is_waiting(&site, system).await, "{at}");
        let row = site.row(system).await;
        assert!(!row.restore_unfinished, "{at}");
        // An administrator sees what it waits for.
        assert_eq!(row.seen_lock.unwrap()["name"], "backup", "{at}");
        // And its owner what is being done, and since when.
        let path = format!("/api/systems/{}/start", system.0);
        let ann = site.setup.ann().await;
        let reply = ann.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{at}");
        let said = reply.text();
        assert!(
            said.contains("is being taken back to a snapshot (since 20"),
            "{at}: {said}"
        );
        // One answer that goes wrong is not the end of it.
        site.proxmox.refuse(START, 1);
        end();
        let error = assert_as_before(&site, system, id, at).await;
        let busy = "Nothing was changed: Proxmox has been busy with the machine since 20";
        assert!(error.starts_with(busy), "{at}: {error}");
        assert!(error.ends_with(AGAIN), "{at}: {error}");
        assert_eq!(site.row(system).await.seen_lock, None, "{at}");
        assert_eq!(times(&site, 0, ROLLBACK), 0, "{at}");
        assert_eq!(starts(&site) - before, 2, "{at}");
        worker.stop().await;
        site.finish().await;
    }
}

fn locks_once_it_is_off(proxmox: &FakeProxmox) {
    proxmox.on_first(
        |call| call.contains("/status/current"),
        |proxmox, n| match proxmox.is_running(FIRST) {
            true => locks_once_it_is_off(proxmox),
            false => {
                proxmox.set(FIRST, "lock", "backup");
                // `off` saw it off, but does not hear of it.
                proxmox.fail(n, How::Refuse(500));
            }
        },
    );
}

/// The running tries end, and that many more begin.
async fn more_tries(site: &Site, more: i32) {
    let tries = async || -> i32 {
        let query = "SELECT tries FROM jobs WHERE state = 'waiting'";
        let tries = sqlx::query_scalar(query).fetch_optional(site.pool());
        tries.await.unwrap().unwrap_or(i32::MAX)
    };
    let begun = tries().await;
    soon(async {
        while tries().await < begun.saturating_add(more) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Somebody has to take that lock away. Not even that is waited for without an end.
#[tokio::test]
async fn a_lock_that_stays_ends_it() {
    let short = |timing: &mut MachineTiming| {
        timing.lock = Duration::from_millis(50);
        timing.busy = 12 * HOUR;
    };
    let (site, system, id) = site_of(Site::with(|_| {}, short).await).await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "roll_back").await;
    site.proxmox.set(FIRST, "lock", "backup");
    let_go(&site).await;
    until_it_waits(&site, system, "restart").await;
    soon(async {
        while is_waiting(&site, system).await {
            age(site.pool(), system, HOUR).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    worker.stop().await;
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power, row.restore_unfinished),
        (Wanted::Stopped, Some(Power::Stopped), false)
    );
    site.proxmox.unlock(FIRST);
    assert_eq!(does(&site, Does::Start, system).await, done());
    site.finish().await;
}

/// A backup that has begun before is not waited for that long: the system still runs.
#[tokio::test]
async fn a_backup_that_begins_while_it_runs() {
    let (site, system, id) = a_site().await;
    let hours = async |step: &str| {
        until_it_waits(&site, system, step).await;
        age(site.pool(), system, HOUR).await;
    };
    site.proxmox.on_first(
        |call| call.contains("/status/shutdown"),
        |proxmox, n| {
            proxmox.set(FIRST, "lock", "backup");
            proxmox.fail(n, How::Refuse(500));
        },
    );
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    hours("off").await;
    hours("restart").await;
    failed(ended(site.pool(), system).await);
    worker.stop().await;
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power, row.restore_unfinished),
        (Wanted::Running, Some(Power::Running), false)
    );
    assert!(site.proxmox.is_running(FIRST));
    site.finish().await;
}

/// Only a lock is waited for that long, not a Proxmox that is gone.
#[tokio::test]
async fn proxmox_is_gone_before_it_starts_again() {
    let (site, system, id) = a_site().await;
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    site.proxmox.on_first(
        |call| call.contains(START),
        |proxmox, n| proxmox.fail_from(n, How::Away(Duration::from_millis(1))),
    );
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "restart").await;
    age(site.pool(), system, HOUR).await;
    let error = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert!(error.starts_with(UNCHANGED), "{error}");
    assert!(!site.row(system).await.restore_unfinished);
    site.finish().await;
}

/// One that was stopped stays so, and nobody is told otherwise.
#[tokio::test]
async fn a_backup_of_a_stopped_system() {
    let short = |timing: &mut MachineTiming| timing.lock = Duration::from_millis(50);
    let (site, system, id) = site_of(Site::with(|_| {}, short).await).await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = starts(&site);
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "roll_back").await;
    let end = site.proxmox.back_up(FIRST);
    let_go(&site).await;
    let error = failed(ended(site.pool(), system).await);
    worker.stop().await;
    let row = site.row(system).await;
    let is_off = (Wanted::Stopped, Some(Power::Stopped));
    assert_eq!((row.wanted, row.power), is_off);
    end();
    assert!(error.starts_with(UNCHANGED), "{error}");
    assert!(!error.contains(AGAIN), "{error}");
    assert_eq!(starts(&site), before);
    assert!(!site.row(system).await.restore_unfinished);
    site.finish().await;
}

/// A job whose notes are not known proves nothing.
#[tokio::test]
async fn what_the_machine_was_before_is_not_known() {
    let (site, system, id) = a_site().await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "roll_back").await;
    worker.kill().await;
    run(&site, "UPDATE jobs SET data = data - 'was_unfinished'").await;
    let_go(&site).await;
    expire_leases(site.pool()).await;
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    let before = starts(&site);
    let worker = site.worker();
    assert_between(&site, system, before, "").await;
    worker.stop().await;
    site.finish().await;
}

/// Nobody knows what became of the call, whoever says so.
#[tokio::test]
async fn a_5xx_is_no_refusal() {
    for status in [500, 502, 503, 504] {
        let (site, system, id) = a_site().await;
        site.proxmox.on_first(
            |call| call.contains(ROLLBACK),
            move |proxmox, n| proxmox.fail(n, How::Refuse(status)),
        );
        assert_eq!(goes_back(&site, system, id).await, done(), "{status}");
        assert_went_back(&site, system, id, true, "").await;
        assert_eq!(times(&site, 0, ROLLBACK), 2, "{status}");
        site.finish().await;
    }
}

/// Proxmox says that before it touches anything, however late the service hears of it. But a
/// lock that is there then may be of a rollback that has begun.
#[tokio::test]
async fn a_locked_vm_is_a_proof_also_later() {
    for is_locked in [false, true] {
        let case = format!("{is_locked}");
        let (site, system, id) = a_site().await;
        site.proxmox.fail_next_task(0, "VM is locked (backup)");
        stops_after_the_call(&site, system, id).await;
        asked_ago(&site, 3600).await;
        if is_locked {
            site.proxmox.set(FIRST, "lock", "rollback");
        }
        let before = starts(&site);
        goes_on(&site, system).await;
        match is_locked {
            false => drop(assert_as_before(&site, system, id, &case).await),
            true => drop(assert_between(&site, system, before, &case).await),
        }
        assert_eq!(times(&site, 0, ROLLBACK), 1, "{case}");
        site.finish().await;
    }
}

/// The words are the same as before the first disk, and one is back already.
#[tokio::test]
async fn a_refusal_between_the_disks_is_no_proof() {
    for is_unlocked in [false, true] {
        let case = format!("{is_unlocked}");
        let (site, system, id) = a_site().await;
        site.proxmox.hide_snapshot_in_next_rollback("autosnap");
        stops_after_the_call(&site, system, id).await;
        if is_unlocked {
            site.proxmox.unlock(FIRST);
            asked_ago(&site, 31).await;
        }
        let before = starts(&site);
        goes_on(&site, system).await;
        assert_between(&site, system, before, &case).await;
        assert_eq!(bytes(&site), half(), "{case}");
        assert_eq!(times(&site, 0, ROLLBACK), 1, "{case}");
        site.finish().await;
    }
}

/// The lock that is there soon after is another one: the first was taken away meanwhile.
#[tokio::test]
async fn another_lock_is_no_proof() {
    let (site, system, id) = a_site().await;
    site.proxmox.hide_snapshot_in_next_rollback("autosnap");
    stops_after_the_call(&site, system, id).await;
    site.proxmox.set(FIRST, "lock", "backup");
    let before = starts(&site);
    goes_on(&site, system).await;
    assert_between(&site, system, before, "").await;
    assert_eq!(bytes(&site), half());
    site.finish().await;
}

/// Without a lock that proves nothing any more: somebody may have taken it away.
#[tokio::test]
async fn an_error_seen_late() {
    // The last is a clock that went backwards.
    for (seconds, is_proof) in [(0, true), (31, false), (-60, false)] {
        for is_hidden in [false, true] {
            let case = format!("{seconds} {is_hidden}");
            let (site, system, id) = a_site().await;
            match is_hidden {
                true => site.proxmox.hide_snapshot(FIRST, "autosnap"),
                false => site.proxmox.fail_next_task(0, "something new"),
            }
            stops_after_the_call(&site, system, id).await;
            asked_ago(&site, seconds).await;
            let before = starts(&site);
            goes_on(&site, system).await;
            match is_proof {
                true => drop(assert_as_before(&site, system, id, &case).await),
                false => drop(assert_between(&site, system, before, &case).await),
            }
            assert_eq!(times(&site, 0, ROLLBACK), 1, "{case}");
            site.finish().await;
        }
    }
}

/// The 30 seconds end when the settings are here, not when they were asked for.
#[tokio::test]
async fn settings_that_come_too_late_are_no_proof() {
    let (site, system, id) = a_site().await;
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    stops_after_the_call(&site, system, id).await;
    asked_ago(&site, 27).await;
    // Both answers take their time, but neither is late by itself.
    site.proxmox.on_first(
        |call| call.contains("/config"),
        |proxmox, n| proxmox.fail(n, How::Late(Duration::from_secs(4))),
    );
    let before = starts(&site);
    goes_on(&site, system).await;
    assert_between(&site, system, before, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_storages_lock_is_no_proof() {
    for is_unlocked in [false, true] {
        let case = format!("{is_unlocked}");
        let (site, system, id) = a_site().await;
        site.proxmox.fail_next_task(1, "got lock request timeout");
        stops_after_the_call(&site, system, id).await;
        if is_unlocked {
            site.proxmox.unlock(FIRST);
            asked_ago(&site, 31).await;
        }
        let before = starts(&site);
        goes_on(&site, system).await;
        assert_between(&site, system, before, &case).await;
        assert_eq!(times(&site, 0, ROLLBACK), 1, "{case}");
        site.finish().await;
    }
}

/// Goes back, and is cut off after the first disk. An administrator takes the lock away.
async fn cut_and_unlocked() -> (Site, SystemId, SnapshotId) {
    let (site, system, id) = a_site().await;
    site.proxmox.cut_next_task_after(1);
    let before = starts(&site);
    failed(goes_back(&site, system, id).await);
    assert_between(&site, system, before, "cut").await;
    assert_eq!(bytes(&site), half());
    site.proxmox.unlock(FIRST);
    (site, system, id)
}

/// The next attempt is refused at once, without a lock, and has changed nothing itself. The
/// machine was between two moments before, and still is.
#[tokio::test]
async fn unlocked_and_then_refused() {
    type Refuses = fn(&FakeProxmox, SnapshotId);
    let cases: [(&str, Refuses); 4] = [
        ("hidden", |proxmox, _| {
            proxmox.hide_snapshot(FIRST, "autosnap")
        }),
        ("right", |proxmox, _| {
            proxmox.revoke(&format!("/pool/{POOL}"), "VM.Snapshot")
        }),
        ("gone", |proxmox, id| {
            proxmox.remove_snapshot(FIRST, id.name().as_str())
        }),
        ("403", |proxmox, _| {
            proxmox.on_first(
                |call| call.contains(ROLLBACK),
                |proxmox, n| proxmox.fail(n, How::Refuse(403)),
            )
        }),
    ];
    for (case, refuses) in cases {
        let (site, system, id) = cut_and_unlocked().await;
        refuses(&site.proxmox, id);
        let before = starts(&site);
        failed(goes_back(&site, system, id).await);
        assert_between(&site, system, before, case).await;
        assert_eq!(bytes(&site), half(), "{case}");
        assert!(!site.proxmox.is_running(FIRST), "{case}");
        site.finish().await;
    }
}

#[tokio::test]
async fn unlocked_while_the_service_was_away() {
    let (site, system, id) = a_site().await;
    site.proxmox.cut_next_task_after(1);
    stops_after_the_call(&site, system, id).await;
    site.proxmox.unlock(FIRST);
    asked_ago(&site, 31).await;
    let seen = r#"{"name": "rollback", "at": "2026-01-01T00:00:00Z"}"#;
    run(&site, &format!("UPDATE machines SET seen_lock = '{seen}'")).await;
    let before = starts(&site);
    goes_on(&site, system).await;
    assert_between(&site, system, before, "").await;
    // Nobody has to look for it any more.
    assert_eq!(site.row(system).await.seen_lock, None);
    // It does not try again by itself.
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    goes_back_again(&site, system, id, "").await;
    site.finish().await;
}

#[tokio::test]
async fn an_admin_switches_it_on_in_between() {
    let (site, system, id) = cut_and_unlocked().await;
    let before = starts(&site);
    site.proxmox.power_on(FIRST);
    reconcile::once(site.state()).await;
    reconcile::once(site.state()).await;
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "failed");
    assert!(site.row(system).await.restore_unfinished);
    assert_eq!(starts(&site), before);
    assert_eq!(goes_back(&site, system, id).await, done());
    assert_eq!(bytes(&site), both(THEN));
    assert!(!site.row(system).await.restore_unfinished);
    never_two_moments(&site.proxmox);
    site.finish().await;
}

/// Somebody has switched the VM on before the call, or it is locked then. Proxmox would
/// switch it off again, or refuse.
#[tokio::test]
async fn it_is_looked_at_right_before_the_call() {
    // Without a call nothing was touched.
    let (site, system, id) = a_site().await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    until_it_waits(&site, system, "roll_back").await;
    let before = starts(&site);
    site.proxmox.power_on(FIRST);
    failed(ended(site.pool(), system).await);
    let_go(&site).await;
    assert_as_before(&site, system, id, "on").await;
    worker.stop().await;
    assert_eq!((times(&site, 0, ROLLBACK), starts(&site)), (0, before));
    site.finish().await;

    // Somebody has deleted it there, or taken another one.
    type Changes = fn(&FakeProxmox, SnapshotId);
    let changes: [Changes; 2] = [
        |proxmox, id| proxmox.remove_snapshot(FIRST, id.name().as_str()),
        |proxmox, _| proxmox.take_snapshot(FIRST, "newer"),
    ];
    for changes in changes {
        let (site, system, id) = a_site().await;
        hold(&site).await;
        asks_to_go_back(&site, system, id).await;
        let worker = site.worker();
        until_it_waits(&site, system, "roll_back").await;
        let calls = times(&site, 0, ROLLBACK);
        changes(&site.proxmox, id);
        let_go(&site).await;
        let error = failed(ended(site.pool(), system).await);
        worker.stop().await;
        assert!(error.starts_with(UNCHANGED), "{error}");
        assert_eq!((calls, times(&site, 0, ROLLBACK)), (0, 0), "{error}");
        assert!(site.proxmox.is_running(FIRST));
        site.finish().await;
    }

    // Somebody goes back in Proxmox: that may be cut off too.
    let (site, system, id) = a_site().await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "roll_back").await;
    let before = starts(&site);
    site.proxmox.set(FIRST, "lock", "rollback");
    assert_between(&site, system, before, "locked").await;
    worker.stop().await;
    assert_eq!(times(&site, 0, ROLLBACK), 0);
    let lock: Option<Value> = site.row(system).await.seen_lock;
    assert_eq!(lock.unwrap()["name"], "rollback");
    site.finish().await;
}

#[tokio::test]
async fn a_task_that_takes_longer_than_the_engine_waits() {
    for restarts in [false, true] {
        let short = |timing: &mut MachineTiming| {
            timing.task_most = Duration::from_millis(20);
        };
        let (site, system, id) = site_of(Site::with(|_| {}, short).await).await;
        hold(&site).await;
        asks_to_go_back(&site, system, id).await;
        let mut worker = site.worker();
        until_step(&site, system, "roll_back").await;
        site.proxmox.hold_next_task();
        let_go(&site).await;
        let tries = async || -> i32 {
            let query = "SELECT tries FROM jobs WHERE state = 'waiting'";
            sqlx::query_scalar(query)
                .fetch_one(site.pool())
                .await
                .unwrap()
        };
        for _ in 0..3 {
            soon(async {
                let begun = tries().await;
                let is_busy = async || {
                    let why = reason(&site, system).await;
                    why.is_some_and(|why| why.contains("still running at Proxmox"))
                };
                while !is_busy().await || tries().await < begun + 2 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
            if restarts {
                worker.kill().await;
                expire_leases(site.pool()).await;
                worker = site.worker();
            }
            // However long that takes.
            age(site.pool(), system, HOUR).await;
        }
        assert!(site.row(system).await.restore_unfinished);
        assert_eq!(times(&site, 0, ROLLBACK), 1);
        site.proxmox.let_task_go();
        assert_went_back(&site, system, id, true, "").await;
        worker.stop().await;
        assert_eq!(times(&site, 0, ROLLBACK), 1);
        site.finish().await;
    }
}

/// Nobody knows how it ended, only that it did: no task runs, and there is no lock.
#[tokio::test]
async fn a_task_that_proxmox_has_forgotten() {
    // It went well.
    let (site, system, id) = a_site().await;
    stops_after_the_call(&site, system, id).await;
    site.proxmox.forget_tasks();
    goes_on(&site, system).await;
    assert_went_back(&site, system, id, true, "good").await;
    // The new generation says so.
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    site.finish().await;

    // It was cut off, and the lock says so.
    let (site, system, id) = a_site().await;
    site.proxmox.cut_next_task_after(1);
    stops_after_the_call(&site, system, id).await;
    site.proxmox.forget_tasks();
    let before = starts(&site);
    goes_on(&site, system).await;
    assert_between(&site, system, before, "cut").await;
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    site.finish().await;

    // The second one is refused, which says nothing about the first.
    let (site, system, id) = a_site().await;
    site.proxmox.cut_next_task_after(1);
    stops_after_the_call(&site, system, id).await;
    site.proxmox.forget_tasks();
    site.proxmox.unlock(FIRST);
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    let before = starts(&site);
    goes_on(&site, system).await;
    assert_between(&site, system, before, "refused").await;
    assert_eq!(bytes(&site), half());
    site.finish().await;
}

/// The task runs, and the service does not know its name. No other is asked for before it
/// has ended.
#[tokio::test]
async fn an_answer_that_is_lost() {
    for is_cut in [false, true] {
        let (site, system, id) = a_site().await;
        hold(&site).await;
        asks_to_go_back(&site, system, id).await;
        let worker = site.worker();
        until_step(&site, system, "roll_back").await;
        let before = starts(&site);
        if is_cut {
            site.proxmox.cut_next_task_after(1);
        }
        site.proxmox.hold_next_task();
        site.proxmox.on_first(
            |call| call.contains(ROLLBACK),
            |proxmox, n| proxmox.fail(n, How::LoseAnswer),
        );
        let_go(&site).await;
        until(|| times(&site, 0, ROLLBACK) == 1).await;
        // It asks again and again whether one runs.
        let calls = site.proxmox.calls().len();
        until(|| times(&site, calls, "source=active") >= 5).await;
        assert_eq!(times(&site, 0, ROLLBACK), 1);
        site.proxmox.let_task_go();
        if is_cut {
            assert_between(&site, system, before, "").await;
            assert_eq!(times(&site, 0, ROLLBACK), 1);
        } else {
            assert_went_back(&site, system, id, true, "").await;
            assert_eq!(times(&site, 0, ROLLBACK), 1);
        }
        worker.stop().await;
        site.finish().await;
    }
}

#[tokio::test]
async fn cut_off_between_the_disks() {
    let (site, system, id) = a_site().await;
    site.proxmox.cut_next_task_after(1);
    let before = starts(&site);
    failed(goes_back(&site, system, id).await);
    assert_between(&site, system, before, "").await;
    let reply = drop_as(&site.setup.ann().await, system, id).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let lock = site.row(system).await.seen_lock.unwrap();
    assert_eq!(lock["name"], "rollback");
    site.proxmox.unlock(FIRST);
    goes_back_again(&site, system, id, "").await;
    assert_eq!(site.row(system).await.seen_lock, None);
    site.finish().await;

    // On LVM-thin the disk is missing then.
    let (site, system, id) = a_site().await;
    site.proxmox.volumes_are_made_anew(true);
    let disk = site.proxmox.volume(FIRST, "scsi1").unwrap();
    site.proxmox.cut_next_task_after(1);
    for attempt in 1..=2 {
        let before = starts(&site);
        failed(goes_back(&site, system, id).await);
        assert_between(&site, system, before, "").await;
        assert_eq!(times(&site, 0, ROLLBACK), attempt);
        assert_eq!(site.proxmox.read(&disk), None);
        site.proxmox.unlock(FIRST);
    }
    site.proxmox.make_volume(&disk);
    goes_back_again(&site, system, id, "made anew").await;
    site.finish().await;
}

#[tokio::test]
async fn it_can_be_deleted_then() {
    let (site, system, _) = cut_and_unlocked().await;
    assert_eq!(does(&site, Does::Delete, system).await, done());
    common::managed::assert_deleted(&site, system, "").await;
    site.finish().await;
}

const NOT_STARTED: &str = "The system went back, but could not be started.";

/// As any other that is stopped.
async fn assert_stopped_then(site: &Site, system: SystemId, case: &str) {
    let error = failed(ended(site.pool(), system).await);
    assert_eq!(error, NOT_STARTED, "{case}");
    let row = site.row(system).await;
    assert!(!row.restore_unfinished, "{case}");
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Stopped, Some(Power::Stopped)),
        "{case}"
    );
    let shown = site.shown(system).await;
    assert_eq!(
        (&shown["state"], &shown["error"]),
        (&json!("stopped"), &json!(NOT_STARTED)),
        "{case}"
    );
    assert_eq!(bytes(site), both(THEN), "{case}");
}

#[tokio::test]
async fn it_went_back_but_does_not_start() {
    let (site, system, id) = a_site().await;
    let before = starts(&site);
    site.proxmox.refuse(START, 100);
    failed(goes_back(&site, system, id).await);
    assert_eq!(starts(&site) - before, 4);
    assert_stopped_then(&site, system, "refused").await;
    site.proxmox.recover();
    assert_eq!(does(&site, Does::Start, system).await, done());
    assert_eq!(does(&site, Does::Stop, system).await, done());
    never_two_moments(&site.proxmox);
    assert_eq!(does(&site, Does::Delete, system).await, done());
    site.finish().await;

    // Proxmox is too busy to start it, for longer than anybody waits.
    let (site, system, id) = a_site().await;
    site.proxmox.on_first(
        |call| call.starts_with("POST ") && call.contains("/config"),
        |proxmox, _| {
            proxmox.on_first(
                |call| call.contains("source=active"),
                |proxmox, _| proxmox.set(FIRST, "lock", "backup"),
            )
        },
    );
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_it_waits(&site, system, "start").await;
    soon(async {
        while is_waiting(&site, system).await {
            age(site.pool(), system, HOUR).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    worker.stop().await;
    assert_stopped_then(&site, system, "busy").await;
    site.proxmox.unlock(FIRST);
    assert_eq!(does(&site, Does::Start, system).await, done());
    site.finish().await;
}

/// Proxmox is gone right after that. One that stays off needs nothing more of it.
#[tokio::test]
async fn a_stopped_system_is_not_told_that_it_does_not_start() {
    let short = |timing: &mut MachineTiming| timing.lock = Duration::from_millis(50);
    let (site, system, id) = site_of(Site::with(|_| {}, short).await).await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = starts(&site);
    site.proxmox.on_first(
        |call| call.starts_with("POST ") && call.contains("/config"),
        |proxmox, _| {
            proxmox.on_first(
                |call| !call.contains("/tasks/UPID"),
                |proxmox, n| proxmox.fail_from(n, How::Away(Duration::from_millis(1))),
            )
        },
    );
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until(|| times(&site, 0, "/config") > 0).await;
    soon(async {
        while is_waiting(&site, system).await {
            age(site.pool(), system, HOUR).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    worker.stop().await;
    assert_eq!(ended(site.pool(), system).await, done());
    assert_eq!(starts(&site), before);
    site.finish().await;
}

/// Those of the row, whatever the snapshot has, and before the system runs.
#[tokio::test]
async fn the_settings_are_those_of_the_service() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let settings = ["cores", "memory", "protection"];
    let of = |site: &Site| settings.map(|key| site.proxmox.config(FIRST)[key].clone());
    let own = of(&site);
    for (key, value) in [("cores", "7"), ("memory", "512"), ("protection", "0")] {
        site.proxmox.set(FIRST, key, value);
    }
    write(&site, THEN);
    let id = common::snapshots::taken(&site, system).await;
    for (key, value) in settings.iter().zip(&own) {
        site.proxmox.set(FIRST, key, value);
    }
    write(&site, SINCE);
    let before = site.proxmox.changes().len();
    assert_eq!(goes_back(&site, system, id).await, done());
    assert_went_back(&site, system, id, true, "").await;
    assert_eq!(of(&site), own);
    let changes = &site.proxmox.changes()[before..];
    let at = |what: &str| changes.iter().position(|call| call.contains(what)).unwrap();
    assert!(at(ROLLBACK) < at("/config"), "{changes:?}");
    assert!(at("/config") < at(START), "{changes:?}");
    site.finish().await;
}

/// What Proxmox says after a good end is looked at, and not only that.
#[tokio::test]
async fn a_machine_that_is_not_as_it_should_be_afterwards() {
    type Changes = fn(&FakeProxmox);
    let cases: [(&str, Changes); 3] = [
        ("net0", |proxmox| {
            proxmox.set(FIRST, "net0", "virtio=BC:24:11:00:00:00,bridge=vmbr0")
        }),
        ("scsi1", |proxmox| {
            drop(proxmox.take_out(FIRST, "scsi1", true))
        }),
        ("pending", |proxmox| {
            proxmox.set_pending(FIRST, "scsi1", "");
        }),
    ];
    for (case, changes) in cases {
        let (site, system, id) = a_site().await;
        stops_after_the_call(&site, system, id).await;
        changes(&site.proxmox);
        let before = starts(&site);
        goes_on(&site, system).await;
        assert_between(&site, system, before, case).await;
        assert_eq!(times(&site, 0, ROLLBACK), 1, "{case}");
        site.finish().await;
    }
    // As in the snapshot, but not the disks of this system.
    for own in ["os_volume", "data_volume"] {
        let (site, system, id) = a_site().await;
        stops_after_the_call(&site, system, id).await;
        let change = format!("UPDATE machines SET {own} = {own} || '0'");
        run(&site, &change).await;
        let before = starts(&site);
        goes_on(&site, system).await;
        assert_between(&site, system, before, own).await;
        site.finish().await;
    }
}

#[tokio::test]
async fn a_shut_out_system_goes_back_and_stays_shut_out() {
    let (site, system, id) = a_site().await;
    until_shown(&site, system, "running").await;
    run(&site, "UPDATE credentials SET state = 'revoked'").await;
    site.state().hub.disconnect_system(system);
    assert_eq!(goes_back(&site, system, id).await, done());
    assert_went_back(&site, system, id, true, "").await;
    let is_out = async |case: &str| {
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!site.state().hub.is_connected(system), "{case}");
        assert_eq!(site.good_credentials(system).await, 0, "{case}");
    };
    is_out("after going back").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert_eq!(does(&site, Does::Start, system).await, done());
    is_out("after another start").await;
    site.finish().await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
    Vm,
    Tag,
    Right,
}

/// The job ends. What was marked stays marked, and the system can be deleted or forgotten.
#[tokio::test]
async fn the_vm_is_gone_in_the_middle() {
    for lost in [Lost::Vm, Lost::Tag, Lost::Right] {
        for at in [ROLLBACK, "/config", START] {
            let case = format!("{at} {lost:?}");
            let (site, system, id) = a_site().await;
            hold(&site).await;
            asks_to_go_back(&site, system, id).await;
            let worker = site.worker();
            until_step(&site, system, "roll_back").await;
            let before = starts(&site);
            site.proxmox.on_first(
                move |call| call.starts_with("POST ") && call.contains(at),
                move |proxmox, _| {
                    // At the next look, once the task has ended: going back brings the tags
                    // of then back too.
                    proxmox.on_first(
                        |call| call.contains("source=active"),
                        move |proxmox, _| match lost {
                            Lost::Vm => proxmox.remove(FIRST),
                            Lost::Tag => proxmox.set(FIRST, "tags", "triple-c"),
                            Lost::Right => proxmox.revoke(&format!("/pool/{POOL}"), "VM.Audit"),
                        },
                    )
                },
            );
            let_go(&site).await;
            let error = failed(ended(site.pool(), system).await);
            worker.stop().await;
            assert!(!error.starts_with(UNCHANGED), "{case}: {error}");
            assert_eq!(starts(&site) - before, usize::from(at == START), "{case}");
            let row = site.row(system).await;
            assert_eq!(row.restore_unfinished, at == ROLLBACK, "{case}");
            assert_eq!(!row.restore_unfinished, error == NOT_STARTED, "{case}");
            never_two_moments(&site.proxmox);
            let ended = does(&site, Does::Delete, system).await;
            if lost == Lost::Vm {
                assert_eq!(ended, done(), "{case}");
            } else {
                failed(ended);
                let ann_is_told = site.shown(system).await["state"].clone();
                assert_eq!(ann_is_told, "failed", "{case}");
                let path = format!("/api/admin/systems/{}/forget", system.0);
                let ask = async || {
                    let body = Some(json!({ "name": "box" }));
                    let reply = site.admin.send(axum::http::Method::POST, &path, body);
                    reply.await.status
                };
                reconcile::once(site.state()).await;
                tokio::time::sleep(2 * AWAY).await;
                reconcile::once(site.state()).await;
                ask().await;
                tokio::time::sleep(2 * AWAY).await;
                assert!(
                    !is_there(&site, system).await || ask().await == StatusCode::OK,
                    "{case}"
                );
            }
            assert!(!is_there(&site, system).await, "{case}");
            site.finish().await;
        }
    }
}

/// Its owner is blocked while it goes back: it is left off.
#[tokio::test]
async fn the_system_of_a_blocked_user_is_not_started() {
    let (site, system, id) = a_site().await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    run(&site, "UPDATE users SET blocked = true WHERE NOT is_admin").await;
    let before = starts(&site);
    let_go(&site).await;
    assert_went_back(&site, system, id, false, "").await;
    worker.stop().await;
    assert_eq!(starts(&site), before);
    site.finish().await;
}

/// The end of the way back is saved, and the service stops before it starts the system.
/// What failed there says nothing about the snapshot.
#[tokio::test]
async fn the_engine_does_not_go_back_twice_after_a_good_end() {
    let (site, system, id) = a_site().await;
    asks_to_go_back(&site, system, id).await;
    site.proxmox.on_first(
        |call| call.contains(START),
        |proxmox, n| proxmox.fail(n, How::Late(HOUR)),
    );
    let before = starts(&site);
    let worker = site.worker();
    until(|| starts(&site) > before).await;
    worker.kill().await;
    write(&site, b"written after it");
    site.proxmox.recover();
    expire_leases(site.pool()).await;
    let ended = to_the_end(&site, system).await;
    assert_eq!(ended, done());
    assert_eq!(times(&site, 0, ROLLBACK), 1);
    assert_eq!(bytes(&site), both(b"written after it"));
    never_two_moments(&site.proxmox);
    site.finish().await;
}
