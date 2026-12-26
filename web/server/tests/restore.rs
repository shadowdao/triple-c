//! Going back to a snapshot, up to the call to Proxmox: what is found out while the system
//! still runs, and that a machine that may have disks of two moments is never started. The
//! call and what follows are in `roll_back.rs`.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::Utc;
use serde_json::{json, Value};
use triple_c_web::jobs::{self, JobKind};
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::reconcile;
use triple_c_web::snapshots::{SnapshotId, SnapshotState};
use triple_c_web::systems::{self, SystemId};

mod common;

use common::creation::{Site, AWAY};
use common::enrol::{enrol, with_credential};
use common::jobs::{actor, age, ended, expire_leases, HOUR};
use common::machine::{soon, stand_in, until, Machine};
use common::managed::{does, done, is_there, is_waiting, reason, until_shown, Does};
use common::notes::Agent;
use common::ports::{add_used_port, count};
use common::proxmox::{never_two_moments, FakeProxmox, How, FIRST, POOL, STORAGE};
use common::restore::{
    assert_all_bytes, assert_as_before, assert_went_back, hold, let_go, site_of, times, until_step,
    write, SINCE, UNCHANGED,
};
use common::snapshots::{
    add_row, asks_to_go_back, entries, failed, goes_back, name, restore_as, rows, run, take_as,
    taken, to_the_end, Ended,
};

const CUT_OFF: &str = "Going back was cut off. Go back again, or delete the system.";
const BETWEEN: &str = "Going back was cut off, so the system is not started: its disks may be of \
                       two different moments. An administrator has to look at it first. Then go \
                       back again, or delete the system.";
/// A running system with a snapshot and work done since.
async fn site() -> (Site, SystemId, SnapshotId) {
    site_of(Site::with(|_| {}, |timing| timing.lock = Duration::from_millis(50)).await).await
}

async fn is_marked(site: &Site, system: SystemId) -> bool {
    site.row(system).await.restore_unfinished
}

async fn mark(site: &Site) {
    run(site, "UPDATE machines SET restore_unfinished = true").await;
}

/// As a way back leaves it that was cut off: off and marked.
async fn cut_off(site: &Site, system: SystemId) {
    assert_eq!(does(site, Does::Stop, system).await, done());
    mark(site).await;
}

async fn data(site: &Site, system: SystemId) -> Value {
    let query = "SELECT data FROM jobs WHERE system_id = $1 ORDER BY created_at DESC LIMIT 1";
    let data = sqlx::query_scalar(query).bind(system);
    data.fetch_one(site.pool()).await.unwrap()
}

/// Nothing was asked of the VM, not even to turn itself off.
fn assert_not_touched(site: &Site, changes: usize, case: &str) {
    let all = site.proxmox.changes();
    assert_eq!(all[changes..], [""; 0], "{case}");
    assert!(site.proxmox.is_running(FIRST), "{case}");
}

/// Whoever asks, and however the job came to be there.
#[tokio::test]
async fn the_guard_holds_without_the_409() {
    let (site, system, _) = site().await;
    cut_off(&site, system).await;
    let before = site.proxmox.calls().len();
    let mut tx = site.pool().begin().await.unwrap();
    let asked = jobs::enqueue(&mut tx, system, JobKind::Start, json!({}), actor()).await;
    asked.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(failed(to_the_end(&site, system).await), CUT_OFF);
    assert_eq!(times(&site, before, "/status/start"), 0);
    assert!(!site.proxmox.is_running(FIRST));
    assert!(is_marked(&site, system).await);
    // That was no attempt to go back.
    assert_eq!(site.shown(system).await["error"], BETWEEN);
    site.finish().await;
}

