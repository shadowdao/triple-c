//! What else is done with a system that has snapshots: rebuilding, deleting and forgetting
//! it, and what an administrator sees and may do.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::{leftover, Power, Wanted};
use triple_c_web::reconcile;
use triple_c_web::snapshots::SnapshotState;
use triple_c_web::systems::SystemId;

mod common;

use common::creation::{Site, AWAY};
use common::jobs::{ended, expire_leases};
use common::machine::{soon, until};
use common::managed::{
    asks, assert_deleted, does, done, is_there, is_waiting, until_it_waits, Does,
};
use common::proxmox::{never_two_moments, How, FIRST, POOL};
use common::rebuild::{self, assert_new, clean_up_is_due, in_use, is_connected, leftovers};
use common::restore::{assert_between, site_of, times};
use common::snapshots::{
    admins, asked, asks_to_drop, asks_to_go_back, asks_to_take, drops, entries, failed, goes_back,
    name, path, rows, run, states, take_as, taken, there, to_the_end,
};
use common::Reply;

/// Everything that is asked for goes at once, and Proxmox is away after a moment.
async fn looks(site: &Site) {
    reconcile::once(site.state()).await;
    tokio::time::sleep(AWAY).await;
    reconcile::once(site.state()).await;
}

async fn forget(site: &Site, system: SystemId) -> Reply {
    let path = format!("/api/admin/systems/{}/forget", system.0);
    let body = Some(json!({ "name": "box" }));
    site.admin.send(Method::POST, &path, body).await
}

