//! Snapshots of a system: the rows, and how one is taken.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::machines::Wanted;
use triple_c_web::proxmox::PROOF_VALID;
use triple_c_web::snapshots::{self, SnapshotId, SnapshotState};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::add_user;
use common::creation::Site;
use common::enrol::add_system;
use common::jobs::ended;
use common::machine::until;
use common::managed::{self, does, done, until_it_waits, until_shown, Does};
use common::proxmox::{How, Snaps, FIRST, POOL, STORAGE};
use common::snapshots::{
    add_row, admins, asked, asks_to_take, drop_as, drops, entries, failed, name, path, rows,
    states, take_as, taken, takes, there, to_the_end,
};

async fn run(pool: &PgPool, sql: &'static str, id: Uuid) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(sql).bind(id).execute(pool).await?;
    Ok(done.rows_affected())
}

#[tokio::test]
async fn a_systems_snapshots_are_listed_the_newest_first() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let (box_, other) = (
        add_system(&pool, ann, "box").await,
        add_system(&pool, ann, "other").await,
    );
    assert_eq!(snapshots::list(&pool, box_).await.unwrap(), []);
    assert_eq!(snapshots::count(&pool, box_).await.unwrap(), 0);
    let add = async |number: u128, system: SystemId, label: Option<&str>, minutes: i32| {
        let id = Uuid::from_u128(number);
        sqlx::query(
            "INSERT INTO snapshots (id, system_id, label, created_at)
             VALUES ($1, $2, $3, now() - make_interval(mins => $4))",
        )
        .bind(id)
        .bind(system)
        .bind(label)
        .bind(minutes)
        .execute(&pool)
        .await
        .unwrap();
    };
    add(1, box_, Some("before the upgrade"), 5).await;
    add(2, box_, None, 9).await;
    add(3, box_, None, 1).await;
    add(4, other, None, 0).await;
    let ready = "UPDATE snapshots SET state = 'ready' WHERE id = $1";
    run(&pool, ready, Uuid::from_u128(1)).await.unwrap();

    let listed = snapshots::list(&pool, box_).await.unwrap();

    let ids: Vec<SnapshotId> = listed.iter().map(|one| one.id).collect();
    assert_eq!(ids, [3, 1, 2].map(|id| SnapshotId(Uuid::from_u128(id))));
    // Also those that are not complete.
    assert_eq!(snapshots::count(&pool, box_).await.unwrap(), 3);
    assert_eq!(listed[0].state, SnapshotState::Taking);
    let named = &listed[1];
    assert_eq!(named.state, SnapshotState::Ready);
    assert_eq!(named.system, box_);
    assert_eq!(named.label.as_deref(), Some("before the upgrade"));
    // Only its owner sees the name.
    let shown = format!("{named:?} {named:#?}");
    assert!(
        shown.contains("Ready") && !shown.contains("upgrade"),
        "{shown}"
    );

    // With the system they go, and only its own.
    let delete = "DELETE FROM systems WHERE id = $1";
    assert_eq!(run(&pool, delete, box_.0).await.unwrap(), 1);
    assert_eq!(snapshots::count(&pool, box_).await.unwrap(), 0);
    assert_eq!(snapshots::count(&pool, other).await.unwrap(), 1);
    common::drop_test_db(pool).await;
}