/// The mark comes after the job has read the machine, right before the call.
#[tokio::test]
async fn the_mark_is_read_right_before_the_start() {
    let (site, system, _) = site().await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = site.proxmox.calls().len();
    let mut tx = site.pool().begin().await.unwrap();
    let asked = jobs::enqueue(&mut tx, system, JobKind::Start, json!({}), actor()).await;
    asked.unwrap();
    tx.commit().await.unwrap();
    site.proxmox.on_first(
        |call| call.contains("/status/current"),
        |proxmox, n| proxmox.fail(n, How::Held),
    );
    let worker = site.worker();
    until(|| times(&site, before, "/status/current") > 0).await;
    mark(&site).await;
    site.proxmox.recover();
    assert_eq!(failed(ended(site.pool(), system).await), CUT_OFF);
    worker.stop().await;
    assert_eq!(times(&site, before, "/status/start"), 0);
    site.finish().await;
}

/// Somebody deletes or renames the system at that moment.
#[tokio::test]
async fn the_mark_waits_for_whoever_has_the_system() {
    let (site, system, id) = site().await;
    asks_to_go_back(&site, system, id).await;
    let before = site.proxmox.calls().len();
    site.proxmox.on_first(
        |call| call.contains("/status/shutdown"),
        |proxmox, n| proxmox.fail(n, How::Held),
    );
    let worker = site.worker();
    until(|| times(&site, before, "/status/shutdown") > 0).await;
    let mut tx = site.pool().begin().await.unwrap();
    systems::lock(&mut tx, system).await.unwrap();
    site.proxmox.recover();
    soon(async {
        loop {
            let waits: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'
                   AND query LIKE '%FROM systems WHERE id = $1 FOR UPDATE%')",
            )
            .fetch_one(site.pool())
            .await
            .unwrap();
            assert_eq!(site.place(system).await.0, "off");
            if waits {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(!is_marked(&site, system).await);
    tx.rollback().await.unwrap();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    site.finish().await;
}

/// The mark comes while a rebuild has the machine off, and is not in what the job has read.
#[tokio::test]
async fn the_guard_holds_while_a_rebuild_goes_back() {
    let (site, before) = common::rebuild::about_to_go_back().await;
    let starts = times(&site, 0, "/status/start");
    site.proxmox.on_first(
        |call| call.contains("/config") && call.contains("scsi0="),
        |proxmox, n| proxmox.fail(n, How::Late(HOUR)),
    );
    let worker = site.worker();
    until(|| times(&site, before.calls, "scsi0=") > 0).await;
    worker.kill().await;
    mark(&site).await;
    expire_leases(site.pool()).await;
    site.proxmox.recover();
    // A rebuild that cannot go back waits for an administrator.
    let tries = async || -> i32 {
        let query = "SELECT tries FROM jobs WHERE state = 'waiting'";
        sqlx::query_scalar(query)
            .fetch_one(site.pool())
            .await
            .unwrap()
    };
    let (worker, begun) = (site.worker(), tries().await);
    soon(async {
        while tries().await < begun + 5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    worker.stop().await;
    assert_eq!(times(&site, 0, "/status/start"), starts);
    assert!(!site.proxmox.is_running(FIRST));
    assert!(is_marked(&site, before.system).await);
    site.finish().await;
}

#[tokio::test]
async fn a_marked_system() {
    let (site, system, id) = site().await;
    cut_off(&site, system).await;
    let ann = site.setup.ann().await;
    let shown = site.shown(system).await;
    assert_eq!(
        (&shown["state"], &shown["error"]),
        (&json!("failed"), &json!(BETWEEN))
    );
    let rebuilt = common::rebuild::ask(&site, system).await;
    for reply in [
        Does::Start.ask(&ann, system).await,
        rebuilt,
        take_as(&ann, system, json!({})).await,
        common::snapshots::drop_as(&ann, system, id).await,
    ] {
        assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
        assert!(reply.text().contains(CUT_OFF), "{}", reply.text());
    }
    // Whatever was the last job, and what the platform says of the VM.
    assert_eq!(does(&site, Does::Stop, system).await, done());
    reconcile::once(site.state()).await;
    assert!(is_marked(&site, system).await);
    assert_eq!(site.shown(system).await["error"], BETWEEN);

    // Of the last attempt to go back it says why, and never that nothing was changed.
    site.proxmox.set(FIRST, "hostpci0", "0000:01:00.0");
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.contains("(hostpci0)"), "{error}");
    assert!(error.contains("delete the system"), "{error}");
    let shown = site.shown(system).await["error"].clone();
    assert_eq!(
        shown,
        format!("{BETWEEN} The last attempt failed: {error}").as_str()
    );
    assert!(!shown.as_str().unwrap().contains("Nothing was changed"));
    site.proxmox.unset(FIRST, "hostpci0");

    // Nor when it comes further than that, and only Proxmox refuses.
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    let error = failed(goes_back(&site, system, id).await);
    assert!(!error.contains("Nothing was changed"), "{error}");
    assert!(is_marked(&site, system).await);
    assert!(!site.proxmox.is_running(FIRST));
    assert_eq!(site.row(system).await.wanted, Wanted::Stopped);
    never_two_moments(&site.proxmox);

    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert!(!is_there(&site, system).await);
    site.finish().await;
}

/// Its machine is gone: that is all there is to say.
#[tokio::test]
async fn a_marked_system_without_its_vm() {
    let (site, system, _) = site().await;
    cut_off(&site, system).await;
    site.proxmox.remove(FIRST);
    soon(async {
        while site.row(system).await.power != Some(Power::Missing) {
            reconcile::once(site.state()).await;
            tokio::time::sleep(AWAY).await;
        }
    })
    .await;
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "failed");
    assert_eq!(shown["error"], "its machine is no longer in Proxmox");
    site.finish().await;
}

#[tokio::test]
async fn the_system_has_to_be_named() {
    let (site, system, id) = site().await;
    let ann = site.setup.ann().await;
    let path = format!("/api/systems/{}/snapshots/{}/restore", system.0, id.0);
    for body in [json!({ "name": "Box" }), json!({ "name": "" }), json!({})] {
        let reply = ann.send(Method::POST, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    }
    // Neither one of nobody, nor that of another system.
    let other = common::enrol::add_system(site.pool(), site.setup.ann, "other").await;
    let foreign = add_row(&site, other, "ready", false).await;
    let nobodys = SnapshotId(uuid::Uuid::new_v4());
    for id in [nobodys, foreign] {
        let reply = restore_as(&ann, system, id).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(entries(&site, "restore_snapshot").await, []);
    asks_to_go_back(&site, system, id).await;
    let detail = json!({ "snapshot": id.0 });
    let asked = ("ok".into(), detail);
    assert_eq!(entries(&site, "restore_snapshot").await, [asked]);
    // One thing at a time.
    let reply = restore_as(&ann, system, id).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(to_the_end(&site, system).await, done());
    let went = ("ok".into(), json!({ "snapshot": id.0 }));
    let ended = entries(&site, "restore_finished").await;
    assert_eq!(ended, std::slice::from_ref(&went));
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    let error = failed(goes_back(&site, system, id).await);
    let not = ("failed".into(), json!({ "error": error, "snapshot": id.0 }));
    assert_eq!(entries(&site, "restore_finished").await, [went, not]);
    site.finish().await;
}

#[tokio::test]
async fn only_the_newest() {
    let (site, system, old) = site().await;
    let new = taken(&site, system).await;
    let ann = site.setup.ann().await;
    let reply = restore_as(&ann, system, old).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("Delete the newer ones first"));
    run(
        &site,
        &format!(
            "UPDATE snapshots SET state = 'broken' WHERE id = '{}'",
            new.0
        ),
    )
    .await;
    let reply = restore_as(&ann, system, new).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("not complete"), "{}", reply.text());
    // What was refused left nothing behind.
    assert!(!is_waiting(&site, system).await);
    run(&site, "UPDATE snapshots SET state = 'ready'").await;

    let changes = site.proxmox.changes().len();
    // An administrator went back to the older one in Proxmox.
    site.proxmox.set(FIRST, "parent", &name(old));
    let error = failed(goes_back(&site, system, new).await);
    assert_eq!(
        error,
        "Nothing was changed: an administrator has gone back to another snapshot in Proxmox"
    );
    site.proxmox.set(FIRST, "parent", &name(new));
    // And took one that this service does not know.
    site.proxmox.take_snapshot(FIRST, "byhand");
    let error = failed(goes_back(&site, system, new).await);
    assert!(error.starts_with(UNCHANGED), "{error}");
    assert!(error.contains("a newer snapshot"), "{error}");
    site.proxmox.remove_snapshot(FIRST, "byhand");
    assert_not_touched(&site, changes, "");
    never_two_moments(&site.proxmox);
    site.finish().await;
}

#[tokio::test]
async fn one_that_is_not_complete_or_gone_is_none_to_go_back_to() {
    let (site, system, id) = site().await;
    let changes = site.proxmox.changes().len();
    site.proxmox.set_snapstate(FIRST, &name(id), "delete");
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.contains("not complete"), "{error}");
    assert_eq!(rows(&site, system).await.len(), 1);

    site.proxmox.remove_snapshot(FIRST, &name(id));
    let error = failed(goes_back(&site, system, id).await);
    assert_eq!(
        error,
        "Nothing was changed: that snapshot is no longer in Proxmox"
    );
    assert_eq!(rows(&site, system).await, []);
    assert_not_touched(&site, changes, "");
    site.finish().await;
}

#[tokio::test]
async fn it_needs_the_right_and_its_own_disks() {
    let (site, system, id) = site().await;
    let changes = site.proxmox.changes().len();
    let pool = format!("/pool/{POOL}");
    site.proxmox.revoke(&pool, "VM.Snapshot");
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.starts_with(UNCHANGED), "{error}");
    site.proxmox.grant(&pool, "VM.Snapshot");

    // Somebody has taken the data disk out.
    let disk = site.proxmox.take_out(FIRST, "scsi1", true);
    failed(goes_back(&site, system, id).await);
    site.proxmox.put_back(FIRST, "scsi1", &disk);
    assert_not_touched(&site, changes, "");

    // The disk that is in its slot is not the one that the service knows as its own.
    let volume = format!("{STORAGE}:vm-{FIRST}-disk-7");
    let saved = site.proxmox.volume(FIRST, "scsi1").unwrap();
    for volume in [&volume, &saved] {
        run(
            &site,
            &format!("UPDATE machines SET data_volume = '{volume}'"),
        )
        .await;
        if *volume != saved {
            let error = failed(goes_back(&site, system, id).await);
            assert!(error.contains("left alone"), "{error}");
            assert_not_touched(&site, changes, "");
        }
    }

    // A backup takes longer than is waited for.
    let end = site.proxmox.others_task(FIRST, "backup");
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.starts_with(UNCHANGED), "{error}");
    assert!(!error.contains("lock"), "{error}");
    end();
    assert_not_touched(&site, changes, "");
    site.finish().await;
}

