//! Systems are deleted, with their VM and its disks and nothing else.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::json;
use triple_c_web::jobs::JobTiming;
use triple_c_web::machines::Power;
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;

mod common;

use common::creation::Site;
use common::enrol::add_system;
use common::jobs::{age, ended, quick, Worker, HOUR};
use common::machine::{soon, until};
use common::managed::*;
use common::proxmox::{How, Statistics, FIRST, POOL, STORAGE};

#[tokio::test]
async fn delete_needs_the_exact_name() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let path = format!("/api/systems/{}", system.0);
    let ann = site.setup.ann().await;
    for name in ["", "Box", "box ", " box", "bo", "boxx"] {
        let reply = delete(&ann, &path, name).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name:?}");
    }
    let admin = format!("/api/admin/systems/{}", system.0);
    let reply = delete(&site.admin, &admin, "Box").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(!is_waiting(&site, system).await);
    site.assert_whole(system, FIRST, "after the wrong names")
        .await;
    site.finish().await;
}

#[tokio::test]
async fn delete_destroys_the_vm_and_its_two_disks_only() {
    let site = Site::new().await;
    let other = FIRST + 50;
    let foreign = format!("{STORAGE}:vm-{other}-disk-0,size=8G");
    site.proxmox
        .add_guest(other, Some(POOL), &[("scsi0", &foreign)]);
    // A volume of the same VMID that is not in the VM's configuration.
    let stray = format!("{STORAGE}:vm-{FIRST}-disk-77");
    let template = site.proxmox.volumes();
    let system = site.created("box").await;
    let row = site.row(system).await;
    site.proxmox
        .add_guest(other + 1, None, &[("scsi0", &format!("{stray},size=1G"))]);

    assert_eq!(does(&site, Does::Delete, system).await, done());

    assert!(!is_there(&site, system).await);
    let mut expected = vec![
        row.os_volume.unwrap().as_str().to_owned(),
        row.data_volume.unwrap().as_str().to_owned(),
        format!("{STORAGE}:vm-{FIRST}-cloudinit"),
    ];
    let mut destroyed = site.proxmox.destroyed();
    expected.sort();
    destroyed.sort();
    assert_eq!(destroyed, expected);
    let mut left = template;
    left.push(stray);
    left.sort();
    assert_eq!(site.proxmox.volumes(), left);
    assert!(!site.proxmox.guests().contains(&FIRST));
    assert!(site.proxmox.guests().contains(&other));
    let calls = site.proxmox.changes();
    let call = calls
        .iter()
        .find(|call| call.starts_with("DELETE"))
        .unwrap();
    assert!(call.contains("purge=1") && call.contains("destroy-unreferenced-disks=0"));
    // Its address and VMID are free again.
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM machines")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
    site.finish().await;
}

#[tokio::test]
async fn delete_refuses_a_disk_it_does_not_know() {
    let volume = format!("{STORAGE}:vm-{FIRST}-disk-9");
    let other = format!("{STORAGE}:vm-{}-disk-0", FIRST + 1);
    for (slot, value) in [
        ("scsi2", format!("{volume},size=1G")),
        ("virtio0", format!("{other},size=1G")),
        ("unused0", volume.clone()),
        ("scsi1", format!("{volume},size=20G")),
        ("scsi0", format!("{volume},size=20G")),
        // A disk of the host, which is no volume.
        ("scsi3", "/dev/disk/by-id/ata-example".into()),
    ] {
        let site = Site::new().await;
        let system = site.created("box").await;
        site.proxmox.set(FIRST, slot, &value);
        let volumes = site.volumes();
        let (state, error) = does(&site, Does::Delete, system).await;
        assert_eq!(state, "failed", "{slot}");
        let error = error.unwrap();
        assert!(error.contains(slot), "{slot}: {error}");
        assert!(
            error.contains("an administrator has to look at it"),
            "{error}"
        );
        assert_kept(&site, system, &volumes, slot).await;
        assert!(site.proxmox.is_running(FIRST), "{slot}");
        assert_eq!(site.proxmox.config(FIRST)["protection"], "1", "{slot}");
        site.finish().await;
    }
}

