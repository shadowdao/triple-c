//! The OS disk that a rebuild leaves is destroyed later, by itself, and nothing
//! else ever is. The system is in use meanwhile, whatever becomes of that.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::leftover;
use triple_c_web::machines::Wanted;
use triple_c_web::systems::SystemId;

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At, ONCE, TASKS};
use common::creation::Site;
use common::jobs::ended;
use common::machine::{soon, until};
use common::managed::{does, done, is_there, is_waiting, Does};
use common::proxmox::{How, FIRST, STORAGE};
use common::rebuild::*;

/// Ann's system has a new machine, and the old one's disk is still there.
/// `calls` counts from now on.
async fn rebuilt() -> (Site, Before) {
    let (site, before) = asked().await;
    let worker = site.worker();
    let ended = ended(site.pool(), before.system).await;
    assert_eq!(ended, ("done".into(), None));
    worker.stop().await;
    let calls = site.proxmox.calls().len();
    (site, Before { calls, ..before })
}

fn changes(site: &Site, before: &Before) -> Vec<String> {
    let calls = site.proxmox.calls().into_iter().skip(before.calls);
    calls.filter(|call| !call.starts_with("GET ")).collect()
}

/// What an admin sees of it.
async fn seen(site: &Site) -> Value {
    let reply = site.admin.get("/api/admin/systems").await;
    let all = reply.json();
    all.as_array().unwrap()[0]["leftovers"].clone()
}

async fn error(site: &Site, system: SystemId) -> String {
    let left = leftovers(site, system).await;
    left[0].error.clone().unwrap_or_default()
}

/// The disk is gone, the VM protected, and the system as it was.
async fn assert_gone(site: &Site, before: &Before, case: &str) {
    assert_eq!(leftovers(site, before.system).await, [], "{case}");
    assert_eq!(
        site.proxmox.destroyed(),
        std::slice::from_ref(&before.os),
        "{case}"
    );
    assert_eq!(site.volumes().len(), 3, "{case}");
    assert_in_order(site, before.system, case).await;
    assert_kept(site, before, case);
    assert!(site.proxmox.is_running(FIRST), "{case}");
}

/// The disk is there, and so is the protection.
async fn assert_still_there(site: &Site, before: &Before, case: &str) {
    assert_eq!(leftovers(site, before.system).await.len(), 1, "{case}");
    assert_eq!(site.proxmox.destroyed(), [""; 0], "{case}");
    assert_in_order(site, before.system, case).await;
    assert_kept(site, before, case);
}