const NET0: &str = "virtio=BC:24:11:00:00:00,bridge=vmbr0";

/// What an administrator does before the snapshot and after it.
type Changes = [(&'static str, Option<&'static str>)];

async fn after_changes(then: &Changes, now: &Changes) -> (Site, SystemId, Ended, usize) {
    let site = Site::new().await;
    let system = site.created("box").await;
    let set = |changes: &Changes| {
        for (key, value) in changes {
            match value {
                Some(value) => site.proxmox.set(FIRST, key, value),
                None => site.proxmox.unset(FIRST, key),
            }
        }
    };
    set(then);
    let id = taken(&site, system).await;
    set(now);
    write(&site, SINCE);
    let changes = site.proxmox.changes().len();
    let ended = goes_back(&site, system, id).await;
    (site, system, ended, changes)
}

#[tokio::test]
async fn settings_that_were_changed_since() {
    let gpu = Some("0000:01:00.0");
    let walled = format!("{NET0},firewall=1");
    let walled: &'static str = walled.leak();
    let other: &'static str = format!("{walled},tag=7").leak();
    let cases: [(&str, &Changes, &Changes); 4] = [
        ("net0", &[], &[("net0", Some(other))]),
        ("net0", &[("net0", Some(NET0))], &[("net0", Some(walled))]),
        ("hostpci0", &[], &[("hostpci0", gpu)]),
        ("hostpci0", &[("hostpci0", gpu)], &[("hostpci0", None)]),
    ];
    for (key, then, now) in cases {
        let (site, system, ended, changes) = after_changes(then, now).await;
        let error = failed(ended);
        assert!(error.starts_with(UNCHANGED), "{error}");
        assert!(error.contains(&format!("({key})")), "{error}");
        assert!(error.contains("delete the snapshot"), "{error}");
        assert!(!error.contains("0000:01"), "{error}");
        assert_not_touched(&site, changes, key);
        assert!(!is_marked(&site, system).await);
        site.finish().await;
    }
}

