//! How a snapshot is deleted, also one that was cut off: `force` is only for one that was
//! never complete, and the VM's other snapshots stay.

use std::collections::BTreeMap;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::snapshots::{SnapshotId, SnapshotState};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::cases::At;
use common::creation::{Site, AWAY};
use common::jobs::{age, ended, expire_leases, HOUR};
use common::machine::{soon, until};
use common::managed::{die, does, done, is_there, is_waiting, until_it_waits, Dies, Does};
use common::proxmox::{FakeProxmox, How, FIRST, POOL};
use common::snapshots::{
    add_row, admins, asked, asks_to_drop, asks_to_take, drop_as, drops, entries, failed, name,
    rows, run, states, taken, takes, there, to_the_end, Ended,
};

const BROKEN: SnapshotState = SnapshotState::Broken;
const READY: SnapshotState = SnapshotState::Ready;
const OUT_OF_SPACE: &str = "zfs error: cannot create snapshot 'x@y': out of space";

/// A job does not wait long while the VM is locked.
async fn site() -> (Site, SystemId) {
    let short = Duration::from_millis(50);
    let site = Site::with(|_| {}, |timing| timing.lock = short).await;
    let system = site.created("box").await;
    (site, system)
}

/// One that was cut off after a disk. The VM is locked still.
async fn cut_off(site: &Site, system: SystemId) -> (SnapshotId, String) {
    site.proxmox.cut_next_task_after(1);
    let (id, ended) = takes(site, system).await;
    (id, failed(ended))
}

fn is_locked(site: &Site) -> bool {
    site.proxmox.config(FIRST).contains_key("lock")
}

fn forced(call: &str) -> bool {
    call.starts_with("DELETE ") && call.contains("force=1")
}

async fn assert_none(site: &Site, system: SystemId) {
    assert_eq!(rows(site, system).await, []);
    assert_eq!(there(site), [""; 0]);
    assert!(!is_locked(site));
    for slot in ["scsi0", "scsi1"] {
        let volume = site.proxmox.volume(FIRST, slot).unwrap();
        assert_eq!(site.proxmox.snapshots_on(&volume), [""; 0]);
    }
    assert_eq!(site.row(system).await.seen_lock, None);
    assert_eq!(site.volumes().len(), 3);
    assert!(site.proxmox.is_running(FIRST));
}

#[tokio::test]
async fn one_that_was_cut_off_is_broken() {
    let (site, system) = site().await;
    let (id, error) = cut_off(&site, system).await;
    assert_eq!(states(&site, system).await, [(id, BROKEN)]);
    assert!(is_locked(&site));
    let shown = site.shown(system).await;
    assert_eq!(
        (&shown["state"], &shown["step"]),
        (&json!("running"), &Value::Null)
    );
    // What to do at Proxmox is for an admin.
    let of_admin = admins(&site).await;
    assert_eq!(of_admin["lock"]["name"], "snapshot");
    assert_eq!(of_admin["vmid"], FIRST);
    let seen = of_admin["lock"]["at"].clone();
    assert!(seen.is_string());
    assert_eq!(of_admin["snapshots"][0]["id"], json!(id.0));
    assert!(of_admin["snapshots"][0]["created_at"].is_string());

    // Before that nothing is asked for, and the time stays.
    let before = site.proxmox.calls().len();
    let later = failed(drops(&site, system, id).await);
    assert_eq!(asked(&site, before), [""; 0]);
    assert_eq!(states(&site, system).await, [(id, BROKEN)]);
    assert_eq!(admins(&site).await["lock"]["at"], seen);
    let help = "An administrator may have to unlock the machine in Proxmox first (`qm unlock`); \
                then delete the snapshot.";
    assert!(error.contains(help), "{error}");
    // A time or an id can have the VM's number in it by chance.
    let mut shown = shown;
    for key in ["id", "created_at", "last_seen"] {
        assert!(shown[key].take().is_string(), "{key}");
    }
    for key in ["id", "created_at"] {
        assert!(
            shown["snapshots"]["snapshots"][0][key].take().is_string(),
            "{key}"
        );
    }
    for text in [&error, &later, &shown.to_string()].map(|text| text.replace(help, "")) {
        assert!(!text.contains("lock"), "{text}");
        assert!(!text.contains(&FIRST.to_string()), "{text}");
    }

    site.proxmox.unlock(FIRST);
    assert_eq!(drops(&site, system, id).await, done());
    let calls = asked(&site, before);
    assert!(calls.len() == 1 && forced(&calls[0]), "{calls:?}");
    assert_none(&site, system).await;
    assert_eq!(admins(&site).await["lock"], Value::Null);
    site.finish().await;
}