/// `force` is allowed for a row that was never complete, so no complete one may be that.
#[tokio::test]
async fn a_complete_snapshot_is_never_one_that_was_not() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let id = system.0;
    let add = "INSERT INTO snapshots (id, system_id) SELECT id, id FROM systems WHERE id = $1";
    run(&pool, add, id).await.unwrap();
    let one = async || snapshots::list(&pool, system).await.unwrap().remove(0);
    assert!(!one().await.never_complete);

    let ready = "UPDATE snapshots SET state = 'ready' WHERE id = $1";
    let never = "UPDATE snapshots SET never_complete = true WHERE id = $1";
    run(&pool, ready, id).await.unwrap();
    assert!(run(&pool, never, id).await.is_err());
    let broken = "UPDATE snapshots SET state = 'broken' WHERE id = $1";
    run(&pool, broken, id).await.unwrap();
    run(&pool, never, id).await.unwrap();
    assert!(one().await.never_complete);
    assert_eq!(one().await.state, SnapshotState::Broken);
    assert!(run(&pool, ready, id).await.is_err());
    let unknown = "UPDATE snapshots SET state = 'something' WHERE id = $1";
    assert!(run(&pool, unknown, id).await.is_err());
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn one_is_taken_while_the_system_runs() {
    let mut site = Site::new().await;
    let system = site.created("box").await;
    site.setup.system = system;
    let terminal = site.setup.terminal().await;
    let mut browser = site.setup.attached(terminal).await;
    let before = site.proxmox.calls().len();
    let ann = site.setup.ann().await;
    let reply = take_as(&ann, system, json!({ "label": "  before the upgrade " })).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    let shown = ann.get(&path(system)).await.json();
    assert_eq!(shown["max"], 2);
    let one = &shown["snapshots"][0];
    assert_eq!(one["id"], reply.json()["id"]);
    assert_eq!(one["label"], "before the upgrade");
    assert_eq!(
        (&one["state"], &one["is_newest"]),
        (&json!("taking"), &json!(true))
    );

    site.proxmox.next_task_waits_for("GET /nodes/node1/tasks/");
    let worker = site.worker();
    while managed::is_waiting(&site, system).await {
        assert_eq!(site.shown(system).await["state"], "running");
        assert_eq!(site.row(system).await.wanted, Wanted::Running);
    }
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;

    let id = rows(&site, system).await[0].id;
    assert_eq!(states(&site, system).await, [(id, SnapshotState::Ready)]);
    assert_eq!(there(&site), [name(id)]);
    let calls = asked(&site, before);
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (call, name) = (&calls[0], name(id));
    assert!(
        call.contains(&format!("snapname={name}")) && call.contains("vmstate=0"),
        "{call}"
    );
    assert!(site.proxmox.is_running(FIRST));
    // The same connection.
    browser.types("ls").await;
    until(|| site.setup.fake.typed(terminal).contains("ls")).await;
    let row = site.row(system).await;
    assert_eq!((row.wanted, row.seen_lock), (Wanted::Running, None));
    for action in ["take_snapshot", "snapshot_finished"] {
        let detail = ("ok".into(), json!({ "snapshot": id.0 }));
        assert_eq!(entries(&site, action).await, [detail], "{action}");
    }
    site.finish().await;
}

#[tokio::test]
async fn one_is_taken_of_a_stopped_system() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = site.proxmox.changes().len();
    let id = taken(&site, system).await;
    assert_eq!(states(&site, system).await, [(id, SnapshotState::Ready)]);
    assert_eq!(site.proxmox.changes().len(), before + 1);
    assert!(!site.proxmox.is_running(FIRST));
    let row = site.row(system).await;
    assert_eq!(row.wanted, Wanted::Stopped);
    assert_eq!(site.shown(system).await["state"], "stopped");
    site.finish().await;
}

#[tokio::test]
async fn no_more_than_allowed() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let ann = site.setup.ann().await;
    let first = taken(&site, system).await;
    // Two at once, when there is room for one.
    let both = tokio::join!(
        take_as(&ann, system, json!({})),
        take_as(&ann, system, json!({}))
    );
    let mut both = [both.0.status, both.1.status];
    both.sort();
    assert_eq!(both, [StatusCode::ACCEPTED, StatusCode::CONFLICT]);
    assert_eq!(to_the_end(&site, system).await, done());
    let all = rows(&site, system).await;
    assert_eq!(all.len(), 2);
    let shown = ann.get(&path(system)).await.json();
    let newest = |at: usize| shown["snapshots"][at]["is_newest"].clone();
    assert_eq!((newest(0), newest(1)), (json!(true), json!(false)));

    let reply = take_as(&ann, system, json!({})).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(
        reply.text().contains("at most 2 snapshots"),
        "{}",
        reply.text()
    );
    // One that is broken takes room too.
    run(
        site.pool(),
        "UPDATE snapshots SET state = 'broken' WHERE id = $1",
        first.0,
    )
    .await
    .unwrap();
    let reply = take_as(&ann, system, json!({})).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(drops(&site, system, first).await, done());
    taken(&site, system).await;
    assert_eq!(rows(&site, system).await.len(), 2);
    assert_eq!(there(&site).len(), 2);

    // With more than are allowed since, one is not enough.
    for (most, words) in [
        (2, "at most 2 snapshots. Delete one first."),
        (1, "at most 1 snapshot. Delete 2 first."),
    ] {
        sqlx::query("UPDATE limits SET max_snapshots = $1")
            .bind(most)
            .execute(site.pool())
            .await
            .unwrap();
        let reply = take_as(&ann, system, json!({})).await;
        assert!(reply.text().contains(words), "{}", reply.text());
    }
    site.finish().await;
}