/// A disk that somebody has put in would be without a slot after going back.
#[tokio::test]
async fn a_disk_that_was_added_since() {
    let (site, system, id) = site().await;
    let volume = format!("{STORAGE}:vm-{FIRST}-disk-7");
    site.proxmox
        .set(FIRST, "scsi2", &format!("{volume},size=1G"));
    let changes = site.proxmox.changes().len();
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.contains("(scsi2)"), "{error}");
    assert_not_touched(&site, changes, "scsi2");
    site.finish().await;
}

/// What is in both is not lost, and an unused disk stays as it is.
#[tokio::test]
async fn what_is_no_obstacle() {
    let unused: &'static str = format!("{STORAGE}:vm-{FIRST}-disk-7").leak();
    let (site, system, ended, changes) = after_changes(
        &[("hostpci0", Some("0000:01:00.0"))],
        &[("unused0", Some(unused))],
    )
    .await;
    assert_eq!(ended, done());
    let config = site.proxmox.config(FIRST);
    assert_eq!(config["hostpci0"], "0000:01:00.0");
    assert_eq!(config["unused0"], unused);
    let calls = &site.proxmox.changes()[changes..];
    assert!(calls[0].contains("/status/shutdown"), "{calls:?}");
    assert!(site.proxmox.is_running(FIRST));
    assert_eq!(site.row(system).await.power, Some(Power::Running));
    site.finish().await;
}