#[tokio::test]
async fn the_old_disk_is_destroyed_with_little_time_without_protection() {
    let (site, before) = rebuilt().await;
    assert_still_there(&site, &before, "").await;
    let state = site.state().clone();
    let run = tokio::spawn(leftover::run(state.clone(), state.stopping.clone()));
    until(|| site.proxmox.destroyed().len() == 1).await;
    soon(async {
        while !leftovers(&site, before.system).await.is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    assert_gone(&site, &before, "").await;
    let changes = changes(&site, &before);
    assert_eq!(changes.len(), 3, "{changes:#?}");
    for (change, what) in changes
        .iter()
        .zip(["protection=0", "delete=unused0", "protection=1"])
    {
        assert!(change.contains(what), "{changes:#?}");
    }
    state.stopping.cancel();
    soon(run).await.unwrap();
    site.finish().await;
}

/// It does not wait for its minute.
#[tokio::test]
async fn a_rebuild_that_ends_wakes_the_clean_up() {
    let (site, before) = asked().await;
    let state = site.state().clone();
    let run = tokio::spawn(leftover::run(state.clone(), state.stopping.clone()));
    let worker = site.worker();
    until(|| site.proxmox.destroyed().len() == 1).await;
    assert_eq!(site.proxmox.destroyed(), [before.os]);
    worker.stop().await;
    state.stopping.cancel();
    soon(run).await.unwrap();
    site.finish().await;
}

/// The owner has a system that works, and an admin sees the rest.
#[tokio::test]
async fn a_disk_that_cannot_be_destroyed_is_in_nobodys_way() {
    let (site, before) = rebuilt().await;
    let system = before.system;
    site.proxmox.refuse("delete=", usize::MAX);
    leftover::once(site.state()).await;
    assert_still_there(&site, &before, "").await;
    let shown = seen(&site).await;
    assert_eq!(shown[0]["volume"], before.os);
    assert!(shown[0]["error"].as_str().unwrap().contains("Proxmox"));
    let owners = site.shown(system).await;
    assert_eq!(owners["state"], "running");
    assert_eq!(owners["error"], Value::Null);
    assert!(!owners.to_string().contains(&before.os), "{owners}");

    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert_eq!(does(&site, Does::Start, system).await, done());
    // The next rebuild leaves another, and takes neither for the other.
    let second = asks(&site, system).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    let new = site.proxmox.volume(FIRST, "scsi0").unwrap();
    assert!(new != before.os && new != second.os, "{new}");
    let left = leftovers(&site, system).await.into_iter();
    let left: Vec<String> = left.map(|left| left.volume).collect();
    assert_eq!(left, [before.os.clone(), second.os.clone()]);
    assert_in_order(&site, system, "").await;
    assert_kept(&site, &second, "");

    // A third one that goes back leaves its own copy, and both of the others.
    site.setup.fake.tmux().read_only = true;
    asks(&site, system).await;
    let worker = site.worker();
    soon(async {
        while site.place(system).await.0 != "verify" {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    common::jobs::age(site.pool(), system, common::jobs::HOUR).await;
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert_eq!(site.proxmox.volume(FIRST, "scsi0"), Some(new.clone()));
    assert_eq!(leftovers(&site, system).await.len(), 3);
    assert_in_order(&site, system, "").await;

    // All go once that is possible, and nothing else.
    site.proxmox.recover();
    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    assert_eq!(leftovers(&site, system).await, []);
    assert_eq!(site.proxmox.destroyed().len(), 3);
    assert_eq!(site.proxmox.volume(FIRST, "scsi0"), Some(new));
    assert_kept(&site, &before, "");
    assert_in_order(&site, system, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_system_with_a_leftover_can_be_deleted() {
    let (site, before) = rebuilt().await;
    site.proxmox.refuse("delete=", usize::MAX);
    leftover::once(site.state()).await;
    assert_eq!(does(&site, Does::Delete, before.system).await, done());
    assert!(!is_there(&site, before.system).await);
    assert_eq!(site.volumes(), [""; 0]);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM leftovers")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(left, 0);
    site.finish().await;
}

/// It waits a minute, then two, and at last a day.
#[tokio::test]
async fn it_is_tried_less_and_less_often() {
    let (site, before) = rebuilt().await;
    site.proxmox.refuse("protection=0", usize::MAX);
    for tries in 0..14 {
        clean_up_is_due(&site).await;
        leftover::once(site.state()).await;
        let wait: f64 = sqlx::query_scalar(
            "SELECT extract(epoch FROM not_before - clock_timestamp())::float8 FROM leftovers",
        )
        .fetch_one(site.pool())
        .await
        .unwrap();
        let expected = (60 * 2_u32.pow(tries)).min(24 * 60 * 60);
        let expected = f64::from(expected);
        assert!(
            wait <= expected && wait > expected - 10.0,
            "{tries}: {wait}"
        );
    }
    let calls = site.proxmox.calls().len();
    leftover::once(site.state()).await;
    assert_eq!(site.proxmox.calls().len(), calls);
    assert_still_there(&site, &before, "").await;
    site.finish().await;
}

/// The protection is worth more than the disk, so that does not wait longer.
#[tokio::test]
async fn a_vm_without_protection_does_not_wait_longer_each_time() {
    let (site, before) = rebuilt().await;
    site.proxmox.refuse("protection=1", usize::MAX);
    for _ in 0..5 {
        clean_up_is_due(&site).await;
        leftover::once(site.state()).await;
    }
    let wait: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM not_before - clock_timestamp())::float8 FROM leftovers",
    )
    .fetch_one(site.pool())
    .await
    .unwrap();
    assert!(wait <= 60.0, "{wait}");
    assert_eq!(site.proxmox.destroyed(), std::slice::from_ref(&before.os));
    assert_eq!(leftovers(&site, before.system).await.len(), 1);
    // Not even the look at the VM works, and still it is known.
    site.proxmox.refuse("/config", usize::MAX);
    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    let is_open: bool = sqlx::query_scalar("SELECT is_open FROM leftovers")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert!(is_open);

    site.proxmox.recover();
    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    assert_gone(&site, &before, "").await;
    site.finish().await;
}

/// One that has begun, and waits for its first look at the VM.
async fn slow_clean_up(site: &Site) -> tokio::task::JoinHandle<()> {
    let first = site.proxmox.calls().len() + 1;
    let slow = How::Late(Duration::from_millis(400));
    site.proxmox.fail(first, slow);
    let state = site.state().clone();
    let clean_up = tokio::spawn(async move { leftover::once(&state).await });
    soon(async {
        let query = "SELECT EXISTS (SELECT 1 FROM leftovers WHERE lease IS NOT NULL)";
        while !sqlx::query_scalar::<_, bool>(query)
            .fetch_one(site.pool())
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    clean_up
}

/// A clean-up changes the VM's configuration, and so may a job.
#[tokio::test]
async fn it_never_works_together_with_a_job() {
    let (site, before) = rebuilt().await;
    let system = before.system;
    // A job that nobody has begun yet.
    let path = format!("/api/systems/{}/stop", system.0);
    let ann = site.setup.ann().await;
    let reply = ann.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    leftover::once(site.state()).await;
    assert_eq!(changes(&site, &before), [""; 0]);
    assert_eq!(leftovers(&site, system).await[0].error, None);
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;

    // And one that is asked for meanwhile.
    let clean_up = slow_clean_up(&site).await;
    let worker = site.worker();
    let path = format!("/api/systems/{}/start", system.0);
    let reply = ann.send(Method::POST, &path, None).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    // The worker would have begun it by then.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(is_waiting(&site, system).await);
    assert!(!clean_up.is_finished());
    soon(clean_up).await.unwrap();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    let changes = changes(&site, &before);
    let at = |what: &str| changes.iter().position(|call| call.contains(what)).unwrap();
    assert!(at("protection=1") < at("/status/start"), "{changes:#?}");
    assert_gone(&site, &before, "").await;
    site.finish().await;
}

/// Nor do two of the same system, as when two of this service run.
#[tokio::test]
async fn two_clean_ups_do_not_work_on_one_vm() {
    let (site, before) = rebuilt().await;
    let first = slow_clean_up(&site).await;
    soon(async {
        while site.proxmox.calls().len() == before.calls {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    leftover::once(site.state()).await;
    assert_eq!(site.proxmox.calls().len(), before.calls + 1);
    assert!(!first.is_finished());
    soon(first).await.unwrap();
    assert_eq!(changes(&site, &before).len(), 3);
    assert_gone(&site, &before, "").await;
    site.finish().await;
}

/// Whoever was away for longer than its lease changes nothing any more.
#[tokio::test]
async fn a_clean_up_whose_time_is_over_changes_nothing() {
    let (site, before) = rebuilt().await;
    let pool = site.pool().clone();
    site.proxmox.on_first(
        |call| call.contains("/snapshot"),
        move |_, _| {
            let sooner = "UPDATE leftovers SET lease_until = clock_timestamp() + interval '44 s'";
            holds(&pool, sooner, Duration::ZERO);
        },
    );
    leftover::once(site.state()).await;
    assert_eq!(changes(&site, &before), [""; 0]);
    assert_still_there(&site, &before, "").await;
    site.finish().await;
}

/// The database does not answer between the last look at the VM and the drop, and
/// an administrator attaches a disk meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drop_that_waits_for_the_database_is_not_made_on_an_old_look() {
    for (time, is_called) in [(1, true), (7, false)] {
        let (site, before) = rebuilt().await;
        let pool = site.pool().clone();
        let theirs = format!("{STORAGE}:vm-{FIRST}-disk-9");
        let volume = theirs.clone();
        site.proxmox.on_first(
            |call| call.contains("protection=0"),
            move |proxmox, _| {
                proxmox.on_first(
                    |call| call.contains("/snapshot"),
                    move |proxmox, _| {
                        let lock = "SELECT 1 FROM leftovers FOR UPDATE";
                        holds(&pool, lock, Duration::from_secs(time));
                        proxmox.set(FIRST, "scsi3", &format!("{volume},size=1G"));
                    },
                );
            },
        );
        leftover::once(site.state()).await;
        let changes = changes(&site, &before);
        let drops = changes.iter().filter(|call| call.contains("delete="));
        // The early one names the configuration that was looked at, so Proxmox
        // refuses it.
        assert_eq!(drops.count(), usize::from(is_called), "{changes:#?}");
        assert_eq!(site.proxmox.destroyed(), [""; 0], "{time}");
        let config = site.proxmox.config(FIRST);
        assert!(config["scsi3"].starts_with(&theirs), "{time}");
        assert_eq!(config["unused0"], before.os, "{time}");
        assert_eq!(config["protection"], "1", "{time}");
        assert_kept(&site, &before, "");
        site.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn each_call_may_go_wrong_or_be_the_last() {
    let (site, before) = rebuilt().await;
    leftover::once(site.state()).await;
    let count = site.proxmox.calls().len() - before.calls;
    site.finish().await;
    let how: Vec<Option<How>> = ONCE.into_iter().chain(TASKS).map(Some).collect();
    // `None`: the process dies.
    let how: Vec<Option<How>> = how.into_iter().chain([None]).collect();
    let cases = pairs(At::all(count, &CLEAN_UP), &how);
    let hit = all(cases, |(call, how)| async move {
        let (site, before) = rebuilt().await;
        let case = format!("{call:?} {how:?}");
        let how_it_goes = how.unwrap_or(How::Late(common::jobs::HOUR));
        call.when(&site, before.calls, move |p, n| p.fail(n, how_it_goes));
        match how {
            Some(_) => {
                leftover::once(site.state()).await;
                if leftovers(&site, before.system).await.is_empty() {
                    assert_gone(&site, &before, &case).await;
                }
            }
            None => {
                let state = site.state().clone();
                let run = tokio::spawn(async move { leftover::once(&state).await });
                soon(async {
                    while call.number(&site, before.calls).is_none() && !run.is_finished() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                })
                .await;
                run.abort();
                let _ = run.await;
            }
        }
        assert_kept(&site, &before, &case);
        site.proxmox.recover();
        for _ in 0..2 {
            clean_up_is_due(&site).await;
            leftover::once(site.state()).await;
        }
        assert_gone(&site, &before, &case).await;
        let hit = hit(&site, before.calls, call);
        site.finish().await;
        hit
    })
    .await;
    assert_all_hit(&CLEAN_UP, &hit);
}

/// After a refusal the VM is protected at once, and not with the next try.
#[tokio::test]
async fn a_refused_change_leaves_the_vm_protected() {
    for text in ["protection=0", "delete="] {
        let (site, before) = rebuilt().await;
        site.proxmox.refuse(text, usize::MAX);
        leftover::once(site.state()).await;
        assert_still_there(&site, &before, text).await;
        site.finish().await;
    }
}

/// Any change to the VM would complete it, and with it somebody's disk could go.
#[tokio::test]
async fn nothing_is_changed_while_a_change_to_a_disk_is_pending() {
    for slot in ["scsi0", "scsi1", "scsi5"] {
        for is_open in [false, true] {
            let (site, before) = rebuilt().await;
            let case = format!("{slot} {is_open}");
            if is_open {
                site.proxmox.set(FIRST, "protection", "0");
            }
            let value = match slot {
                "scsi5" => format!("{STORAGE}:vm-{FIRST}-disk-9,size=1G"),
                _ => String::new(),
            };
            site.proxmox.set_pending(FIRST, slot, &value);
            leftover::once(site.state()).await;
            assert_eq!(changes(&site, &before), [""; 0], "{case}");
            assert!(error(&site, before.system).await.contains("pending"));

            site.proxmox.unset_pending(FIRST, slot);
            site.proxmox.keep_again();
            clean_up_is_due(&site).await;
            leftover::once(site.state()).await;
            assert_gone(&site, &before, &case).await;
            site.finish().await;
        }
    }
}

/// Somebody works on the VM, or its disks are not what they were.
#[tokio::test]
async fn it_changes_nothing_if_a_disk_is_not_where_it_should_be() {
    let theirs = format!("{STORAGE}:vm-{FIRST}-disk-9");
    for (slot, value) in [
        ("scsi0", format!("{theirs},size=20G")),
        ("scsi1", format!("{theirs},size=20G")),
        ("scsi1", String::new()),
        ("scsi3", format!("{theirs},size=20G")),
        ("unused4", theirs.clone()),
    ] {
        let (site, before) = rebuilt().await;
        let good = site.proxmox.config(FIRST);
        match value.is_empty() {
            true => site.proxmox.unset(FIRST, slot),
            false => site.proxmox.set(FIRST, slot, &value),
        }
        leftover::once(site.state()).await;
        assert_eq!(changes(&site, &before), [""; 0], "{slot} {value}");
        assert_eq!(site.proxmox.destroyed(), [""; 0], "{slot} {value}");
        assert!(error(&site, before.system).await.contains("disks"));
        site.proxmox.restore(FIRST, &good);
        site.proxmox.keep_again();
        site.finish().await;
    }
}

/// Whatever the table says: a disk that the system uses is not a leftover.
#[tokio::test]
async fn a_disk_of_the_system_is_never_destroyed() {
    let (site, before) = rebuilt().await;
    let os = site.proxmox.volume(FIRST, "scsi0").unwrap();
    for volume in [&os, &before.data] {
        sqlx::query("UPDATE leftovers SET volume = $1")
            .bind(volume)
            .execute(site.pool())
            .await
            .unwrap();
        // As somebody might attach it once more.
        site.proxmox.set(FIRST, "unused0", volume);
        clean_up_is_due(&site).await;
        leftover::once(site.state()).await;
        assert_eq!(changes(&site, &before), [""; 0], "{volume}");
        assert_eq!(site.proxmox.destroyed(), [""; 0], "{volume}");
    }
    site.finish().await;
}

/// One that was taken during the rebuild. An administrator removes it.
#[tokio::test]
async fn a_snapshot_is_waited_for_and_the_vm_stays_protected() {
    let (site, before) = asked().await;
    site.proxmox.on_first(
        |call| call.contains("import-from"),
        |proxmox, _| proxmox.take_snapshot(FIRST, "nightly"),
    );
    let worker = site.worker();
    assert_eq!(ended(site.pool(), before.system).await, done());
    worker.stop().await;
    let calls = site.proxmox.calls().len();
    let before = Before { calls, ..before };
    leftover::once(site.state()).await;
    assert_eq!(changes(&site, &before), [""; 0]);
    assert!(error(&site, before.system).await.contains("snapshot"));
    assert_still_there(&site, &before, "").await;
    assert_eq!(does(&site, Does::Stop, before.system).await, done());
    assert_eq!(does(&site, Does::Start, before.system).await, done());

    site.proxmox.remove_snapshot(FIRST, "nightly");
    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    assert_gone(&site, &before, "").await;
    site.finish().await;
}

/// Between the look and the drop. Proxmox says no only in the task.
#[tokio::test]
async fn a_snapshot_at_the_last_moment_keeps_the_disk() {
    let (site, before) = rebuilt().await;
    // It is the disk of the VM in the snapshot.
    let (os, old) = (
        site.proxmox.volume(FIRST, "scsi0").unwrap(),
        before.os.clone(),
    );
    site.proxmox.on_first(
        |call| call.contains("delete="),
        move |proxmox, _| {
            let config = proxmox.config(FIRST);
            proxmox.set(FIRST, "scsi0", &old);
            proxmox.take_snapshot(FIRST, "nightly");
            proxmox.set(FIRST, "scsi0", &config["scsi0"]);
            assert_eq!(proxmox.volume(FIRST, "scsi0"), Some(os));
        },
    );
    leftover::once(site.state()).await;
    assert_still_there(&site, &before, "").await;
    assert_ne!(error(&site, before.system).await, "");
    site.finish().await;
}

/// A crash has left the VM without its protection, and somebody has removed the
/// disk since.
#[tokio::test]
async fn the_protection_is_put_back_though_the_disk_is_gone() {
    let (site, before) = rebuilt().await;
    site.proxmox.set(FIRST, "protection", "0");
    site.proxmox.unset(FIRST, "unused0");
    site.proxmox.lose(&before.os);
    leftover::once(site.state()).await;
    assert_eq!(changes(&site, &before).len(), 1);
    assert_in_order(&site, before.system, "").await;
    assert_eq!(leftovers(&site, before.system).await, []);
    site.finish().await;
}

/// The same, and the owner asks for the next rebuild before the clean-up is
/// tried again.
#[tokio::test]
async fn a_rebuild_puts_the_protection_back_first() {
    let (site, before) = rebuilt().await;
    site.proxmox.set(FIRST, "protection", "0");
    let second = asks(&site, before.system).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), before.system).await, done());
    worker.stop().await;
    let changes = changes(&site, &second);
    assert!(changes[0].contains("protection=1"), "{changes:#?}");
    assert_in_order(&site, before.system, "").await;
    site.finish().await;
}

/// Proxmox gives the name of a volume that is gone to the next one. If an
/// administrator has removed the leftover, the copy gets its name.
#[tokio::test]
async fn a_new_copy_is_not_taken_for_a_leftover_that_is_gone() {
    let (site, first) = rebuilt().await;
    site.proxmox.unset(FIRST, "unused0");
    site.proxmox.lose(&first.os);
    let second = asks(&site, first.system).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), first.system).await, done());
    worker.stop().await;
    let new = site.proxmox.volume(FIRST, "scsi0").unwrap();
    // What this test is about: otherwise it says nothing.
    let number = |volume: &str| volume.rsplit('-').next().unwrap().to_owned();
    assert_eq!(number(&new), number(&first.os));
    let left = leftovers(&site, first.system).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].volume, second.os);
    leftover::once(site.state()).await;
    assert_eq!(site.proxmox.volume(FIRST, "scsi0"), Some(new));
    assert_kept(&site, &second, "");
    assert_in_order(&site, first.system, "").await;
    site.finish().await;
}

/// A system that is off is cleaned up too, and stays off.
#[tokio::test]
async fn a_stopped_system_is_cleaned_up_too() {
    let (site, before) = rebuilt().await;
    assert_eq!(does(&site, Does::Stop, before.system).await, done());
    leftover::once(site.state()).await;
    assert_eq!(leftovers(&site, before.system).await, []);
    assert_eq!(site.proxmox.destroyed(), std::slice::from_ref(&before.os));
    assert!(!site.proxmox.is_running(FIRST));
    assert_eq!(site.row(before.system).await.wanted, Wanted::Stopped);
    assert_in_order(&site, before.system, "").await;
    let shown = seen(&site).await;
    assert_eq!(shown, json!([]));
    site.finish().await;
}

/// Each rebuild has one copy, and a disk of an earlier one is not that.
#[tokio::test]
async fn a_leftover_in_the_slot_is_not_the_new_copy() {
    let (site, first) = rebuilt().await;
    let system = first.system;
    let second = asks(&site, system).await;
    sqlx::query("UPDATE jobs SET data = data || $1 WHERE kind = 'rebuild'")
        .bind(json!({ "has_begun": true, "os_asked": true }))
        .execute(site.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET step = 'replace' WHERE state = 'waiting'")
        .execute(site.pool())
        .await
        .unwrap();
    site.proxmox.power_off(FIRST);
    site.proxmox.set_pending(FIRST, "scsi0", &first.os);
    let worker = site.worker();
    soon(async {
        while !site.shown(system).await["error"]
            .to_string()
            .contains("administrator")
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert_eq!(changes(&site, &second), [""; 0]);
    site.proxmox.unset_pending(FIRST, "scsi0");
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert_eq!(site.proxmox.volume(FIRST, "scsi0"), Some(second.os.clone()));
    assert_in_order(&site, system, "").await;
    assert_kept(&site, &second, "");
    site.finish().await;
}