#[tokio::test]
async fn with_a_limit_of_0_none_is_taken_but_old_ones_can_be_deleted() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let id = taken(&site, system).await;
    sqlx::query("UPDATE limits SET max_snapshots = 0")
        .execute(site.pool())
        .await
        .unwrap();
    let ann = site.setup.ann().await;
    let reply = take_as(&ann, system, json!({})).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("no snapshots"), "{}", reply.text());
    let shown = ann.get(&path(system)).await.json();
    assert_eq!(shown["max"], 0);
    assert_eq!(shown["snapshots"].as_array().unwrap().len(), 1);
    assert_eq!(drops(&site, system, id).await, done());
    assert_eq!(there(&site), [""; 0]);
    site.finish().await;
}

/// Each has a text of its own, and adds neither a row nor a job.
#[tokio::test]
async fn what_is_in_the_way_is_said() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let old = taken(&site, system).await;
    let ann = site.setup.ann().await;
    let refused = async |reply: common::Reply, text: &str| {
        assert_eq!(
            reply.status,
            StatusCode::CONFLICT,
            "{text}: {}",
            reply.text()
        );
        assert!(reply.text().contains(text), "{text}: {}", reply.text());
        assert_eq!(rows(&site, system).await.len(), 1, "{text}");
        assert!(!managed::is_waiting(&site, system).await, "{text}");
    };
    let set = async |sql: &'static str| {
        sqlx::query(sql).execute(site.pool()).await.unwrap();
    };
    set("UPDATE machines SET data_ready = false").await;
    refused(take_as(&ann, system, json!({})).await, "never ready").await;
    set("UPDATE machines SET data_ready = true, restore_unfinished = true").await;
    let text = "Going back was cut off. Go back again, or delete the system.";
    refused(take_as(&ann, system, json!({})).await, text).await;
    refused(drop_as(&ann, system, old).await, text).await;
    set("UPDATE machines SET restore_unfinished = false").await;
    set("INSERT INTO leftovers (system_id, volume) SELECT system_id, os_volume FROM machines")
        .await;
    let text = "still tidying up after the rebuild";
    refused(take_as(&ann, system, json!({})).await, text).await;
    set("UPDATE leftovers SET error = 'a word of the service'").await;
    let reply = take_as(&ann, system, json!({})).await;
    assert!(!reply.text().contains("a word of the service"));
    refused(reply, "An old disk of a rebuild could not be removed").await;

    // One that runs somewhere else has no machine of ours.
    let other = add_system(site.pool(), site.setup.ann, "elsewhere").await;
    let reply = take_as(&ann, other, json!({})).await;
    refused(reply, "no machine that this service made").await;
    site.finish().await;
}

#[tokio::test]
async fn a_label_is_short_and_plain() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let ann = site.setup.ann().await;
    let too_long = "x".repeat(61);
    for bad in [&*too_long, "two\nlines", "\u{7}"] {
        let reply = take_as(&ann, system, json!({ "label": bad })).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    let reply = take_as(&ann, system, json!({ "description": "x" })).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(rows(&site, system).await, []);
    sqlx::query("UPDATE limits SET max_snapshots = 5")
        .execute(site.pool())
        .await
        .unwrap();
    let longest = "\u{e4}".repeat(60);
    for (given, saved) in [
        (json!({}), Value::Null),
        (json!({ "label": null }), Value::Null),
        (json!({ "label": "   " }), Value::Null),
        (json!({ "label": longest }), json!(longest)),
    ] {
        let reply = take_as(&ann, system, given.clone()).await;
        assert_eq!(
            reply.status,
            StatusCode::ACCEPTED,
            "{given}: {}",
            reply.text()
        );
        assert_eq!(to_the_end(&site, system).await, done());
        let shown = ann.get(&path(system)).await.json();
        assert_eq!(shown["snapshots"][0]["label"], saved, "{given}");
    }
    site.finish().await;
}

