//! The OS disk that a rebuild leaves is destroyed later, by itself, and nothing
//! else ever is. The system is in use meanwhile, whatever becomes of that.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::leftover;
use triple_c_web::machines::Wanted;
use triple_c_web::systems::{self, SystemId};

mod common;

use common::cases::{all, assert_all_hit, hit, pairs, At, ONCE, TASKS};
use common::creation::Site;
use common::jobs::ended;
use common::machine::{soon, until};
use common::managed::{does, done, is_there, is_waiting, Does};
use common::proxmox::{vmid, FakeProxmox, How, FIRST, STORAGE};
use common::rebuild::*;
use common::{process_id, version, wait_for_blocked};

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
    seen_as(site, "leftovers").await
}

async fn seen_as(site: &Site, name: &str) -> Value {
    let reply = site.admin.get("/api/admin/systems").await;
    let all = reply.json();
    all.as_array().unwrap()[0][name].clone()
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
    let run = tokio::spawn(leftover::run(state.clone()));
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
    let run = tokio::spawn(leftover::run(state.clone()));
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
    // Until then it is only looked at.
    let calls = site.proxmox.calls().len();
    leftover::once(site.state()).await;
    let calls = site.proxmox.calls().split_off(calls);
    assert!(!calls.is_empty() && calls.iter().all(|call| call.starts_with("GET ")));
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
            let sooner = "UPDATE leftovers SET lease_until = clock_timestamp()";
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

/// Between the look and the drop. Proxmox sees that the configuration is another by
/// then; that it would keep the disk all the same is in `proxmox.rs`.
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
    // The digest is another then, and the service cannot tell whether this disk is
    // still the one that it meant: it leaves it to an admin.
    assert_eq!(leftovers(&site, before.system).await, []);
    assert_eq!(site.proxmox.destroyed(), [""; 0]);
    assert_eq!(site.proxmox.config(FIRST)["protection"], "1");
    let shown = seen_as(&site, "unknown_disks").await;
    let expected = json!([{ "slot": "unused0", "volume": before.os }]);
    assert_eq!(shown, expected);
    assert_kept(&site, &before, "");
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

/// The disk of an administrator, with something on it that must stay.
const THEIRS: &[u8] = b"rescued from another machine";

fn adds_theirs(proxmox: &FakeProxmox, slot: &str, volume: &str) {
    proxmox.set(FIRST, slot, volume);
    proxmox.write(volume, THEIRS);
}

/// The administrator's disk is there, the VM protected, and an administrator is
/// told of the disk. The owner is not kept from starting the system.
async fn assert_theirs_is_kept(site: &Site, before: &Before, volume: &str, case: &str) {
    assert_theirs_is_shown(site, before, volume, case).await;
    assert_eq!(does(site, Does::Stop, before.system).await, done());
    let ended = does(site, Does::Start, before.system).await;
    assert_eq!(ended, done(), "{case}");
}

async fn assert_theirs_is_shown(site: &Site, before: &Before, volume: &str, case: &str) {
    for _ in 0..2 {
        clean_up_is_due(site).await;
        leftover::once(site.state()).await;
    }
    assert_eq!(site.proxmox.read(volume).as_deref(), Some(THEIRS), "{case}");
    let config = site.proxmox.config(FIRST);
    assert!(config.values().any(|value| value == volume), "{case}");
    assert_eq!(config["protection"], "1", "{case}");
    assert_eq!(leftovers(site, before.system).await, [], "{case}");
    let shown = seen_as(site, "unknown_disks").await;
    let expected = json!([{ "slot": "unused0", "volume": volume }]);
    assert_eq!(shown, expected, "{case}");
    assert_kept(site, before, case);
}

async fn run(site: &Site, sql: &'static str) {
    sqlx::query(sql).execute(site.pool()).await.unwrap();
}

/// Runs a clean-up until its first call with `text`, which is done, and of which
/// it hears nothing any more.
async fn dies_at(site: &Site, before: &Before, text: &'static str) {
    let after = site.proxmox.calls().len();
    site.proxmox.on_first(
        move |call| call.contains(text),
        |proxmox, number| proxmox.fail(number, How::Late(common::jobs::HOUR)),
    );
    let state = site.state().clone();
    let run = tokio::spawn(async move { leftover::once(&state).await });
    until(|| {
        let calls = site.proxmox.calls();
        calls[after..].iter().any(|call| call.contains(text))
    })
    .await;
    if text == "delete=" {
        until(|| !site.proxmox.volumes().contains(&before.os)).await;
    }
    run.abort();
    let _ = run.await;
}

/// The drop works and the service dies. Proxmox gives the name to the next disk.
#[tokio::test]
async fn a_disk_with_the_name_of_one_that_was_dropped_is_kept() {
    // The configuration differs, or reads the same but much later.
    for is_same in [false, true] {
        let (site, before) = rebuilt().await;
        dies_at(&site, &before, "delete=").await;
        adds_theirs(&site.proxmox, "unused0", &before.os);
        match is_same {
            true => {
                run(
                    &site,
                    "UPDATE leftovers SET dropped_since = dropped_since - interval '6 min'",
                )
                .await
            }
            false => site.proxmox.set(FIRST, "description", "changed"),
        }
        let case = format!("{is_same}");
        assert_theirs_is_kept(&site, &before, &before.os, &case).await;
        site.finish().await;
    }
}

/// Nobody hears that the drop worked, and the name is taken before the next look
/// of the same try. Or somebody does hear it.
#[tokio::test]
async fn a_disk_that_takes_the_name_within_one_try_is_kept() {
    for is_heard in [true, false] {
        let (site, before) = rebuilt().await;
        let name = before.os.clone();
        site.proxmox.on_first(
            |call| call.contains("delete="),
            move |proxmox, number| {
                if !is_heard {
                    proxmox.fail(number, How::LoseAnswer);
                }
                proxmox.on_first(
                    |call| call.starts_with("GET ") && call.contains("/config"),
                    move |proxmox, _| {
                        assert!(!proxmox.volumes().contains(&name));
                        adds_theirs(proxmox, "unused0", &name);
                        if !is_heard {
                            proxmox.set(FIRST, "description", "changed");
                        }
                    },
                );
            },
        );
        // As if a call that was not heard were done by the time of the look.
        site.proxmox.tasks_take(Duration::ZERO);
        leftover::once(site.state()).await;
        let case = format!("{is_heard}");
        assert_theirs_is_kept(&site, &before, &before.os, &case).await;
        site.finish().await;
    }
}

/// The next try is up to a day away. An administrator removes the disk by hand
/// meanwhile, and adds another, which gets its name.
#[tokio::test]
async fn a_leftover_that_is_gone_is_forgotten_within_a_minute() {
    for is_protected in [true, false] {
        let (site, before) = rebuilt().await;
        site.proxmox.take_snapshot(FIRST, "nightly");
        leftover::once(site.state()).await;
        assert_eq!(leftovers(&site, before.system).await.len(), 1);
        run(
            &site,
            "UPDATE leftovers SET not_before = clock_timestamp() + interval '1 day'",
        )
        .await;
        // Nothing is gone yet.
        leftover::once(site.state()).await;
        assert_eq!(leftovers(&site, before.system).await.len(), 1);

        site.proxmox.remove_snapshot(FIRST, "nightly");
        site.proxmox.unset(FIRST, "unused0");
        site.proxmox.lose(&before.os);
        let calls = site.proxmox.calls().len();
        if !is_protected {
            site.proxmox.set(FIRST, "protection", "0");
            // That it is gone is known, also if the protection has to wait.
            site.proxmox.refuse("protection=1", usize::MAX);
        }
        leftover::once(site.state()).await;
        let changes = site.proxmox.calls().split_off(calls);
        let changes = changes.iter().filter(|call| !call.starts_with("GET "));
        let mut changes = changes.peekable();
        assert_eq!(changes.peek().is_none(), is_protected);
        assert!(changes.all(|call| call.contains("protection=1")));
        site.proxmox.recover();
        let left = leftovers(&site, before.system).await;
        assert_eq!(left.is_empty(), is_protected);

        adds_theirs(&site.proxmox, "unused0", &before.os);
        if is_protected {
            // What the system can do beside it is no matter of a leftover.
            assert_eq!(does(&site, Does::Stop, before.system).await, done());
            assert_eq!(does(&site, Does::Start, before.system).await, done());
        }
        let case = format!("{is_protected}");
        assert_theirs_is_kept(&site, &before, &before.os, &case).await;
        site.finish().await;
    }
}

/// A crash has left the VM without its protection, the disk is gone, and putting
/// the protection back fails. The name is taken before the next try.
#[tokio::test]
async fn a_name_that_a_try_has_seen_gone_is_not_dropped_by_the_next() {
    let (site, before) = rebuilt().await;
    site.proxmox.set(FIRST, "protection", "0");
    site.proxmox.unset(FIRST, "unused0");
    site.proxmox.lose(&before.os);
    site.proxmox.refuse("protection=1", usize::MAX);
    leftover::once(site.state()).await;
    assert_eq!(leftovers(&site, before.system).await.len(), 1);
    site.proxmox.recover();
    adds_theirs(&site.proxmox, "unused0", &before.os);
    assert_theirs_is_kept(&site, &before, &before.os, "").await;
    site.finish().await;
}

/// A clean-up is at the VM, and says itself what is gone.
#[tokio::test]
async fn a_look_leaves_alone_what_is_being_cleaned_up_or_is_new() {
    let (site, before) = rebuilt().await;
    site.proxmox.unset(FIRST, "unused0");
    let later = "UPDATE leftovers SET not_before = clock_timestamp() + interval '1 day',";
    for how in [
        "lease = gen_random_uuid(), lease_until = clock_timestamp() + interval '1 min'",
        "since = clock_timestamp() + interval '1 min'",
    ] {
        let sql = sqlx::AssertSqlSafe(format!("{later} {how}"));
        sqlx::query(sql).execute(site.pool()).await.unwrap();
        leftover::once(site.state()).await;
        assert_eq!(leftovers(&site, before.system).await.len(), 1, "{how}");
        run(
            &site,
            "UPDATE leftovers SET lease = NULL, lease_until = NULL",
        )
        .await;
    }
    site.finish().await;
}

/// An administrator removes the leftover while the machine is turned off for the
/// next rebuild. The copy gets exactly its name.
#[tokio::test]
async fn a_copy_may_get_the_name_of_a_leftover_that_went_at_the_last_moment() {
    let (site, first) = rebuilt().await;
    leftover::once(site.state()).await;
    assert_eq!(leftovers(&site, first.system).await, []);
    // The disk that this one leaves is a copy itself, and named like the next.
    let second = asks(&site, first.system).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), first.system).await, done());
    let name = second.os.clone();
    site.proxmox.on_first(
        |call| call.contains("/status/shutdown"),
        move |proxmox, _| {
            proxmox.unset(FIRST, "unused0");
            proxmox.lose(&name);
        },
    );
    let third = asks(&site, first.system).await;
    assert_eq!(ended(site.pool(), first.system).await, done());
    worker.stop().await;
    // What this test is about: otherwise it says nothing.
    let new = site.proxmox.volume(FIRST, "scsi0").unwrap();
    assert_eq!(new, second.os);
    let left = leftovers(&site, first.system).await;
    let left: Vec<&str> = left.iter().map(|left| &*left.volume).collect();
    assert_eq!(left, [&*third.os]);
    leftover::once(site.state()).await;
    assert_eq!(site.proxmox.volume(FIRST, "scsi0"), Some(new));
    assert_kept(&site, &third, "");
    assert_in_order(&site, first.system, "").await;
    site.finish().await;
}