/// Any job that sees the VM without a lock forgets it.
#[tokio::test]
async fn a_lock_that_is_gone_is_not_shown_any_more() {
    let (site, system) = site().await;
    cut_off(&site, system).await;
    assert!(site.row(system).await.seen_lock.is_some());
    site.proxmox.unlock(FIRST);
    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert_eq!(site.row(system).await.seen_lock, None);
    site.finish().await;
}

#[tokio::test]
async fn a_deletion_that_was_cut_off_goes_on() {
    let (site, system) = site().await;
    let id = taken(&site, system).await;
    let before = site.proxmox.calls().len();
    site.proxmox.cut_next_task_after(1);
    let error = failed(drops(&site, system, id).await);
    assert!(error.contains("It could not be deleted"), "{error}");
    assert_eq!(states(&site, system).await, [(id, BROKEN)]);
    assert_eq!(admins(&site).await["lock"]["name"], "snapshot-delete");
    assert!(!rows(&site, system).await[0].never_complete);

    site.proxmox.unlock(FIRST);
    assert_eq!(drops(&site, system, id).await, done());
    let calls = asked(&site, before);
    assert_eq!(calls.len(), 2);
    assert!(
        !calls.iter().any(|call| call.contains("force")),
        "{calls:?}"
    );
    assert_none(&site, system).await;
    site.finish().await;
}

#[tokio::test]
async fn a_forced_deletion_that_was_cut_off_goes_on() {
    let (site, system) = site().await;
    let (id, _) = cut_off(&site, system).await;
    assert!(!rows(&site, system).await[0].never_complete);
    site.proxmox.unlock(FIRST);
    let before = site.proxmox.calls().len();
    site.proxmox.cut_next_task_after(1);
    failed(drops(&site, system, id).await);
    // From here on Proxmox does not say it any more.
    assert_eq!(
        site.proxmox.snapshots(FIRST)[&name(id)]["snapstate"],
        "delete"
    );
    let row = rows(&site, system).await.remove(0);
    assert_eq!((row.state, row.never_complete), (BROKEN, true));
    site.proxmox.unlock(FIRST);
    // Each time another worker does it, as after a restart.
    assert_eq!(drops(&site, system, id).await, done());
    let calls = asked(&site, before);
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|call| forced(call)), "{calls:?}");
    assert_none(&site, system).await;
    site.finish().await;
}

/// It is saved that it was never complete, and then the call is lost, or its answer.
#[tokio::test]
async fn a_crash_at_a_forced_deletion_does_no_harm() {
    for dies in [Dies::Before, Dies::WithoutAnswer, Dies::WithAnswer] {
        let (site, system) = site().await;
        let (id, _) = cut_off(&site, system).await;
        site.proxmox.unlock(FIRST);
        asks_to_drop(&site, system, id).await;
        let before = site.proxmox.calls().len();
        let call = format!("DELETE nodes/node1/qemu/n/snapshot/{}", name(id));
        let call = At::First(call.leak());
        die(&site, system, before, call, dies).await;
        let rows = rows(&site, system).await;
        assert!(rows.iter().all(|row| row.never_complete), "{dies:?}");
        assert_eq!(to_the_end(&site, system).await, done(), "{dies:?}");
        let calls = asked(&site, before);
        assert!(calls.iter().all(|call| forced(call)), "{dies:?}: {calls:?}");
        assert_none(&site, system).await;
        site.finish().await;
    }
}

/// From now on it is noted if a job saves that a snapshot was never complete. An error
/// would not do: the job would try again, and see it complete then.
async fn watch(site: &Site) {
    for sql in [
        "CREATE TABLE seen (id uuid)",
        "CREATE FUNCTION note() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN INSERT INTO seen VALUES (NEW.id); RETURN NULL; END $$",
        "CREATE TRIGGER watch AFTER UPDATE ON snapshots FOR EACH ROW
         WHEN (NEW.never_complete) EXECUTE FUNCTION note()",
    ] {
        run(site, sql).await;
    }
}