/// The mark is in the database before the first call that could mix the disks, and with it
/// all that ends when a system is off.
#[tokio::test]
async fn it_is_off_and_marked_before_proxmox_is_asked() {
    let (site, system, id) = site().await;
    run(
        &site,
        "CREATE TABLE seen AS SELECT power, wanted, restore_unfinished FROM machines LIMIT 0",
    )
    .await;
    run(
        &site,
        "CREATE FUNCTION see() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             INSERT INTO seen SELECT power, wanted, restore_unfinished FROM machines;
             RETURN NEW; END $$",
    )
    .await;
    run(
        &site,
        "CREATE TRIGGER see AFTER UPDATE ON jobs FOR EACH ROW
         WHEN (OLD.step = 'off' AND NEW.step = 'roll_back') EXECUTE FUNCTION see()",
    )
    .await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let before = site.proxmox.calls().len();
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    // In the same transaction as the step.
    let seen: Vec<(String, String, bool)> = sqlx::query_as("SELECT * FROM seen")
        .fetch_all(site.pool())
        .await
        .unwrap();
    assert_eq!(seen, [("stopped".into(), "running".into(), true)]);
    assert!(!site.proxmox.is_running(FIRST));
    assert!(site.proxmox.is_idle());
    assert_eq!(site.shown(system).await["state"], "restoring");

    // The service restarts there, twice.
    worker.kill().await;
    for _ in 0..2 {
        expire_leases(site.pool()).await;
        let worker = site.worker();
        soon(async {
            while reason(&site, system).await.is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        worker.kill().await;
        assert!(is_marked(&site, system).await);
        assert_eq!(times(&site, before, "/status/start"), 0);
    }
    let_go(&site).await;
    expire_leases(site.pool()).await;
    let worker = site.worker();
    assert_went_back(&site, system, id, true, "").await;
    worker.stop().await;
    assert_eq!(times(&site, before, "/status/start"), 1);
    site.finish().await;
}

/// Nobody may think later that the machine was good before, or that it was left on.
#[tokio::test]
async fn the_notes_of_off_are_saved_first() {
    for was_marked in [false, true] {
        let (site, system, id) = site().await;
        if was_marked {
            mark(&site).await;
        }
        asks_to_go_back(&site, system, id).await;
        let before = site.proxmox.calls().len();
        let worker = site.worker();
        // The answer to the first call of `off` never comes.
        site.proxmox.on_first(
            |call| call.contains("/status/shutdown"),
            |proxmox, n| proxmox.fail(n, How::Late(HOUR)),
        );
        until(|| times(&site, before, "/status/shutdown") > 0).await;
        worker.kill().await;
        let data = data(&site, system).await;
        assert_eq!(data["off_begun"], true, "{data}");
        assert_eq!(data["was_unfinished"], was_marked, "{data}");
        site.proxmox.recover();
        expire_leases(site.pool()).await;
        site.proxmox.hide_snapshot(FIRST, "autosnap");
        let error = failed(to_the_end(&site, system).await);
        assert_eq!(error.contains("Nothing was changed"), !was_marked);
        assert_eq!(is_marked(&site, system).await, was_marked);
        assert_eq!(site.proxmox.is_running(FIRST), !was_marked);
        assert_eq!(
            times(&site, before, "/status/start"),
            usize::from(!was_marked)
        );
        site.finish().await;
    }
}

#[tokio::test]
async fn after_a_way_that_was_not_gone() {
    // One that runs.
    let (site, system, id) = site().await;
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    failed(goes_back(&site, system, id).await);
    let error = assert_as_before(&site, system, id, "running").await;
    let shown = until_shown(&site, system, "running").await;
    assert_eq!(
        (&shown["error"], &shown["error_of"]),
        (&json!(error), &json!("restore"))
    );

    // One that is stopped.
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let changes = site.proxmox.changes().len();
    failed(goes_back(&site, system, id).await);
    let asked = &site.proxmox.changes()[changes..];
    assert!(
        asked.iter().all(|call| call.contains("/rollback")),
        "{asked:?}"
    );
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power, row.restore_unfinished),
        (Wanted::Stopped, Some(Power::Stopped), false)
    );
    assert_eq!(site.shown(system).await["state"], "stopped");
    assert_all_bytes(&site, "stopped");
    assert_eq!(does(&site, Does::Start, system).await, done());

    // That of somebody who is blocked meanwhile.
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    run(&site, "UPDATE users SET blocked = true WHERE NOT is_admin").await;
    let before = site.proxmox.calls().len();
    let_go(&site).await;
    failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(times(&site, before, "/status/start"), 0);
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power, row.restore_unfinished),
        (Wanted::Stopped, Some(Power::Stopped), false)
    );
    never_two_moments(&site.proxmox);
    site.finish().await;
}