/// It is not attached, and the owner needs the machine. One that is attached, or
/// is about to be, is another matter.
#[tokio::test]
async fn a_system_starts_beside_a_disk_that_nobody_knows_if_it_is_unused() {
    let (site, before) = rebuilt().await;
    leftover::once(site.state()).await;
    let theirs = format!("{STORAGE}:vm-{FIRST}-disk-9");
    for (slot, is_pending, starts) in [
        ("unused3", false, true),
        ("scsi3", false, false),
        ("scsi3", true, false),
        ("scsi0", true, false),
        ("scsi1", true, false),
    ] {
        let case = format!("{slot} {is_pending}");
        assert_eq!(does(&site, Does::Stop, before.system).await, done());
        match is_pending {
            true => site.proxmox.set_pending(FIRST, slot, &theirs),
            false => site.proxmox.set(FIRST, slot, &theirs),
        }
        let ended = does(&site, Does::Start, before.system).await;
        assert_eq!(ended.0 == "done", starts, "{case}: {ended:?}");
        assert_eq!(site.proxmox.is_running(FIRST), starts, "{case}");
        let shown = seen_as(&site, "unknown_disks").await;
        assert_eq!(shown[0]["volume"], theirs, "{case}: {shown}");
        assert!(shown[0]["slot"].as_str().unwrap().starts_with(slot));
        // The owner is not told of volumes.
        let owners = site.shown(before.system).await.to_string();
        assert!(!owners.contains(&theirs), "{case}: {owners}");

        // Gone from the list within a minute after it is gone from the VM.
        match is_pending {
            true => site.proxmox.unset_pending(FIRST, slot),
            false => site.proxmox.unset(FIRST, slot),
        }
        site.proxmox.keep_again();
        leftover::once(site.state()).await;
        assert_eq!(seen_as(&site, "unknown_disks").await, json!([]), "{case}");
        assert_eq!(does(&site, Does::Start, before.system).await, done());
    }
    site.finish().await;
}