async fn assert_never_saved(site: &Site, case: &str) {
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM seen")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(seen, 0, "{case}");
}

/// The answer to the taking was lost, and its task still runs. Proxmox lists that as it
/// lists one that was cut off.
#[tokio::test]
async fn one_that_becomes_complete_is_never_deleted_with_force() {
    let few = Duration::from_millis(50);
    let site = Site::with(|_| {}, |timing| timing.task_most = few).await;
    let system = site.created("box").await;
    watch(&site).await;
    let id = add_row(&site, system, "broken", false).await;
    let end_task = site.proxmox.begin_task(FIRST);
    let complete = site.proxmox.others_snapshot(FIRST, &name(id));
    asks_to_drop(&site, system, id).await;
    let before = site.proxmox.calls().len();
    let worker = site.worker();
    // It waits for the task, and then for the lock.
    let seen = async |calls: usize| until(|| site.proxmox.calls().len() > calls + 60).await;
    seen(before).await;
    assert_eq!(asked(&site, before), [""; 0]);
    end_task();
    seen(site.proxmox.calls().len()).await;
    assert_eq!(asked(&site, before), [""; 0]);
    assert!(is_waiting(&site, system).await);
    complete();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    let calls = asked(&site, before);
    assert!(calls.len() == 1 && !calls[0].contains("force"), "{calls:?}");
    assert_never_saved(&site, "").await;
    assert_none(&site, system).await;
    site.finish().await;
}

/// The same, whatever the job has asked already when that happens.
#[tokio::test]
async fn one_that_becomes_complete_between_two_questions_has_no_force() {
    let site = Site::new().await;
    let system = site.created("box").await;
    watch(&site).await;
    for number in 1..=16 {
        let id = add_row(&site, system, "broken", false).await;
        let complete = site.proxmox.others_snapshot(FIRST, &name(id));
        asks_to_drop(&site, system, id).await;
        let before = site.proxmox.calls().len();
        site.proxmox.meanwhile(before + number, move |_| complete());
        assert_eq!(to_the_end(&site, system).await, done(), "{number}");
        let calls = asked(&site, before);
        let is_good = calls.len() == 1 && !calls[0].contains("force");
        assert!(is_good, "{number}: {calls:?}");
        assert_never_saved(&site, &number.to_string()).await;
        assert_none(&site, system).await;
    }
    site.finish().await;
}

/// The same again, once the job has come to the deletion itself. Between the list and the
/// look nothing may change without being noticed.
#[tokio::test]
async fn the_list_that_decides_is_from_after_the_look() {
    let site = Site::new().await;
    let system = site.created("box").await;
    watch(&site).await;
    for number in 1..=14 {
        let id = add_row(&site, system, "broken", false).await;
        asks_to_drop(&site, system, id).await;
        let before = site.proxmox.calls().len();
        // The last call before it.
        site.proxmox.on_first(
            |call| call.starts_with("GET /access/permissions"),
            move |proxmox, n| {
                let complete = proxmox.others_snapshot(FIRST, &name(id));
                proxmox.meanwhile(n + number, move |_| complete());
            },
        );
        assert_eq!(to_the_end(&site, system).await, done(), "{number}");
        let calls = asked(&site, before);
        let is_good = calls.len() == 1 && !calls[0].contains("force");
        assert!(is_good, "{number}: {calls:?}");
        assert_never_saved(&site, &number.to_string()).await;
        assert_none(&site, system).await;
    }
    site.finish().await;
}

/// It was not, as far as the service knew, and is now.
#[tokio::test]
async fn a_row_that_says_never_complete_is_not_believed_over_the_list() {
    let (site, system) = site().await;
    let id = add_row(&site, system, "broken", true).await;
    site.proxmox.take_snapshot(FIRST, &name(id));
    let before = site.proxmox.calls().len();
    // Cut off, so that the row can be looked at.
    site.proxmox.cut_next_task_after(1);
    failed(drops(&site, system, id).await);
    assert!(!rows(&site, system).await[0].never_complete);
    site.proxmox.unlock(FIRST);
    assert_eq!(drops(&site, system, id).await, done());
    let calls = asked(&site, before);
    assert_eq!(calls.len(), 2);
    assert!(
        !calls.iter().any(|call| call.contains("force")),
        "{calls:?}"
    );
    assert_none(&site, system).await;
    site.finish().await;
}