/// It cannot be started any more. The job ends, and says what is so.
#[tokio::test]
async fn a_start_that_is_refused_ends_it() {
    let (site, system, id) = site().await;
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    site.proxmox.refuse("/status/start", 100);
    let before = site.proxmox.calls().len();
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.starts_with(UNCHANGED), "{error}");
    let tries = times(&site, before, "/status/start");
    assert!((1..=4).contains(&tries), "{tries}");
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power, row.restore_unfinished),
        (Wanted::Stopped, Some(Power::Stopped), false)
    );
    assert_eq!(site.shown(system).await["state"], "stopped");
    site.proxmox.recover();
    assert_eq!(does(&site, Does::Start, system).await, done());
    assert_all_bytes(&site, "");
    never_two_moments(&site.proxmox);
    site.finish().await;
}

/// Each time it is asked whether the machine runs, it has turned off again.
fn turns_off_again(proxmox: &FakeProxmox, starts: usize) {
    proxmox.on_first(
        |call| call.contains("/status/current"),
        move |proxmox, _| {
            let calls = proxmox.calls();
            let started = calls.iter().filter(|call| call.contains("/status/start"));
            if started.count() > starts && proxmox.is_running(FIRST) {
                proxmox.power_off(FIRST);
            }
            turns_off_again(proxmox, starts);
        },
    );
}