/// Somebody attaches it between the first look and the end.
#[tokio::test]
async fn a_disk_that_comes_late_is_not_destroyed_either() {
    for text in ["/status/stop", "protection=0", "DELETE"] {
        let site = Site::new().await;
        let system = site.created("box").await;
        site.proxmox.on_first(
            move |call| call.contains(text),
            |proxmox, _| {
                let value = format!("{STORAGE}:vm-{FIRST}-disk-9,size=1G");
                proxmox.set(FIRST, "scsi2", &value);
            },
        );
        let (state, error) = does(&site, Does::Delete, system).await;
        if text == "DELETE" {
            // Proxmox was asked already, a moment before: too late for anybody.
            assert_eq!(state, "done", "{error:?}");
        } else {
            assert_eq!(state, "failed", "{text}");
            assert!(error.unwrap().contains("scsi2"), "{text}");
            assert_eq!(site.proxmox.destroyed(), [""; 0], "{text}");
            assert!(is_there(&site, system).await, "{text}");
        }
        site.finish().await;
    }
}

#[tokio::test]
async fn delete_refuses_a_vm_outside_the_pool_or_without_our_tags() {
    for case in [
        "no pool",
        "another pool",
        "no tags",
        "another system's tags",
    ] {
        let site = Site::new().await;
        let system = site.created("box").await;
        let volumes = site.volumes();
        let tags = site.proxmox.config(FIRST)["tags"].clone();
        match case {
            "no pool" => site.proxmox.move_to_pool(FIRST, None),
            "another pool" => site.proxmox.move_to_pool(FIRST, Some("other")),
            "no tags" => site.proxmox.unset(FIRST, "tags"),
            _ => {
                let other = uuid::Uuid::new_v4().to_string();
                let tags = tags.replace(&system.0.to_string(), &other);
                assert_ne!(tags, site.proxmox.config(FIRST)["tags"]);
                site.proxmox.set(FIRST, "tags", &tags);
            }
        }
        let before = site.proxmox.changes().len();
        let (state, error) = does(&site, Does::Delete, system).await;
        assert_eq!(state, "failed", "{case}");
        let error = error.unwrap();
        assert!(
            error.contains("an administrator has to look at it"),
            "{case}: {error}"
        );
        assert_eq!(site.proxmox.changes().len(), before, "{case}");
        assert_kept(&site, system, &volumes, case).await;

        // Once it is as it was, the system can be deleted.
        site.proxmox.move_to_pool(FIRST, Some(POOL));
        site.proxmox.set(FIRST, "tags", &tags);
        assert_eq!(does(&site, Does::Delete, system).await, done(), "{case}");
        assert_deleted(&site, system, case).await;
        site.finish().await;
    }
}

/// It is moved away when its deletion is half done, and comes back.
#[tokio::test]
async fn a_vm_that_leaves_the_pool_on_the_way_is_kept() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let volumes = site.volumes();
    site.proxmox.on_first(
        |call| call.contains("/status/stop"),
        |proxmox, _| proxmox.move_to_pool(FIRST, None),
    );
    let (state, _) = does(&site, Does::Delete, system).await;
    assert_eq!(state, "failed");
    assert_kept(&site, system, &volumes, "moved").await;
    // So that its owner asks before they try it again.
    assert_eq!(site.shown(system).await["is_lost"], true);
    site.finish().await;
}

#[tokio::test]
async fn delete_of_a_failed_system_needs_no_proxmox() {
    let site = Site::new().await;
    let next = site.proxmox.calls().len() + 1;
    site.proxmox.fail_from(next, How::FailTask);
    let system = site.create("box").await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert_eq!(site.row(system).await.vmid, None);
    // Nobody ever had files there.
    assert_eq!(site.shown(system).await["is_lost"], false);
    let by_hand = add_system(site.pool(), site.setup.ann, "by hand").await;
    // Nothing answers any more.
    site.proxmox.fail_from(next, How::Refuse(595));
    let calls = site.proxmox.calls().len();
    let ann = site.setup.ann().await;
    let worker = site.worker();
    for (system, name) in [(system, "box"), (by_hand, "by hand")] {
        let path = format!("/api/systems/{}", system.0);
        let reply = delete(&ann, &path, name).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED);
        assert_eq!(ended(site.pool(), system).await, done());
        assert!(!is_there(&site, system).await);
    }
    worker.stop().await;
    assert_eq!(site.proxmox.calls().len(), calls);
    site.finish().await;
}

#[tokio::test]
async fn a_vm_that_somebody_removed_is_forgotten() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.remove(FIRST);
    let before = site.proxmox.changes().len();
    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert!(!is_there(&site, system).await);
    assert_eq!(site.proxmox.changes().len(), before);
    site.finish().await;
}