async fn lease(site: &Site) -> Option<f64> {
    sqlx::query_scalar(
        "SELECT extract(epoch FROM lease_until - clock_timestamp())::float8 FROM leftovers",
    )
    .fetch_one(site.pool())
    .await
    .unwrap()
}

/// If the service dies, the owner does not wait longer than that.
#[tokio::test]
async fn a_lease_is_short_and_new_for_each_change() {
    let (site, before) = rebuilt().await;
    let pool = site.pool().clone();
    site.proxmox.on_first(
        |call| call.contains("/snapshot"),
        move |proxmox, _| {
            let sooner = "UPDATE leftovers SET lease_until = clock_timestamp() + interval '9 s'";
            holds(&pool, sooner, Duration::ZERO);
            proxmox.on_first(
                |call| call.contains("protection=0"),
                |proxmox, number| proxmox.fail(number, How::Late(common::jobs::HOUR)),
            );
        },
    );
    let state = site.state().clone();
    let run = tokio::spawn(async move { leftover::once(&state).await });
    until(|| !changes(&site, &before).is_empty()).await;
    run.abort();
    let _ = run.await;
    let left = lease(&site).await.unwrap();
    assert!(left > 50.0 && left <= 60.0, "{left}");
    site.finish().await;
}

/// A job can begin at once then, unless a call may still take effect.
#[tokio::test]
async fn a_service_that_stops_gives_the_lease_back() {
    for (text, is_kept) in [("/snapshot", false), ("protection=0", true)] {
        let (site, before) = rebuilt().await;
        site.proxmox.on_first(
            move |call| call.contains(text),
            |proxmox, number| proxmox.fail(number, How::Late(common::jobs::HOUR)),
        );
        let run = tokio::spawn(leftover::run(site.state().clone()));
        until(|| {
            let calls = site.proxmox.calls();
            calls[before.calls..].iter().any(|call| call.contains(text))
        })
        .await;
        assert!(lease(&site).await.is_some());
        site.state().stopping.cancel();
        soon(run).await.unwrap();
        assert_eq!(lease(&site).await.is_some(), is_kept, "{text}");
        site.finish().await;
    }
}