async fn jobs_of(site: &Site, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = $1")
        .bind(kind)
        .fetch_one(site.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_system_with_snapshots_is_not_rebuilt() {
    let (site, system) = in_use(|_| {}).await;
    let mut ids = Vec::new();
    for text in [
        "This system has 1 snapshot. A rebuild gives it a new system disk, and it belongs to the \
         old one. Delete it first.",
        "This system has 2 snapshots. A rebuild gives it a new system disk, and they belong to \
         the old one. Delete them first.",
    ] {
        ids.push(taken(&site, system).await);
        let before = rebuild::Before::of(&site, system).await;
        let reply = rebuild::ask(&site, system).await;
        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert!(reply.text().contains(text), "{}", reply.text());
        // Nothing was asked for, noted or ended.
        assert_eq!(jobs_of(&site, "rebuild").await, 0);
        assert_eq!(entries(&site, "rebuild_system").await, []);
        assert_eq!(site.proxmox.calls().len(), before.calls);
        assert!(site.proxmox.is_running(FIRST));
        is_connected(&site, &before).await;
    }
    // One that is not complete keeps the disk as well.
    run(&site, "UPDATE snapshots SET state = 'broken'").await;
    let reply = rebuild::ask(&site, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);

    // After they are deleted it is rebuilt, and the old disk goes.
    for id in ids {
        assert_eq!(drops(&site, system, id).await, done());
    }
    let before = rebuild::asks(&site, system).await;
    assert_eq!(to_the_end(&site, system).await, done());
    assert_new(&site, &before, "").await;
    assert!(!site.volumes().contains(&before.os));
    site.finish().await;
}

/// Proxmox would keep the old disk for the snapshot.
#[tokio::test]
async fn none_is_taken_while_a_leftover_is_there() {
    let (site, before) = rebuild::asked().await;
    let system = before.system;
    assert_eq!(to_the_end(&site, system).await, done());
    assert_eq!(leftovers(&site, system).await.len(), 1);
    let ann = site.setup.ann().await;
    let calls = site.proxmox.calls().len();
    let reply = take_as(&ann, system, json!({})).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(reply.text().contains("still tidying up"));
    assert_eq!(rows(&site, system).await, []);
    assert_eq!(site.proxmox.calls().len(), calls);

    clean_up_is_due(&site).await;
    leftover::once(site.state()).await;
    assert_eq!(leftovers(&site, system).await, []);
    taken(&site, system).await;
    site.finish().await;
}

#[tokio::test]
async fn deleting_a_system_takes_its_snapshots_with_it() {
    let site = Site::new().await;
    let system = site.created("box").await;
    for _ in 0..2 {
        taken(&site, system).await;
    }
    site.proxmox.take_snapshot(FIRST, "nightly");
    let volumes = ["scsi0", "scsi1"].map(|slot| site.proxmox.volume(FIRST, slot).unwrap());
    assert_eq!(site.proxmox.snapshots_on(&volumes[1]).len(), 3);

    // Not while one is being taken or deleted.
    let id = rows(&site, system).await[0].id;
    asks_to_drop(&site, system, id).await;
    let path = format!("/api/systems/{}", system.0);
    let body = || Some(json!({ "name": "box" }));
    let ann = site.setup.ann().await;
    let reply = ann.send(Method::DELETE, &path, body()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let said = reply.text();
    assert!(
        said.contains("a snapshot of this system is being deleted (since 20"),
        "{said}"
    );
    assert_eq!(site.good_credentials(system).await, 1);
    assert_eq!(to_the_end(&site, system).await, done());
    let reply = take_as(&ann, system, json!({})).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    let reply = ann.send(Method::DELETE, &path, body()).await;
    let said = reply.text();
    assert!(
        said.contains("a snapshot of this system is being taken (since 20"),
        "{said}"
    );
    assert_eq!(to_the_end(&site, system).await, done());

    let before = site.proxmox.calls().len();
    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert_deleted(&site, system, "").await;
    assert_eq!(rows(&site, system).await, []);
    for volume in volumes {
        assert_eq!(site.proxmox.snapshots_on(&volume), [""; 0]);
    }
    // They go with the VM, and are not deleted one by one.
    assert_eq!(asked(&site, before), [""; 0]);
    site.finish().await;
}

#[tokio::test]
async fn forgetting_a_system_forgets_its_snapshots() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let id = taken(&site, system).await;
    site.proxmox.move_to_pool(FIRST, None);
    failed(does(&site, Does::Delete, system).await);
    let calls = site.proxmox.calls().len();
    let reply = forget(&site, system).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert!(!is_there(&site, system).await);
    assert_eq!(rows(&site, system).await, []);
    assert_eq!(site.proxmox.calls().len(), calls);
    assert_eq!(there(&site), [name(id)]);
    site.finish().await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    Take,
    Drop,
    Restore,
}

/// Its owner could do nothing with it, and neither could an administrator.
#[tokio::test]
async fn a_dead_server_with_a_snapshot_under_way() {
    for (what, call) in [
        (What::Take, "/snapshot description="),
        (What::Drop, "DELETE "),
        (What::Restore, "/rollback"),
    ] {
        let case = format!("{what:?}");
        let (site, system, old) = site_of(Site::new().await).await;
        match what {
            What::Take => drop(asks_to_take(&site, system).await),
            What::Drop => asks_to_drop(&site, system, old).await,
            What::Restore => asks_to_go_back(&site, system, old).await,
        }
        // Its task runs on, and nobody hears of it.
        site.proxmox.on_first(
            move |seen| seen.contains(call),
            |proxmox, n| proxmox.fail_from(n + 1, How::Refuse(595)),
        );
        let refused = async |when: &str| {
            let reply = forget(&site, system).await;
            assert_eq!(reply.status, StatusCode::CONFLICT, "{case} {when}");
            let text = reply.text();
            assert!(text.contains("does not answer for 10 minutes"), "{text}");
            assert!(is_waiting(&site, system).await, "{case} {when}");
        };
        refused("not begun").await;
        let worker = site.worker();
        let step = match what {
            What::Take => "take",
            What::Drop => "drop",
            What::Restore => "roll_back",
        };
        until(|| times(&site, 0, call) > 0).await;
        until_it_waits(&site, system, step).await;
        refused("not looked at").await;
        reconcile::once(site.state()).await;
        refused("away for a moment").await;

        looks(&site).await;
        let reply = forget(&site, system).await;
        assert_eq!(reply.status, StatusCode::OK, "{case}: {}", reply.text());
        assert!(!is_there(&site, system).await, "{case}");
        let job = async || -> Value {
            sqlx::query_scalar("SELECT to_jsonb(jobs) FROM jobs ORDER BY created_at DESC LIMIT 1")
                .fetch_one(site.pool())
                .await
                .unwrap()
        };
        let (left, changes) = (job().await, site.proxmox.changes().len());
        assert_eq!(left["state"], "failed", "{case}");
        site.proxmox.recover();
        expire_leases(site.pool()).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(site.proxmox.changes().len(), changes, "{case}");
        assert_eq!(job().await, left, "{case}");
        assert!(site.proxmox.guests().contains(&FIRST), "{case}");
        worker.stop().await;
        never_two_moments(&site.proxmox);
        site.finish().await;
    }
}

/// Only those jobs: a start or a rebuild is not given up, however long Proxmox is away.
#[tokio::test]
async fn another_job_of_a_dead_server_is_not_given_up() {
    let site = Site::new().await;
    let system = site.created("box").await;
    asks(&site, Does::Stop, system).await;
    site.proxmox
        .fail_from(site.proxmox.calls().len() + 1, How::Refuse(595));
    looks(&site).await;
    let reply = forget(&site, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(is_waiting(&site, system).await);
    site.finish().await;
}

#[tokio::test]
async fn a_deleted_snapshot_does_not_hide_a_failed_deletion() {
    let (site, system, old) = site_of(Site::new().await).await;
    site.proxmox.move_to_pool(FIRST, None);
    failed(does(&site, Does::Delete, system).await);
    site.proxmox.move_to_pool(FIRST, Some(POOL));
    assert_eq!(drops(&site, system, old).await, done());
    // While another one is under way, that is waited for: Proxmox answers.
    asks_to_take(&site, system).await;
    let reply = forget(&site, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    let reply = forget(&site, system).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert!(!is_there(&site, system).await);
    site.finish().await;
}

#[tokio::test]
async fn the_hint_about_the_lock_stays() {
    for is_deleted in [true, false] {
        let short = Duration::from_millis(50);
        let site = Site::with(|_| {}, |timing| timing.lock = short).await;
        let (site, system, id) = site_of(site).await;
        let before = times(&site, 0, "/status/start");
        assert_eq!(does(&site, Does::Stop, system).await, done());
        site.proxmox.cut_next_task_after(1);
        failed(goes_back(&site, system, id).await);
        assert_between(&site, system, before, "").await;
        let seen = admins(&site).await["lock"].clone();
        assert_eq!(seen["name"], "rollback");
        assert!(seen["at"].is_string());

        // Its deletion waits for that, and says so as before.
        if is_deleted {
            asks(&site, Does::Delete, system).await;
            let worker = site.worker();
            until_it_waits(&site, system, "check").await;
            looks(&site).await;
            let shown = admins(&site).await;
            assert_eq!(
                (&shown["lock"], &shown["state"]),
                (&seen, &json!("deleting"))
            );
            // Not any more once it goes on.
            site.proxmox.hold_next_task();
            site.proxmox.unlock(FIRST);
            soon(async {
                while !admins(&site).await["lock"].is_null() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
            until(|| !site.proxmox.is_idle()).await;
            site.proxmox.let_task_go();
            assert_eq!(ended(site.pool(), system).await, done());
            worker.stop().await;
            assert_deleted(&site, system, "").await;
        } else {
            failed(goes_back(&site, system, id).await);
            assert_eq!(admins(&site).await["lock"], seen);
            site.proxmox.unlock(FIRST);
            assert_eq!(goes_back(&site, system, id).await, done());
            assert_eq!(admins(&site).await["lock"], Value::Null);
        }
        site.finish().await;
    }
}

#[tokio::test]
async fn an_admin_sees_how_many_and_deletes() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let ann = site.setup.ann().await;
    let reply = take_as(&ann, system, json!({ "label": "before the move" })).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    assert_eq!(to_the_end(&site, system).await, done());
    let old = rows(&site, system).await[0].id;
    let new = taken(&site, system).await;

    let reply = site.admin.get("/api/admin/systems").await;
    assert!(!reply.text().contains("before the move"));
    let listed = reply.json()[0]["snapshots"].clone();
    let of = |at: usize| &listed[at];
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!([&of(0)["id"], &of(1)["id"]], [&json!(new.0), &json!(old.0)]);
    let keys: Vec<_> = of(0).as_object().unwrap().keys().collect();
    assert_eq!(keys, ["created_at", "id"]);

    // Neither on their own routes nor on the owner's.
    let refused = [
        (Method::GET, path(system)),
        (Method::POST, path(system)),
        (Method::POST, format!("{}/{}/restore", path(system), new.0)),
        (Method::DELETE, format!("{}/{}", path(system), new.0)),
        (Method::POST, format!("/api/admin{}", &path(system)[4..])),
        (
            Method::POST,
            format!("/api/admin{}/{}/restore", &path(system)[4..], new.0),
        ),
    ];
    for (method, path) in refused {
        let body = match path.ends_with("restore") {
            true => json!({ "name": "box" }),
            false => json!({}),
        };
        let body = (method == Method::POST).then_some(body);
        let reply = site.admin.send(method.clone(), &path, body).await;
        assert!(
            [StatusCode::NOT_FOUND, StatusCode::METHOD_NOT_ALLOWED].contains(&reply.status),
            "{method} {path}: {}",
            reply.status
        );
    }
    assert!(!is_waiting(&site, system).await);

    let one = format!("/api/admin{}/{}", &path(system)[4..], old.0);
    let reply = ann.send(Method::DELETE, &one, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let reply = site.admin.send(Method::DELETE, &one, None).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(to_the_end(&site, system).await, done());
    let ready = SnapshotState::Ready;
    assert_eq!(states(&site, system).await, [(new, ready)]);
    assert_eq!(there(&site), [name(new)]);
    let told: Vec<(String, String, Value)> = sqlx::query_as(
        "SELECT actor_label, target_label, detail FROM activity WHERE action = 'delete_snapshot'",
    )
    .fetch_all(site.pool())
    .await
    .unwrap();
    let detail = json!({ "snapshot": old.0 });
    assert_eq!(told, [("root@example.com".into(), "box".into(), detail)]);
    site.finish().await;
}

/// The job has its end first: nothing else is done with the VM meanwhile.
#[tokio::test]
async fn a_blocked_users_system_is_stopped_after_its_snapshot() {
    for what in [What::Take, What::Drop, What::Restore] {
        let case = format!("{what:?}");
        let (site, system, old) = site_of(Site::new().await).await;
        site.proxmox.hold_next_task();
        match what {
            What::Take => drop(asks_to_take(&site, system).await),
            What::Drop => asks_to_drop(&site, system, old).await,
            What::Restore => asks_to_go_back(&site, system, old).await,
        }
        let worker = site.worker();
        let task = match what {
            What::Take => "/snapshot description=",
            What::Drop => "DELETE ",
            What::Restore => "/status/shutdown",
        };
        until(|| times(&site, 0, task) == 1 + usize::from(what == What::Take)).await;
        run(&site, "UPDATE users SET blocked = true WHERE NOT is_admin").await;
        reconcile::once(site.state()).await;
        assert_eq!(jobs_of(&site, "stop").await, 0, "{case}");
        assert!(site.proxmox.is_running(FIRST), "{case}");

        site.proxmox.let_task_go();
        assert_eq!(ended(site.pool(), system).await, done(), "{case}");
        reconcile::once(site.state()).await;
        // Going back does not start the system of a blocked user.
        let stops = i64::from(what != What::Restore);
        assert_eq!(jobs_of(&site, "stop").await, stops, "{case}");
        assert_eq!(ended(site.pool(), system).await, done(), "{case}");
        worker.stop().await;
        let row = site.row(system).await;
        let off = (Wanted::Stopped, Some(Power::Stopped));
        assert_eq!((row.wanted, row.power), off, "{case}");
        let left = match what {
            What::Take => 2,
            What::Drop => 0,
            What::Restore => 1,
        };
        assert_eq!(states(&site, system).await.len(), left, "{case}");
        site.finish().await;
    }
}

/// So that the page of a system needs no second question, which would count as use of the
/// session.
#[tokio::test]
async fn a_system_says_what_is_done_with_it_and_what_snapshots_it_has() {
    let site = Site::with(|_| {}, |timing| timing.lock = Duration::from_millis(50)).await;
    let (site, system, _) = site_of(site).await;
    let ann = site.setup.ann().await;
    let shown = async || {
        let one = ann.get(&format!("/api/systems/{}", system.0)).await.json();
        let all = ann.get("/api/systems").await.json();
        for key in ["doing", "is_between"] {
            assert_eq!(all[0][key], one[key]);
        }
        // Of the list only as much as is shown there.
        assert_eq!(all[0].get("snapshots"), None);
        assert_eq!(one["snapshots"], ann.get(&path(system)).await.json());
        one
    };
    let still = shown().await;
    assert_eq!(
        (&still["doing"], &still["is_between"]),
        (&Value::Null, &json!(false))
    );
    assert_eq!(still["snapshots"]["snapshots"].as_array().unwrap().len(), 1);

    assert_eq!(does(&site, Does::Stop, system).await, done());
    site.proxmox.hold_next_task();
    let id = asks_to_take(&site, system).await;
    let worker = site.worker();
    until(|| times(&site, 0, "/snapshot description=") == 2).await;
    let taking = shown().await;
    assert_eq!(taking["doing"]["kind"], "snapshot");
    let since: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(taking["doing"]["since"].clone()).unwrap();
    let asked_at: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT created_at FROM jobs WHERE state = 'waiting'")
            .fetch_one(site.pool())
            .await
            .unwrap();
    assert_eq!(since, asked_at);
    assert_eq!(taking["snapshots"]["snapshots"][0]["state"], "taking");
    site.proxmox.let_task_go();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(shown().await["doing"], Value::Null);

    let before = times(&site, 0, "/status/start");
    site.proxmox.cut_next_task_after(1);
    failed(goes_back(&site, system, id).await);
    assert_between(&site, system, before, "").await;
    let between = shown().await;
    assert_eq!(
        (&between["state"], &between["is_between"]),
        (&json!("failed"), &json!(true))
    );
    site.finish().await;
}