/// The row that a failed creation left, since its VM could not be proven.
#[tokio::test]
async fn what_a_failed_creation_left_is_only_deleted_once_it_is_seen_to_be_gone() {
    let site = Site::new().await;
    let system = site.created("box").await;
    sqlx::query("UPDATE machines SET data_ready = false, failure = 'left', wanted = 'stopped'")
        .execute(site.pool())
        .await
        .unwrap();
    site.proxmox.move_to_pool(FIRST, None);
    let volumes = site.volumes();
    let address = site.row(system).await.address;
    let (state, error) = does(&site, Does::Delete, system).await;
    assert_eq!(state, "failed");
    assert!(error
        .unwrap()
        .contains("an administrator has to look at it"));
    assert_kept(&site, system, &volumes, "left").await;
    assert_eq!(site.row(system).await.address, address);
    site.proxmox.remove(FIRST);
    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert!(!is_there(&site, system).await);
    site.finish().await;
}

/// Whatever Proxmox says, for hours: once something may be destroyed, there is
/// no way back.
#[tokio::test]
async fn a_vm_that_cannot_be_destroyed_is_tried_for_ever() {
    let site = Site::new().await;
    let system = site.created("box").await;
    asks(&site, Does::Delete, system).await;
    site.proxmox.refuse("purge=1", 50);
    let worker = site.worker();
    common::machine::soon(async {
        while site.place(system).await.0 != "destroy" {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await;
    age(site.pool(), system, HOUR).await;
    let ended = ended(site.pool(), system).await;
    assert_eq!(ended.0, "done", "{ended:?}");
    worker.stop().await;
    let asked = site.proxmox.changes();
    assert!(
        asked
            .iter()
            .filter(|call| call.starts_with("DELETE"))
            .count()
            > 50
    );
    assert_deleted(&site, system, "at last").await;
    site.finish().await;
}

#[tokio::test]
async fn deleting_closes_terminals_with_4404_and_the_connector_is_refused() {
    let mut site = Site::new().await;
    let system = site.created("box").await;
    site.setup.system = system;
    let terminal = site.setup.terminal().await;
    let mut browser = site.setup.attached(terminal).await;
    // Nobody works on the job yet.
    asks(&site, Does::Delete, system).await;
    assert_eq!(browser.closed().await, 4404);
    assert_eq!(site.good_credentials(system).await, 0);
    assert!(!site.state().hub.is_connected(system));
    assert_eq!(site.shown(system).await["state"], "deleting");
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!site.state().hub.is_connected(system));
    let ann = site.setup.ann().await;
    // One that is attached now is told the same.
    let path = site.setup.attach_path(terminal);
    let mut late = site.setup.open(&ann, &path).await.unwrap();
    assert_eq!(late.closed().await, 4404);
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    let reply = ann.get(&format!("/api/systems/{}", system.0)).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    site.finish().await;
}

/// The failure of a deletion stays shown, and the power is still followed.
#[tokio::test]
async fn a_system_that_was_not_deleted_is_not_started_but_followed() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.set(
        FIRST,
        "scsi2",
        &format!("{STORAGE}:vm-{FIRST}-disk-9,size=1G"),
    );
    assert_eq!(does(&site, Does::Delete, system).await.0, "failed");
    let reply = Does::Start.ask(&site.setup.ann().await, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    site.proxmox.set_statistics(Statistics::Live);
    site.proxmox.power_off(FIRST);
    reconcile::once(site.state()).await;
    let row = site.row(system).await;
    assert_eq!(row.power, Some(Power::Stopped));
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], "failed");
    assert_eq!(shown["error"], json!(row.failure.unwrap()));
    site.finish().await;
}

/// Such as for a backup, which is not disturbed.
#[tokio::test]
async fn a_locked_vm_is_waited_for() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.set(FIRST, "lock", "backup");
    let before = site.proxmox.changes().len();
    asks(&site, Does::Delete, system).await;
    let worker = site.worker();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(is_waiting(&site, system).await);
    assert_eq!(site.proxmox.changes().len(), before);
    site.proxmox.unset(FIRST, "lock");
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_deleted(&site, system, "unlocked").await;
    site.finish().await;
}