/// Its repositories would never be cloned.
#[tokio::test]
async fn a_set_up_that_waits_is_not_given_up() {
    let site = Site::new().await;
    let system = site.created("box").await;
    sqlx::query("UPDATE systems SET setup_script = 'make'")
        .execute(site.pool())
        .await
        .unwrap();
    let ann = site.setup.ann().await;
    let setup = format!("/api/systems/{}/setup", system.0);
    let ask = async || {
        let body = json!({ "version": common::version(&ann, &setup).await });
        let path = format!("{setup}/run");
        let reply = ann.send(Method::POST, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    };
    ask().await;

    let reply = take_as(&ann, system, json!({})).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(
        reply.text().contains("Its set-up has not begun yet."),
        "{}",
        reply.text()
    );
    assert!(managed::is_waiting(&site, system).await);
    assert_eq!(rows(&site, system).await, []);

    let terminals = site.setup.fake.tmux().sessions.len();
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(site.setup.fake.tmux().sessions.len(), terminals + 1);
    let id = taken(&site, system).await;

    // One that was asked for again gives way to a deletion, as to all else.
    ask().await;
    assert_eq!(drops(&site, system, id).await, done());
    site.finish().await;
}

/// A refusal before anything was asked for: no row is left, and nothing was changed.
async fn assert_not_begun(site: &Site, system: SystemId, text: &str) {
    let before = site.proxmox.changes().len();
    let (_, ended) = takes(site, system).await;
    let error = failed(ended);
    assert!(error.contains(text), "{error}");
    assert_eq!(rows(site, system).await, [], "{text}");
    assert_eq!(site.proxmox.changes().len(), before, "{text}");
    let shown = site.shown(system).await;
    assert_eq!(
        (&shown["error"], &shown["state"]),
        (&json!(error), &json!("running"))
    );
}

#[tokio::test]
async fn without_the_right_the_page_can_say_why() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let pool = format!("/pool/{POOL}");
    site.proxmox.revoke(&pool, "VM.Snapshot");
    let text = "Snapshots are not switched on for this platform. An administrator can do that; \
                Admin > Platforms > Check says how.";
    assert_not_begun(&site, system, text).await;
    site.proxmox.grant(&pool, "VM.Snapshot");

    site.proxmox.snapshots_can(Snaps::None);
    assert_not_begun(&site, system, "cannot take snapshots").await;
    site.proxmox.snapshots_can(Snaps::NewestOnly);

    // Of two storages, one is nearly full.
    let data = format!("other:vm-{FIRST}-disk-1");
    let volume = site.proxmox.volume(FIRST, "scsi1").unwrap();
    let config = site.proxmox.config(FIRST)["scsi1"].clone();
    site.proxmox
        .set(FIRST, "scsi1", &config.replace(&volume, &data));
    sqlx::query("UPDATE machines SET data_volume = $1")
        .bind(&data)
        .execute(site.pool())
        .await
        .unwrap();
    site.proxmox.grant("/storage/other", "Datastore.Audit");
    site.proxmox.set_free("other", 9, 100);
    site.proxmox.set_free(STORAGE, 50, 100);
    assert_not_begun(&site, system, "too little room").await;
    site.proxmox.set_free("other", 50, 100);
    site.proxmox.set_free(STORAGE, 9, 100);
    assert_not_begun(&site, system, "too little room").await;
    site.finish().await;
}

/// A tenth is enough.
#[tokio::test]
async fn a_tenth_of_the_storage_is_room_enough() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.set_free(STORAGE, 10, 100);
    taken(&site, system).await;
    site.finish().await;
}

#[tokio::test]
async fn a_refusal_is_not_repeated() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let said = "zfs error: cannot create snapshot 'x@y': out of space";
    for disks in [0, 1] {
        let before = site.proxmox.calls().len();
        site.proxmox.fail_next_task(disks, said);
        let error = failed(takes(&site, system).await.1);
        assert!(
            error.contains("too little room on the machine's storage"),
            "{error}"
        );
        assert!(!error.contains("zfs") && !error.contains("x@y"), "{error}");
        assert_eq!(asked(&site, before).len(), 1);
        assert_eq!(rows(&site, system).await, []);
        assert_eq!(there(&site), [""; 0]);
    }
    // The call itself is refused.
    let before = site.proxmox.calls().len();
    site.proxmox
        .fail_each("/snapshot description=", How::Refuse(403));
    failed(takes(&site, system).await.1);
    assert_eq!(asked(&site, before).len(), 1);
    assert_eq!(rows(&site, system).await, []);
    assert_eq!(site.shown(system).await["state"], "running");
    site.finish().await;
}