/// It is started again a few times, not for ever, and is not said to run.
#[tokio::test]
async fn a_machine_that_does_not_stay_on_ends_it() {
    let (site, system, id) = site().await;
    site.proxmox.hide_snapshot(FIRST, "autosnap");
    let starts = times(&site, 0, "/status/start");
    turns_off_again(&site.proxmox, starts);
    let error = failed(goes_back(&site, system, id).await);
    assert!(error.starts_with(UNCHANGED), "{error}");
    let tries = times(&site, 0, "/status/start") - starts;
    assert!((2..=6).contains(&tries), "{tries}");
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Stopped, Some(Power::Stopped))
    );
    never_two_moments(&site.proxmox);
    site.finish().await;
}

#[tokio::test]
async fn the_room_is_kept() {
    let short = Duration::from_millis(50);
    let site = Site::with(
        |platform| platform["max_running_cores"] = json!(2),
        |timing| timing.lock = short,
    )
    .await;
    let (site, system, id) = site_of(site).await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let other = site.created("other").await;
    assert_eq!(does(&site, Does::Stop, other).await, done());
    assert_eq!(does(&site, Does::Start, system).await, done());
    run(
        &site,
        "CREATE TABLE given_away AS SELECT system_id FROM machines LIMIT 0",
    )
    .await;
    run(
        &site,
        "CREATE FUNCTION give() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             INSERT INTO given_away VALUES (NEW.system_id); RETURN NEW; END $$",
    )
    .await;
    run(
        &site,
        "CREATE TRIGGER give AFTER UPDATE ON machines FOR EACH ROW
         WHEN (OLD.wanted = 'running' AND NEW.wanted = 'stopped') EXECUTE FUNCTION give()",
    )
    .await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    // A look at the platform does not give it away either.
    reconcile::once(site.state()).await;
    let reply = Does::Start.ask(&site.setup.ann().await, other).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let_go(&site).await;
    assert_went_back(&site, system, id, true, "").await;
    worker.stop().await;
    let given: i64 = sqlx::query_scalar("SELECT count(*) FROM given_away")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(given, 0);
    site.finish().await;
}

#[tokio::test]
async fn terminals_and_ports_end() {
    let (mut site, system, id) = site().await;
    site.setup.system = system;
    until_shown(&site, system, "running").await;
    let terminal = site.setup.terminal().await;
    let mut browser = site.setup.attached(terminal).await;
    add_used_port(site.pool(), site.setup.ann, system).await;
    // It reads the shared memory.
    let (router, ann) = (&site.setup.router, site.setup.ann);
    let agent = Agent::on(router, site.pool(), ann, system, Utc::now()).await;
    let ping = async || agent.ask("ping", json!({})).await.status;
    assert_eq!(ping().await, StatusCode::OK);
    assert_eq!(count(site.pool(), system).await, (1, 1, 1));
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    assert_eq!(ping().await, StatusCode::UNAUTHORIZED);
    // It keeps its address, and nobody is let in there any more.
    assert_eq!(count(site.pool(), system).await, (1, 0, 0));
    assert_eq!(browser.closed().await, 4503);
    let_go(&site).await;
    assert_went_back(&site, system, id, true, "").await;
    worker.stop().await;
    assert_eq!(ping().await, StatusCode::UNAUTHORIZED);
    site.finish().await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
    Vm,
    Tag,
    Right,
}

impl Lost {
    fn happens(self, proxmox: &FakeProxmox) {
        match self {
            Lost::Vm => proxmox.remove(FIRST),
            Lost::Tag => proxmox.set(FIRST, "tags", "triple-c"),
            Lost::Right => proxmox.revoke(&format!("/pool/{POOL}"), "VM.Audit"),
        }
    }
}