/// Somebody holds the VM for hours. That is said, and it is tried on.
#[tokio::test]
async fn a_deletion_that_hangs_asks_for_an_administrator() {
    let site = Site::new().await;
    let system = site.created("box").await;
    asks(&site, Does::Delete, system).await;
    let next = site.proxmox.calls().len();
    site.proxmox.on_first(
        |call| call.starts_with("DELETE"),
        |proxmox, _| proxmox.hold_lock(FIRST, true),
    );
    let worker = site.worker();
    until(|| {
        let calls = site.proxmox.calls();
        calls[next..].iter().any(|call| call.starts_with("DELETE"))
    })
    .await;
    age(site.pool(), system, HOUR).await;
    soon(async {
        loop {
            let error: Option<String> = sqlx::query_scalar(
                "SELECT error FROM jobs WHERE system_id = $1 AND kind = 'delete'",
            )
            .bind(system)
            .fetch_one(site.pool())
            .await
            .unwrap();
            if error.is_some_and(|e| e.contains("an administrator has to look at Proxmox")) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await;
    assert!(is_there(&site, system).await);
    site.proxmox.hold_lock(FIRST, false);
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_deleted(&site, system, "at last").await;
    site.finish().await;
}

/// Of a call whose answer was lost: what it began is not begun again.
#[tokio::test]
async fn a_deletion_waits_for_what_is_under_way() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let time = std::time::Duration::from_millis(500);
    site.proxmox.lose_answer_to("/status/stop", time);
    assert_eq!(does(&site, Does::Delete, system).await, done());
    let changes = site.proxmox.changes();
    let stops = changes.iter().filter(|call| call.contains("/status/stop"));
    assert_eq!(stops.count(), 1, "{changes:#?}");
    site.finish().await;
}

/// A listing can be wrong for a moment.
#[tokio::test]
async fn a_vm_that_is_out_of_sight_for_a_moment_is_still_deleted() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.move_to_pool(FIRST, None);
    asks(&site, Does::Delete, system).await;
    // Each look asks for tasks, for the guests and for the number.
    let next = site.proxmox.calls().len() + 1;
    site.proxmox
        .meanwhile(next + 6, |proxmox| proxmox.move_to_pool(FIRST, Some(POOL)));
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_deleted(&site, system, "seen again").await;
    site.finish().await;
}

#[tokio::test]
async fn a_vm_that_somebody_starts_meanwhile_is_turned_off_again() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.on_first(
        |call| call.contains("protection=0"),
        |proxmox, _| proxmox.power_on(FIRST),
    );
    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert_deleted(&site, system, "started").await;
    site.finish().await;
}

/// It got its description with the clone, and its tags never.
#[tokio::test]
async fn what_a_failed_creation_left_is_known_by_its_description() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.unset(FIRST, "tags");
    // A system that was ready had its tags.
    assert_eq!(does(&site, Does::Delete, system).await.0, "failed");
    sqlx::query("UPDATE machines SET data_ready = false, failure = 'left', wanted = 'stopped'")
        .execute(site.pool())
        .await
        .unwrap();
    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert_deleted(&site, system, "left").await;
    site.finish().await;
}

/// For hours, before anything is removed. The owner is told so.
#[tokio::test]
async fn a_deletion_waits_as_long_as_proxmox_is_away_or_busy() {
    for (step, is_away) in [
        ("check", true),
        ("check", false),
        ("off", true),
        ("off", false),
    ] {
        let case = format!("{step}, away: {is_away}");
        let site = Site::new().await;
        let system = site.created("box").await;
        asks(&site, Does::Delete, system).await;
        let begins = move |proxmox: &common::proxmox::FakeProxmox, call| match is_away {
            true => proxmox.fail_from(call, How::Refuse(595)),
            false => proxmox.set(FIRST, "lock", "backup"),
        };
        match step {
            "check" => begins(&site.proxmox, site.proxmox.calls().len() + 1),
            _ => site.proxmox.on_first(
                |call| call.contains("/status/stop"),
                move |proxmox, call| {
                    begins(proxmox, call);
                    // It is not turned off yet.
                    proxmox.fail(call, How::Refuse(595));
                },
            ),
        }
        let worker = site.worker();
        until_it_waits(&site, system, step).await;
        age(site.pool(), system, HOUR).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(is_waiting(&site, system).await, "{case}");
        let shown = site.shown(system).await;
        assert_eq!(shown["state"], "deleting", "{case}");
        let error = shown["error"].as_str().unwrap();
        assert!(
            error.contains("waits and goes on by itself"),
            "{case}: {error}"
        );
        let why = if is_away { "595" } else { "backup" };
        assert!(error.contains(why), "{case}: {error}");
        assert_eq!(site.proxmox.destroyed(), [""; 0], "{case}");
        site.proxmox.recover();
        site.proxmox.unset(FIRST, "lock");
        assert_eq!(ended(site.pool(), system).await, done(), "{case}");
        worker.stop().await;
        assert_deleted(&site, system, &case).await;
        site.finish().await;
    }
}