/// The change came after the protection was taken away, and would be made with
/// it. So an administrator has to know.
#[tokio::test]
async fn an_administrator_is_told_that_a_vm_is_not_protected() {
    let (site, before) = rebuilt().await;
    site.proxmox.on_first(
        |call| call.contains("protection=0"),
        |proxmox, _| {
            proxmox.on_first(
                |call| call.starts_with("GET ") && call.contains("/config"),
                |proxmox, _| proxmox.set_pending(FIRST, "scsi5", "local-zfs:1"),
            );
        },
    );
    leftover::once(site.state()).await;
    assert_eq!(site.proxmox.config(FIRST)["protection"], "0");
    let error = error(&site, before.system).await;
    assert!(
        error.contains("pending") && error.contains("without its protection"),
        "{error}"
    );
    site.finish().await;
    // With its protection there is nothing to tell.
    let (site, before) = rebuilt().await;
    site.proxmox.set_pending(FIRST, "scsi5", "local-zfs:1");
    leftover::once(site.state()).await;
    let error = self::error(&site, before.system).await;
    assert!(
        error.contains("pending") && !error.contains("without"),
        "{error}"
    );
    site.finish().await;
}

/// Its row would go, and nobody would put the protection back.
#[tokio::test]
async fn a_system_is_not_forgotten_while_its_vm_is_cleaned_up() {
    let (site, before) = rebuilt().await;
    run(
        &site,
        "INSERT INTO jobs (id, system_id, system_label, kind, state, data, actor_label,
                           finished_at)
         VALUES (gen_random_uuid(), (SELECT id FROM systems), 'box', 'delete', 'failed', '{}',
                 'ann@example.com', clock_timestamp())",
    )
    .await;
    let forget = async || {
        let path = format!("/api/admin/systems/{}/forget", before.system.0);
        let body = Some(json!({ "name": "box" }));
        site.admin.send(Method::POST, &path, body).await
    };
    let clean_up = slow_clean_up(&site).await;
    let reply = forget().await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("a minute"), "{}", reply.text());
    assert!(!clean_up.is_finished());
    soon(clean_up).await.unwrap();
    assert_gone(&site, &before, "").await;
    assert_eq!(forget().await.status, StatusCode::OK);
    site.finish().await;
}