/// Right after the first call with `at` in it.
async fn ends_without_the_vm(at: &'static str, lost: Lost) {
    let case = format!("{at} {lost:?}");
    let (site, system, id) = site().await;
    site.proxmox.on_first(
        move |call| call.contains(at),
        move |proxmox, n| proxmox.meanwhile(n + 1, move |proxmox| lost.happens(proxmox)),
    );
    let before = site.proxmox.calls().len();
    failed(goes_back(&site, system, id).await);
    assert_eq!(times(&site, before, "/status/start"), 0, "{case}");
    assert_eq!(times(&site, before, "/rollback"), 0, "{case}");
    assert!(!is_marked(&site, system).await, "{case}");

    // The owner can still delete the system, or an admin has it forgotten.
    if lost == Lost::Vm {
        assert_eq!(does(&site, Does::Delete, system).await, done(), "{case}");
        assert!(!is_there(&site, system).await, "{case}");
    } else {
        failed(does(&site, Does::Delete, system).await);
        let path = format!("/api/admin/systems/{}/forget", system.0);
        let ask = async || {
            let body = Some(json!({ "name": "box" }));
            site.admin.send(Method::POST, &path, body).await.status
        };
        // It has to be seen like this twice, some time apart.
        ask().await;
        tokio::time::sleep(2 * AWAY).await;
        ask().await;
        if is_there(&site, system).await {
            assert_eq!(site.shown(system).await["state"], "failed", "{case}");
        }
    }
    site.finish().await;
}

#[tokio::test]
async fn the_vm_is_gone_in_the_middle() {
    for lost in [Lost::Vm, Lost::Tag, Lost::Right] {
        for at in ["/snapshot", "/status/shutdown"] {
            ends_without_the_vm(at, lost).await;
        }
    }
}

/// And when it is marked already. What cannot be proven to be ours is not asked about, and
/// the mark stays.
#[tokio::test]
async fn the_vm_of_a_marked_system_is_gone_in_the_middle() {
    let (site, system, id) = site().await;
    mark(&site).await;
    asks_to_go_back(&site, system, id).await;
    site.proxmox.on_first(
        |call| call.contains("/status/shutdown"),
        |proxmox, n| proxmox.meanwhile(n + 1, |proxmox| Lost::Tag.happens(proxmox)),
    );
    let before = site.proxmox.calls().len();
    let error = failed(to_the_end(&site, system).await);
    assert!(!error.contains("Nothing was changed"), "{error}");
    assert_eq!(times(&site, before, "/status/start"), 0);
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power, row.restore_unfinished),
        (Wanted::Stopped, Some(Power::Stopped), true)
    );
    site.finish().await;
}

/// Such as one whose plug was pulled: its connection seems to live on.
#[tokio::test]
async fn a_system_that_goes_back_is_disconnected() {
    let (site, system, id) = site().await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    // A machine that does not go off with the VM.
    run(&site, "UPDATE credentials SET state = 'revoked'").await;
    let (credential, ..) = enrol(site.pool(), system).await;
    let authorization = with_credential(&credential);
    let agent = stand_in("stays");
    let mut machine = Machine::connect(site.setup.address, &authorization, agent).await;
    until(|| site.state().hub.is_connected(system)).await;
    hold(&site).await;
    asks_to_go_back(&site, system, id).await;
    let worker = site.worker();
    until_step(&site, system, "roll_back").await;
    soon(machine.closed()).await;
    worker.stop().await;
    site.finish().await;
}

/// It stays marked however the attempt ends, and can be tried again.
#[tokio::test]
async fn a_marked_system_keeps_its_snapshot_and_mark_while_proxmox_is_away() {
    let (site, system, id) = site().await;
    cut_off(&site, system).await;
    asks_to_go_back(&site, system, id).await;
    let next = site.proxmox.calls().len() + 1;
    site.proxmox
        .fail_from(next, How::Away(Duration::from_millis(1)));
    let worker = site.worker();
    soon(async {
        while reason(&site, system).await.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    age(site.pool(), system, HOUR).await;
    let error = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert!(!error.contains("Nothing was changed"), "{error}");
    assert!(is_marked(&site, system).await);
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "failed");
    assert!(shown["error"].as_str().unwrap().starts_with(BETWEEN));
    let rows = rows(&site, system).await;
    assert_eq!((rows[0].id, rows[0].state), (id, SnapshotState::Ready));
    site.proxmox.recover();
    site.finish().await;
}