/// Waiting does not give a token its rights back.
#[tokio::test]
async fn a_deletion_that_proxmox_forbids_fails_and_names_the_way_out() {
    for status in [401, 403, 500] {
        let site = Site::new().await;
        let system = site.created("box").await;
        let volumes = site.volumes();
        let next = site.proxmox.calls().len() + 1;
        site.proxmox.fail_from(next, How::Refuse(status));
        let (state, error) = does(&site, Does::Delete, system).await;
        assert_eq!(state, "failed", "{status}");
        let error = error.unwrap();
        for part in [
            "nothing was removed",
            "an administrator has to look at",
            "deleted again",
        ] {
            assert!(error.contains(part), "{status}: {error}");
        }
        site.proxmox.recover();
        assert_kept(&site, system, &volumes, "forbidden").await;
        site.finish().await;
    }
}

/// A deletion that hears what its last look at the VM found only once
/// `recover` is called. What is left to do is the DELETE.
async fn about_to_destroy() -> (Site, SystemId, Worker) {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.power_off(FIRST);
    site.proxmox.unset(FIRST, "protection");
    asks(&site, Does::Delete, system).await;
    // Two for each look, and two more right before the DELETE.
    let (seen, held) = (AtomicUsize::new(0), Arc::new(AtomicUsize::new(0)));
    let is_last = move |call: &str| {
        call.contains(&format!("/{FIRST}/config")) && seen.fetch_add(1, Ordering::SeqCst) == 7
    };
    let number = held.clone();
    site.proxmox.on_first(is_last, move |proxmox, call| {
        number.store(call, Ordering::SeqCst);
        proxmox.fail(call, How::Held);
    });
    let worker = site.worker();
    until(|| {
        let number = held.load(Ordering::SeqCst);
        number > 0 && site.proxmox.calls().len() >= number
    })
    .await;
    assert_eq!(site.place(system).await.0, "destroy");
    (site, system, worker)
}

/// A slow database must not leave time for the VM to become another one.
#[tokio::test]
async fn nothing_is_destroyed_long_after_it_was_looked_at() {
    let (site, system, worker) = about_to_destroy().await;
    let mut tx = site.pool().begin().await.unwrap();
    sqlx::query("SELECT 1 FROM jobs WHERE state = 'waiting' FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    site.proxmox.recover();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let theirs = format!("{STORAGE}:vm-{FIRST}-disk-7");
    site.proxmox
        .set(FIRST, "scsi5", &format!("{theirs},size=8G"));
    tx.rollback().await.unwrap();
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("scsi5"));
    assert_eq!(site.proxmox.destroyed(), [""; 0]);
    worker.stop().await;
    site.finish().await;
}

#[tokio::test]
async fn nothing_is_destroyed_while_the_database_is_out_of_order() {
    let (site, system, worker) = about_to_destroy().await;
    let rename = async |from: &str, to: &str| {
        let sql = format!("ALTER TABLE {from} RENAME TO {to}");
        let done = sqlx::query(sqlx::AssertSqlSafe(sql));
        done.execute(site.pool()).await.unwrap();
    };
    rename("jobs", "gone").await;
    site.proxmox.recover();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(site.proxmox.guests().contains(&FIRST));
    assert_eq!(site.proxmox.destroyed(), [""; 0]);
    rename("gone", "jobs").await;
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_deleted(&site, system, "in order again").await;
    site.finish().await;
}

/// Such as one on a storage that hangs. There is room for one job.
#[tokio::test]
async fn a_task_that_never_ends_does_not_hold_up_others() {
    for (what, text) in [
        (Does::Delete, "/status/stop"),
        (Does::Stop, "/status/shutdown"),
    ] {
        for is_heard in [true, false] {
            let case = format!("{text}, {is_heard}");
            let site = Site::with(
                |_| {},
                |timing| {
                    timing.task_most = Duration::from_millis(50);
                    timing.shutdown = Duration::from_millis(10);
                },
            )
            .await;
            let system = site.created("box").await;
            let other = site.created("other").await;
            site.proxmox.power_off(FIRST + 1);
            if is_heard {
                site.proxmox.on_first(
                    move |call| call.contains(text),
                    |proxmox, _| proxmox.tasks_take(HOUR),
                );
            } else {
                site.proxmox.lose_answer_to(text, HOUR);
            }
            asks(&site, what, system).await;
            let worker = site.worker_with(JobTiming {
                at_once: 1,
                ..quick()
            });
            until(|| {
                let calls = site.proxmox.calls();
                calls.iter().any(|call| call.contains(text))
            })
            .await;
            asks(&site, Does::Stop, other).await;
            assert_eq!(ended(site.pool(), other).await, done(), "{case}");
            assert!(is_waiting(&site, system).await, "{case}");
            worker.stop().await;
            site.finish().await;
        }
    }
}