/// The owner's request is not committed yet.
#[tokio::test]
async fn it_waits_for_whoever_has_the_system_locked() {
    let (site, before) = rebuilt().await;
    let mut tx = site.pool().begin().await.unwrap();
    systems::lock(&mut tx, before.system).await.unwrap();
    let holder = process_id(&mut tx).await;
    let state = site.state().clone();
    let clean_up = tokio::spawn(async move { leftover::once(&state).await });
    wait_for_blocked(site.pool(), holder, 1).await;
    sqlx::query(
        "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_label)
         VALUES (gen_random_uuid(), $1, 'box', 'stop', '{}', 'ann@example.com')",
    )
    .bind(before.system)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    soon(clean_up).await.unwrap();
    assert_eq!(site.proxmox.calls().len(), before.calls);
    assert_still_there(&site, &before, "").await;
    site.finish().await;
}

/// And the other way round, for the set-up that an owner asks for again.
#[tokio::test]
async fn a_set_up_that_is_asked_for_has_the_system_locked() {
    let (site, before) = rebuilt().await;
    run(&site, "UPDATE systems SET setup_script = 'make'").await;
    let mut tx = site.pool().begin().await.unwrap();
    systems::lock(&mut tx, before.system).await.unwrap();
    let holder = process_id(&mut tx).await;
    let ann = site.setup.ann().await;
    let path = format!("/api/systems/{}/setup", before.system.0);
    let body = json!({ "version": version(&ann, &path).await });
    let path = format!("{path}/run");
    let asks = tokio::spawn(async move { ann.send(Method::POST, &path, Some(body)).await });
    wait_for_blocked(site.pool(), holder, 1).await;
    // As a clean-up takes it.
    sqlx::query(
        "UPDATE leftovers SET lease = gen_random_uuid(),
             lease_until = clock_timestamp() + interval '1 min'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let reply = soon(asks).await.unwrap();
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    // The job is there, and begins once the clean-up is over.
    let worker = site.worker();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(is_waiting(&site, before.system).await);
    run(
        &site,
        "UPDATE leftovers SET lease = NULL, lease_until = NULL",
    )
    .await;
    assert_eq!(ended(site.pool(), before.system).await, done());
    worker.stop().await;
    site.finish().await;
}

/// A task that somebody else has started, such as a move of a disk.
#[tokio::test]
async fn it_waits_for_what_is_under_way_at_the_vm() {
    let (site, before) = rebuilt().await;
    let end = site.proxmox.begin_task(FIRST);
    let state = site.state().clone();
    let clean_up = tokio::spawn(async move { leftover::once(&state).await });
    // It asks whether that has ended, and nothing else.
    let asks = |call: &String| call.contains("/tasks");
    until(|| {
        site.proxmox.calls()[before.calls..]
            .iter()
            .filter(|call| asks(call))
            .count()
            > 3
    })
    .await;
    let calls = site.proxmox.calls().split_off(before.calls);
    assert!(calls.iter().all(asks), "{calls:#?}");
    end();
    soon(clean_up).await.unwrap();
    assert_gone(&site, &before, "").await;
    site.finish().await;
}

/// What nobody heard of may still happen, and the look after it must not be too
/// early.
#[tokio::test]
async fn a_call_without_an_answer_is_given_time() {
    let (mut site, before) = rebuilt().await;
    let time = Duration::from_millis(300);
    site.setup.state.machine_timing.unanswered = time;
    site.proxmox.on_first(
        |call| call.contains("protection=0"),
        |proxmox, number| proxmox.fail(number, How::LoseAnswer),
    );
    let state = site.state().clone();
    let clean_up = tokio::spawn(async move { leftover::once(&state).await });
    until(|| !changes(&site, &before).is_empty()).await;
    let calls = site.proxmox.calls().len();
    tokio::time::sleep(time / 2).await;
    assert_eq!(site.proxmox.calls().len(), calls);
    soon(clean_up).await.unwrap();
    assert_still_there(&site, &before, "").await;
    site.finish().await;
}

/// The call may still take effect, so no job may begin.
#[tokio::test]
async fn a_try_that_takes_too_long_keeps_its_lease_if_a_call_is_open() {
    for (text, is_kept) in [("/snapshot", false), ("protection=0", true)] {
        let (mut site, before) = rebuilt().await;
        site.setup.state.machine_timing.clean_up = Duration::from_millis(500);
        site.proxmox.on_first(
            move |call| call.contains(text),
            |proxmox, number| proxmox.fail(number, How::Late(common::jobs::HOUR)),
        );
        leftover::once(site.state()).await;
        let error = error(&site, before.system).await;
        assert!(error.contains("too long"), "{text}: {error}");
        assert_eq!(lease(&site).await.is_some(), is_kept, "{text}");
        if is_kept {
            assert!(lease(&site).await.unwrap() > 50.0);
        }
        site.finish().await;
    }
}

/// Proxmox makes a backup of it.
#[tokio::test]
async fn it_leaves_a_vm_alone_that_is_locked() {
    let (site, before) = rebuilt().await;
    site.proxmox.set(FIRST, "lock", "backup");
    leftover::once(site.state()).await;
    assert_eq!(changes(&site, &before), [""; 0]);
    assert!(error(&site, before.system).await.contains("backup"));
    site.proxmox.unset(FIRST, "lock");
    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    assert_gone(&site, &before, "").await;
    site.finish().await;
}

/// Whatever was in the way of the drop is gone some minutes later. It is certain
/// that the disk is still the leftover, however long that took.
#[tokio::test]
async fn a_drop_that_was_refused_leaves_no_doubt() {
    for (how, cleans_up) in [
        (None, true),
        (None, false),
        (Some(How::FailTask), true),
        (Some(How::FailTask), false),
    ] {
        let case = format!("{how:?} {cleans_up}");
        let (site, before) = rebuilt().await;
        match how {
            None => site.proxmox.refuse("delete=", 1),
            Some(how) => site.proxmox.on_first(
                |call| call.contains("delete="),
                move |proxmox, number| proxmox.fail(number, how),
            ),
        }
        leftover::once(site.state()).await;
        assert_still_there(&site, &before, &case).await;
        run(
            &site,
            "UPDATE leftovers SET dropped_since = dropped_since - interval '6 min'",
        )
        .await;
        if cleans_up {
            clean_up_is_due(&site).await;
            leftover::once(site.state()).await;
            assert_gone(&site, &before, &case).await;
            assert_eq!(seen_as(&site, "unknown_disks").await, json!([]), "{case}");
        }
        let ended = does(&site, Does::Delete, before.system).await;
        assert_eq!(ended, done(), "{case}");
        assert_eq!(site.volumes(), [""; 0], "{case}");
        site.finish().await;
    }
}

/// The service has died right after it noted a drop, which was never made.
async fn in_doubt() -> (Site, Before) {
    let (site, before) = rebuilt().await;
    site.proxmox.set(FIRST, "protection", "0");
    let (client, node) = (site.proxmox.client(), common::proxmox::node());
    let config = client.config(&node, vmid(FIRST)).await.unwrap();
    sqlx::query(
        "UPDATE leftovers SET is_open = true, dropped_at = $1,
             dropped_since = clock_timestamp()",
    )
    .bind(config.digest.as_str())
    .execute(site.pool())
    .await
    .unwrap();
    let calls = site.proxmox.calls().len();
    (site, Before { calls, ..before })
}

/// A crash alone keeps nobody from anything, and says nothing to an administrator.
#[tokio::test]
async fn a_job_goes_on_after_a_crash_if_nothing_has_changed() {
    for what in ["delete", "rebuild", "start"] {
        let (site, before) = in_doubt().await;
        let system = before.system;
        match what {
            "delete" => {
                assert_eq!(does(&site, Does::Delete, system).await, done());
                assert_eq!(site.volumes(), [""; 0]);
                site.finish().await;
                continue;
            }
            "rebuild" => {
                asks(&site, system).await;
                let worker = site.worker();
                assert_eq!(ended(site.pool(), system).await, done());
                worker.stop().await;
                assert_eq!(leftovers(&site, system).await.len(), 2);
            }
            _ => {
                assert_eq!(does(&site, Does::Stop, system).await, done());
                assert_eq!(does(&site, Does::Start, system).await, done());
                // From then on it is certain, also much later.
                run(
                    &site,
                    "UPDATE leftovers SET dropped_since = dropped_since - interval '6 min'",
                )
                .await;
            }
        }
        assert_eq!(seen_as(&site, "unknown_disks").await, json!([]), "{what}");
        clean_up_is_due(&site).await;
        leftover::once(site.state()).await;
        assert_eq!(leftovers(&site, system).await, [], "{what}");
        assert!(!site.proxmox.volumes().contains(&before.os), "{what}");
        assert_eq!(site.proxmox.config(FIRST)["protection"], "1", "{what}");
        site.finish().await;
    }
}

/// It may be somebody's by now. An administrator is shown it, and the system can
/// be deleted once it is taken out of the VM.
#[tokio::test]
async fn nothing_is_deleted_or_rebuilt_with_a_disk_that_is_in_doubt() {
    for is_same in [true, false] {
        for what in ["delete", "rebuild"] {
            let case = format!("{what} {is_same}");
            let (site, before) = in_doubt().await;
            let system = before.system;
            site.proxmox.write(&before.os, THEIRS);
            match is_same {
                true => {
                    run(
                        &site,
                        "UPDATE leftovers SET dropped_since = dropped_since - interval '6 min'",
                    )
                    .await
                }
                false => site.proxmox.set(FIRST, "description", "changed"),
            }
            let ended = match what {
                "delete" => does(&site, Does::Delete, system).await,
                _ => {
                    asks(&site, system).await;
                    let worker = site.worker();
                    let ended = ended(site.pool(), system).await;
                    worker.stop().await;
                    ended
                }
            };
            assert_eq!(ended.0, "failed", "{case}: {ended:?}");
            assert!(ended.1.unwrap().contains("left alone"), "{case}");
            assert_eq!(changes(&site, &before), [""; 0], "{case}");
            assert_theirs_is_shown(&site, &before, &before.os, &case).await;
            if what == "rebuild" {
                // Whoever wanted it deleted has shut it out.
                assert_theirs_is_kept(&site, &before, &before.os, &case).await;
            }

            site.proxmox.unset(FIRST, "unused0");
            assert_eq!(does(&site, Does::Delete, system).await, done(), "{case}");
            assert_eq!(site.proxmox.read(&before.os).as_deref(), Some(THEIRS));
            site.finish().await;
        }
    }
}

/// Then no look says that the disk is still there, but the refusal has said it.
#[tokio::test]
async fn a_drop_that_was_refused_leaves_no_doubt_if_nothing_answers_after_it() {
    let (site, before) = rebuilt().await;
    site.proxmox.on_first(
        |call| call.contains("delete="),
        |proxmox, number| proxmox.fail_from(number, How::Refuse(500)),
    );
    leftover::once(site.state()).await;
    assert!(site.proxmox.volumes().contains(&before.os));
    assert_eq!(site.proxmox.config(FIRST)["protection"], "0");
    run(
        &site,
        "UPDATE leftovers SET dropped_since = dropped_since - interval '6 min'",
    )
    .await;
    site.proxmox.recover();
    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    assert_gone(&site, &before, "").await;
    site.finish().await;
}

/// The look between two tries does not decide, and raises no alarm.
#[tokio::test]
async fn a_look_says_nothing_of_a_disk_that_is_in_doubt() {
    let (site, before) = in_doubt().await;
    run(
        &site,
        "UPDATE leftovers SET not_before = clock_timestamp() + interval '1 min'",
    )
    .await;
    leftover::once(site.state()).await;
    assert_eq!(seen_as(&site, "unknown_disks").await, json!([]));
    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    assert_gone(&site, &before, "").await;
    site.finish().await;
}