/// With a restart of the service while the task runs, and without.
#[tokio::test]
async fn a_task_that_takes_longer_than_the_engine_waits() {
    let most = Duration::from_millis(100);
    for is_restarted in [false, true] {
        let site = Site::with(|_| {}, |timing| timing.task_most = most).await;
        let system = site.created("box").await;
        let mut id = None;
        for step in ["take", "drop"] {
            let before = site.proxmox.calls().len();
            // Until it was seen: on a slow machine, one that ends by itself can have ended before.
            site.proxmox.hold_next_task();
            match id {
                None => id = Some(asks_to_take(&site, system).await),
                Some(id) => common::snapshots::asks_to_drop(&site, system, id).await,
            }
            let worker = site.worker();
            let busy = until_it_waits(&site, system, step).await;
            assert!(busy.contains("still running at Proxmox"), "{busy}");
            if is_restarted {
                worker.kill().await;
                site.proxmox.let_task_go();
                common::jobs::expire_leases(site.pool()).await;
                assert_eq!(to_the_end(&site, system).await, done());
            } else {
                site.proxmox.let_task_go();
                assert_eq!(ended(site.pool(), system).await, done());
                worker.stop().await;
            }
            let calls = asked(&site, before);
            assert_eq!(calls.len(), 1, "{step}: {calls:?}");
            let left = usize::from(step == "take");
            assert_eq!(rows(&site, system).await.len(), left);
            assert_eq!(there(&site).len(), left);
        }
        site.finish().await;
    }
}

#[tokio::test]
async fn a_backup_is_waited_for() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let end = site.proxmox.others_task(FIRST, "backup");
    let before = site.proxmox.calls().len();
    asks_to_take(&site, system).await;
    let worker = site.worker();
    let busy = until_it_waits(&site, system, "prepare").await;
    assert!(busy.contains("for example with a backup"), "{busy}");
    until(|| site.proxmox.calls().len() > before + 40).await;
    assert_eq!(asked(&site, before), [""; 0]);
    end();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(there(&site).len(), 1);
    site.finish().await;

    // It lasts too long.
    let short = Duration::from_millis(50);
    let site = Site::with(|_| {}, |timing| timing.lock = short).await;
    let system = site.created("box").await;
    let id = taken(&site, system).await;
    let before = site.proxmox.calls().len();
    let _end = site.proxmox.others_task(FIRST, "backup");
    let new = failed(takes(&site, system).await.1);
    assert_eq!(states(&site, system).await, [(id, SnapshotState::Ready)]);
    let old = failed(drops(&site, system, id).await);
    assert_eq!(states(&site, system).await, [(id, SnapshotState::Ready)]);
    assert_eq!(asked(&site, before), [""; 0]);
    let admins = admins(&site).await;
    assert_eq!(admins["lock"], Value::Null);
    for error in [new, old, admins["error"].to_string()] {
        assert!(!error.contains("lock"), "{error}");
    }
    until_shown(&site, system, "running").await;
    site.finish().await;
}

/// It makes room, and nobody has to find out.
#[tokio::test]
async fn one_that_was_removed_in_proxmox_is_forgotten_when_another_is_taken() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let gone = taken(&site, system).await;
    site.proxmox.remove_snapshot(FIRST, &name(gone));
    let broken = SnapshotState::Broken;
    sqlx::query("UPDATE limits SET max_snapshots = 5")
        .execute(site.pool())
        .await
        .unwrap();
    let kept = add_row(&site, system, "broken", false).await;
    let id = taken(&site, system).await;
    let mut all = states(&site, system).await;
    all.sort_by_key(|(id, _)| id.0);
    let mut expected = vec![(kept, broken), (id, SnapshotState::Ready)];
    expected.sort_by_key(|(id, _)| id.0);
    assert_eq!(all, expected);
    site.finish().await;
}