/// Neither can be read: the lock is in the configuration.
#[tokio::test]
async fn without_a_look_at_the_lock_and_the_tasks_nothing_is_deleted() {
    for unreadable in ["/config", "/tasks"] {
        let (site, system) = site().await;
        let (id, _) = cut_off(&site, system).await;
        site.proxmox.unlock(FIRST);
        asks_to_drop(&site, system, id).await;
        let before = site.proxmox.calls().len();
        site.proxmox.refuse(unreadable, 1_000_000);
        let worker = site.worker();
        soon(async {
            let is_long = || site.proxmox.calls().len() > before + 40;
            while !is_long() && is_waiting(&site, system).await {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        assert!(site.proxmox.calls().len() > before, "{unreadable}");
        worker.stop().await;
        assert_eq!(asked(&site, before), [""; 0], "{unreadable}");
        assert!(!rows(&site, system).await[0].never_complete, "{unreadable}");
        assert_eq!(there(&site), [name(id)], "{unreadable}");
        site.finish().await;
    }
}

/// The next snapshot fails, and the node dies while Proxmox tidies up after that. Then
/// this happens, before the service hears how it ended.
fn fails_to_tidy_up(site: &Site, then: impl FnOnce(&FakeProxmox, &str) + Send + 'static) {
    site.proxmox.fail_and_cut_next_snapshot(1, OUT_OF_SPACE, 1);
    let is_end =
        |one: &BTreeMap<String, String>| one.get("snapstate").is_some_and(|w| w == "delete");
    when_it_is(&site.proxmox, 0, is_end, then);
}

/// Does this at the first call for which the VM's only snapshot is like that.
fn when_it_is(
    proxmox: &FakeProxmox,
    last: usize,
    is_so: impl Fn(&BTreeMap<String, String>) -> bool + Send + 'static,
    then: impl FnOnce(&FakeProxmox, &str) + Send + 'static,
) {
    let next = last.max(proxmox.calls().len()) + 1;
    proxmox.meanwhile(next, move |proxmox| {
        let one = proxmox.snapshots(FIRST).into_iter().next();
        match one.filter(|(_, one)| is_so(one) && proxmox.is_idle()) {
            Some((name, _)) => then(proxmox, &name),
            None => when_it_is(proxmox, next, is_so, then),
        }
    });
}

/// The owner can delete it once the VM is unlocked, as often as that is cut off.
#[tokio::test]
async fn one_that_failed_and_was_not_tidied_up_is_deleted_with_force() {
    let (site, system) = site().await;
    site.proxmox.fail_and_cut_next_snapshot(1, OUT_OF_SPACE, 1);
    let (id, ended) = takes(&site, system).await;
    let error = failed(ended);
    assert!(error.contains("`qm unlock`"), "{error}");
    let state = site.proxmox.snapshots(FIRST)[&name(id)]["snapstate"].clone();
    assert_eq!(state, "delete");
    let row = rows(&site, system).await.remove(0);
    assert_eq!((row.state, row.never_complete), (BROKEN, true));
    let before = site.proxmox.calls().len();
    failed(drops(&site, system, id).await);
    assert_eq!(asked(&site, before), [""; 0]);
    for is_cut in [true, false] {
        site.proxmox.unlock(FIRST);
        if is_cut {
            site.proxmox.cut_next_task_after(1);
        }
        let ended = drops(&site, system, id).await;
        assert_eq!(ended.0 == "failed", is_cut, "{ended:?}");
    }
    let calls = asked(&site, before);
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|call| forced(call)), "{calls:?}");
    assert_none(&site, system).await;
    site.finish().await;
}

/// Each of the things that prove it together is missing once.
#[tokio::test]
async fn without_a_proof_that_it_failed_there_is_no_force() {
    for missing in [
        "that there was one call",
        "that there was a task",
        "the end of the task",
        "that the task failed",
        "that it is being deleted",
        "that it is not complete",
    ] {
        let (site, system) = site().await;
        watch(&site).await;
        let id = asks_to_take(&site, system).await;
        match missing {
            // Nobody heard of the first one, which might have been made.
            "that there was one call" => {
                site.proxmox.on_first(
                    |call| call.starts_with("POST ") && call.contains("/snapshot"),
                    |proxmox, n| {
                        proxmox.fail(n, How::Away(Duration::from_millis(1)));
                        proxmox.fail_and_cut_next_snapshot(1, OUT_OF_SPACE, 1);
                    },
                );
            }
            // Proxmox refuses the call, and somebody has one of that name.
            "that there was a task" => site.proxmox.on_first(
                |call| call.starts_with("POST ") && call.contains("/snapshot"),
                move |proxmox, n| {
                    proxmox.fail(n, How::Refuse(500));
                    proxmox.meanwhile(n + 1, move |proxmox| {
                        proxmox.take_snapshot(FIRST, &name(id));
                        proxmox.set_snapstate(FIRST, &name(id), "delete");
                    });
                },
            ),
            "the end of the task" => fails_to_tidy_up(&site, |proxmox, _| {
                proxmox.forget_tasks();
                proxmox.unlock(FIRST);
            }),
            // Somebody begins to delete it in Proxmox.
            "that the task failed" => when_it_is(
                &site.proxmox,
                0,
                |one| !one.contains_key("snapstate"),
                |proxmox, name| proxmox.set_snapstate(FIRST, name, "delete"),
            ),
            "that it is being deleted" => fails_to_tidy_up(&site, |proxmox, name| {
                proxmox.set_snapstate(FIRST, name, "a-new-word");
            }),
            _ => fails_to_tidy_up(&site, |proxmox, name| {
                proxmox.unlock(FIRST);
                proxmox.remove_snapshot(FIRST, name);
                proxmox.take_snapshot(FIRST, name);
            }),
        }
        let (state, error) = to_the_end(&site, system).await;
        let is_complete = missing == "that it is not complete";
        assert_eq!(state == "done", is_complete, "{missing}: {error:?}");
        assert_never_saved(&site, missing).await;
        site.proxmox.unlock(FIRST);
        let before = site.proxmox.calls().len();
        drops(&site, system, id).await;
        let calls = asked(&site, before);
        let is_good = calls.len() == 1 && !calls[0].contains("force");
        assert!(is_good, "{missing}: {calls:?}");
        site.finish().await;
    }
}

#[tokio::test]
async fn force_is_never_for_anything_else() {
    let (site, system) = site().await;
    watch(&site).await;
    let id = taken(&site, system).await;
    let foreign = "before-upgrade";
    let _never = site.proxmox.others_snapshot(FIRST, foreign);
    site.proxmox.unlock(FIRST);

    // A complete one, whose deletion is refused before anything is done.
    let before = site.proxmox.calls().len();
    let replication = "snapshot 'x' needed by replication job '1-0' - run replication first";
    site.proxmox.fail_next_task(0, replication);
    let error = failed(drops(&site, system, id).await);
    assert!(error.contains("replicates the machine"), "{error}");
    assert!(!error.contains("1-0"), "{error}");
    assert!(!is_locked(&site));
    assert_eq!(states(&site, system).await, [(id, READY)]);
    assert_eq!(drops(&site, system, id).await, done());

    // One that Proxmox says is being deleted, though nobody has asked for that, and of
    // which it is not known that it was never complete: an administrator has to see to it.
    site.proxmox.fail_and_cut_next_snapshot(1, OUT_OF_SPACE, 1);
    let (id, ended) = takes(&site, system).await;
    let error = failed(ended);
    assert!(error.contains("not complete"), "{error}");
    let still = site.proxmox.snapshots(FIRST)[&name(id)]["snapstate"].clone();
    assert_eq!(still, "delete");
    run(&site, "UPDATE snapshots SET never_complete = false").await;
    run(&site, "DELETE FROM seen").await;
    for word in ["delete", "delete", "a-new-word"] {
        site.proxmox.unlock(FIRST);
        site.proxmox.set_snapstate(FIRST, &name(id), word);
        failed(drops(&site, system, id).await);
        assert_eq!(states(&site, system).await, [(id, BROKEN)], "{word}");
    }
    let calls = asked(&site, before);
    assert_eq!(calls.len(), 6, "{calls:#?}");
    assert!(
        !calls.iter().any(|call| call.contains("force")),
        "{calls:#?}"
    );
    assert!(
        !calls.iter().any(|call| call.contains(foreign)),
        "{calls:#?}"
    );
    assert_eq!(
        site.proxmox.snapshots(FIRST)[foreign]["snapstate"],
        "prepare"
    );
    assert_never_saved(&site, "").await;
    site.finish().await;
}

/// Right after Proxmox has been asked.
fn lose_after_the_call(site: &Site, how: impl FnOnce(&FakeProxmox) + Send + 'static) {
    site.proxmox.on_first(
        |call| !call.starts_with("GET ") && call.contains("/snapshot"),
        move |proxmox, n| proxmox.meanwhile(n + 1, how),
    );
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

async fn ends_without_the_vm(is_taken: bool, lost: Lost) {
    let case = format!("{is_taken} {lost:?}");
    let (site, system) = site().await;
    let old = taken(&site, system).await;
    let before = site.proxmox.changes().len();
    lose_after_the_call(&site, move |proxmox| lost.happens(proxmox));
    let (ended, expected): (Ended, _) = match is_taken {
        true => {
            let (new, ended) = takes(&site, system).await;
            (ended, vec![(new, BROKEN), (old, READY)])
        }
        false => (drops(&site, system, old).await, vec![(old, READY)]),
    };
    failed(ended);
    assert_eq!(states(&site, system).await, expected, "{case}");
    assert_eq!(site.proxmox.changes().len(), before + 1, "{case}");

    // The owner can still delete the system, or an admin has it forgotten.
    if lost == Lost::Vm {
        assert_eq!(does(&site, Does::Delete, system).await, done(), "{case}");
    } else {
        failed(does(&site, Does::Delete, system).await);
        let path = format!("/api/admin/systems/{}/forget", system.0);
        let body = json!({ "name": "box" });
        let ask = async || {
            let body = Some(body.clone());
            site.admin.send(Method::POST, &path, body).await.status
        };
        // It has to be seen like this twice, some time apart.
        ask().await;
        tokio::time::sleep(2 * AWAY).await;
        ask().await;
    }
    if is_there(&site, system).await {
        assert_ne!(lost, Lost::Vm, "{case}");
        assert_eq!(site.shown(system).await["state"], "failed", "{case}");
    }
    site.finish().await;
}

#[tokio::test]
async fn the_vm_is_gone_in_the_middle() {
    for lost in [Lost::Vm, Lost::Tag, Lost::Right] {
        for is_taken in [true, false] {
            ends_without_the_vm(is_taken, lost).await;
        }
    }
}

/// Whether the call reached Proxmox is not known, and then somebody else has the VM locked
/// for long. A row that is forgotten too early leaves a snapshot that nobody knows.
#[tokio::test]
async fn one_whose_end_is_not_known_keeps_its_row() {
    let (site, system) = site().await;
    let lose = |also: Option<String>| {
        site.proxmox.on_first(
            |call| !call.starts_with("GET ") && call.contains("/snapshot"),
            move |proxmox, n| {
                proxmox.fail(n, How::Away(Duration::from_millis(1)));
                proxmox.meanwhile(n + 1, move |proxmox| {
                    proxmox.set(FIRST, "lock", "backup");
                    if let Some(name) = also {
                        proxmox.remove_snapshot(FIRST, &name);
                        proxmox.set(FIRST, "lock", "backup");
                    }
                });
            },
        );
    };
    lose(None);
    let (id, ended) = takes(&site, system).await;
    assert!(failed(ended).contains("for example with a backup"));
    assert_eq!(states(&site, system).await, [(id, BROKEN)]);
    site.proxmox.unlock(FIRST);
    assert_eq!(drops(&site, system, id).await, done());

    let id = taken(&site, system).await;
    lose(Some(name(id)));
    failed(drops(&site, system, id).await);
    assert_eq!(states(&site, system).await, [(id, READY)]);
    site.proxmox.unlock(FIRST);
    assert_eq!(drops(&site, system, id).await, done());
    assert_none(&site, system).await;
    site.finish().await;
}

#[tokio::test]
async fn a_deleted_one_is_gone() {
    let (site, system) = site().await;
    let (first, second) = (taken(&site, system).await, taken(&site, system).await);
    // Nearly the same name.
    let foreign = format!("{}x", name(first));
    site.proxmox.take_snapshot(FIRST, &foreign);
    assert_eq!(drops(&site, system, first).await, done());
    assert_eq!(states(&site, system).await, [(second, READY)]);
    let mut left = [name(second), foreign.clone()];
    left.sort();
    assert_eq!(there(&site), left);

    // Somebody has removed the other in Proxmox.
    site.proxmox.remove_snapshot(FIRST, &name(second));
    let before = site.proxmox.calls().len();
    assert_eq!(drops(&site, system, second).await, done());
    assert_eq!(asked(&site, before), [""; 0]);
    assert_eq!(rows(&site, system).await, []);
    assert_eq!(there(&site), [foreign]);
    for action in ["delete_snapshot", "drop_snapshot_finished"] {
        let detail = ("ok".into(), json!({ "snapshot": second.0 }));
        assert_eq!(entries(&site, action).await.pop(), Some(detail), "{action}");
    }
    site.finish().await;
}

#[tokio::test]
async fn one_is_only_found_with_its_own_system() {
    let (site, system) = site().await;
    let other = common::enrol::add_system(site.pool(), site.setup.ann, "other").await;
    let id = taken(&site, system).await;
    let ann = site.setup.ann().await;
    let missing = SnapshotId(Uuid::new_v4());
    for (of, id) in [(other, id), (system, missing)] {
        let reply = drop_as(&ann, of, id).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        let path = format!("/api/admin/systems/{}/snapshots/{}", of.0, id.0);
        let reply = site.admin.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    for path in ["x", "/", "0"] {
        let path = format!("/api/systems/{}/snapshots/{path}", system.0);
        let reply = ann.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
    }
    assert!(!is_waiting(&site, system).await);
    // An admin deletes anybody's, but not in the owner's name.
    let reply = drop_as(&site.admin, system, id).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let path = format!("/api/admin/systems/{}/snapshots/{}", system.0, id.0);
    let reply = site.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    assert_none(&site, system).await;
    site.finish().await;
}

/// The last job has removed it, and two people ask at once.
#[tokio::test]
async fn a_job_is_under_way_for_only_one_thing() {
    let (site, system) = site().await;
    let id = taken(&site, system).await;
    asks_to_drop(&site, system, id).await;
    let ann = site.setup.ann().await;
    let reply = drop_as(&ann, system, id).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    let reply = drop_as(&ann, system, id).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    site.finish().await;
}

/// It waits for its turn with the lock of a snapshot, and says when that was too long.
#[tokio::test]
async fn a_lock_that_is_left_is_waited_for_and_then_shown() {
    let few = Duration::from_secs(2);
    let site = Site::with(|_| {}, |timing| timing.lock = few).await;
    let system = site.created("box").await;
    site.proxmox.set(FIRST, "lock", "snapshot-delete");
    let id = asks_to_take(&site, system).await;
    let worker = site.worker();
    until_it_waits(&site, system, "prepare").await;
    // The time counts also after a restart.
    worker.kill().await;
    expire_leases(site.pool()).await;
    let error = failed(to_the_end(&site, system).await);
    assert!(
        error.contains("An administrator has to look at the machine"),
        "{error}"
    );
    assert_eq!(states(&site, system).await, []);
    assert_eq!(there(&site), [""; 0], "{id:?}");
    assert_eq!(admins(&site).await["lock"]["name"], "snapshot-delete");
    site.finish().await;
}

/// Nobody wants it hours later.
#[tokio::test]
async fn none_is_taken_long_after_it_was_asked_for() {
    let (site, system) = site().await;
    let before = site.proxmox.calls().len();
    site.proxmox.fail_from(before + 1, How::Refuse(595));
    asks_to_take(&site, system).await;
    let worker = site.worker();
    until_it_waits(&site, system, "prepare").await;
    worker.stop().await;
    age(site.pool(), system, HOUR).await;
    failed(to_the_end(&site, system).await);
    assert_eq!(rows(&site, system).await, []);
    assert_eq!(asked(&site, before), [""; 0]);
    site.proxmox.recover();
    site.finish().await;
}