/// Nothing is listed yet, and right after that the task ends well: then there is one, so
/// its row has to stay.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_comes_while_the_job_ends_is_not_forgotten() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let lists = |call: &str| call.starts_with("GET ") && call.trim_end().ends_with("/snapshot");
    site.proxmox.next_task_waits_for("/qemu/8200/snapshot");
    site.proxmox.on_first(
        |call| call.contains("/snapshot description="),
        move |proxmox, _| {
            // The job gives up, though nothing is wrong with its task.
            proxmox.refuse("/tasks/UPID", 1_000_000);
            proxmox.on_first(lists, |proxmox, n| {
                proxmox.recover();
                proxmox.meanwhile(n + 1, |proxmox| {
                    let is_complete = || {
                        let all = proxmox.snapshots(FIRST);
                        all.len() == 1 && all.values().all(|one| !one.contains_key("snapstate"))
                    };
                    let start = std::time::Instant::now();
                    tokio::task::block_in_place(|| {
                        while !is_complete() && start.elapsed() < Duration::from_secs(30) {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    });
                });
            });
        },
    );
    let (id, ended) = takes(&site, system).await;
    failed(ended);
    let states = states(&site, system).await;
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].0, id);
    site.finish().await;
}

/// The job gives up, though its task ends well: it is there and can be gone back to. Also
/// if Proxmox does not answer the one question about that at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_that_is_complete_when_the_job_gives_up_is_ready() {
    for is_silent in [false, true] {
        let site = Site::new().await;
        let system = site.created("box").await;
        site.proxmox.on_first(
            |call| call.contains("/snapshot description="),
            move |proxmox, _| {
                proxmox.refuse("/tasks/UPID", 1_000_000);
                proxmox.on_first(
                    |call| call.starts_with("GET ") && call.trim_end().ends_with("/snapshot"),
                    move |proxmox, n| {
                        if is_silent {
                            proxmox.fail(n, How::Refuse(595));
                        }
                        proxmox.meanwhile(n, |proxmox| {
                            let start = std::time::Instant::now();
                            tokio::task::block_in_place(|| {
                                while !proxmox.is_idle()
                                    && start.elapsed() < Duration::from_secs(30)
                                {
                                    std::thread::sleep(Duration::from_millis(1));
                                }
                            });
                        });
                    },
                );
            },
        );
        let (id, ended) = takes(&site, system).await;
        failed(ended);
        let ready = [(id, SnapshotState::Ready)];
        assert_eq!(states(&site, system).await, ready, "{is_silent}");
        site.finish().await;
    }
}

/// It would keep a disk that is not the system's, or not as it is to be.
#[tokio::test]
async fn none_is_taken_of_a_vm_with_other_disks() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let foreign = format!("{STORAGE}:vm-{FIRST}-disk-7,size=1G");
    site.proxmox.set(FIRST, "scsi2", &foreign);
    assert_not_begun(&site, system, "left alone").await;
    let unknown = admins(&site).await["unknown_disks"].to_string();
    assert!(unknown.contains("scsi2"), "{unknown}");
    site.proxmox.unset(FIRST, "scsi2");

    let disk = site.proxmox.config(FIRST)["scsi1"].clone();
    site.proxmox
        .set_pending(FIRST, "scsi1", &format!("{disk},ssd=1"));
    assert_not_begun(&site, system, "left alone").await;
    site.finish().await;
}

/// How full a storage is only some tokens may ask. That is no reason to take none.
#[tokio::test]
async fn a_storage_that_the_token_may_not_ask_about_is_no_obstacle() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let path = format!("/storage/{STORAGE}");
    for right in ["Datastore.Audit", "Datastore.AllocateSpace"] {
        site.proxmox.revoke(&path, right);
    }
    taken(&site, system).await;
    site.finish().await;
}

/// The last answer before it took so long that the VM may be somebody else's by now, so
/// nothing was asked for. Then there is no row either.
#[tokio::test]
async fn a_call_that_was_not_made_is_not_counted() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let before = site.proxmox.calls().len();
    asks_to_take(&site, system).await;
    let lists = |call: &str| call.starts_with("GET ") && call.trim_end().ends_with("/snapshot");
    site.proxmox.on_first(lists, move |proxmox, _| {
        proxmox.on_first(lists, |proxmox, n| {
            proxmox.fail(n, How::Late(PROOF_VALID + Duration::from_millis(500)));
            proxmox.meanwhile(n, |proxmox| proxmox.set(FIRST, "tags", "triple-c"));
        });
    });
    failed(to_the_end(&site, system).await);
    assert_eq!(asked(&site, before), [""; 0]);
    assert_eq!(rows(&site, system).await, []);
    site.finish().await;
}
