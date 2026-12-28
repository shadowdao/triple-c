//! Whatever a system says of its update, its owner and the admins get it back.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::jobs::{self, JobKind};
use triple_c_web::reconcile;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::Failure;

mod common;

use common::creation::Site;
use common::jobs::{ended, Worker};
use common::kit::{Lie, Stage};
use common::machine::{soon, until};
use common::managed::{asks, assert_deleted, does, done, is_waiting, until_it_waits, Does};
use common::proxmox::FIRST;
use common::snapshots::{entries, failed, run};
use common::updates::{
    asks_to_update, goes_to, known, passes, plays, site, stays_a_while, switched, until_waits_for,
};
use common::Reply;

const INSTALLING: &[Stage] = &[Stage::Installing];

/// The system installs, for as long as the kit says so.
async fn installing() -> (Site, SystemId, Worker) {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    (site, system, worker)
}

async fn admin_asks(site: &Site, method: Method, system: SystemId, body: Option<Value>) -> Reply {
    let stop = if method == Method::POST { "/stop" } else { "" };
    let path = format!("/api/admin/systems/{}{stop}", system.0);
    site.admin.send(method, &path, body).await
}

/// How the update ended, and not what came after it.
async fn update_ended(site: &Site, system: SystemId) -> (String, Option<String>) {
    let query = "SELECT state, error FROM jobs WHERE system_id = $1 AND kind = 'update'";
    let ended = sqlx::query_as(query).bind(system).fetch_one(site.pool());
    ended.await.unwrap()
}

#[tokio::test]
async fn a_kit_that_waits_for_ever_is_no_sign() {
    let (site, system) = site().await;
    plays(&site, &[&[Stage::Waiting]]);
    site.setup.fake.tmux().kit.lies = Some(Lie::Waits);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the beginning").await;
    passes(&site, system, 6).await;
    until_waits_for(&site, system, "wait", "the calling off").await;
    passes(&site, system, 9).await;
    stays_a_while(&site, system, "wait").await;
    assert_eq!(switched(&site), (0, 0));
    passes(&site, system, 2).await;
    until(|| switched(&site).1 == 1).await;
    // It goes on in the same way, and there is nothing left to try.
    until_waits_for(&site, system, "wait", "the calling off").await;
    passes(&site, system, 11).await;
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(reason, Failure::NotBack.sentence());
    assert!(!site.proxmox.is_running(FIRST));
    assert_eq!(site.setup.fake.tmux().kit.installed, 0);
    // Ann has it back.
    assert_eq!(does(&site, Does::Delete, system).await, done());
    assert_deleted(&site, system, "a kit that waits").await;
    site.finish().await;
}

/// Each step begins anew, and none of them takes long.
#[tokio::test]
async fn an_update_ends_after_four_hours_whatever_the_kit_says() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING]);
    site.setup.fake.tmux().kit.lies = Some(Lie::Forgets);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    let has_sent = || site.setup.fake.tmux().kit.count("run") > 0;
    until(has_sent).await;
    let asked = || site.setup.fake.tmux().kit.asked.len();
    let before = asked();
    until(|| asked() > before + 40).await;
    assert!(is_waiting(&site, system).await);
    assert_eq!(switched(&site), (0, 0));
    soon(async {
        // Some of it is lost, as a step can end at the same moment.
        while is_waiting(&site, system).await {
            passes(&site, system, 20).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    worker.stop().await;
    let (state, reason) = update_ended(&site, system).await;
    assert_eq!(
        (&*state, reason.as_deref()),
        ("failed", Some(Failure::NotBack.sentence()))
    );
    assert!(!site.proxmox.is_running(FIRST));
    asks(&site, Does::Start, system).await;
    site.finish().await;
}

/// One that is slow, is switched on once more, and then installs again.
#[tokio::test]
async fn a_slow_update_has_the_time_that_it_needs() {
    let (site, system, worker) = installing().await;
    passes(&site, system, 91).await;
    until(|| switched(&site).1 == 1).await;
    until_waits_for(&site, system, "wait", "the installation").await;
    passes(&site, system, 85).await;
    stays_a_while(&site, system, "wait").await;
    goes_to(&site, Stage::Restarting);
    until_waits_for(&site, system, "wait", "the restart").await;
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    site.finish().await;
}

#[tokio::test]
async fn an_admin_stops_a_system_in_the_middle_of_an_update() {
    let (site, system, worker) = installing().await;
    for body in [None, Some(json!({ "even_if_updating": false }))] {
        let refused = admin_asks(&site, Method::POST, system, body).await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
        let text = refused.text();
        assert!(text.contains("this system is being updated"), "{text}");
        assert!(text.contains("may not start again"), "{text}");
    }
    let body = json!({ "even_if_updating": true });
    let reply = admin_asks(&site, Method::POST, system, Some(body)).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert!(!site.proxmox.is_running(FIRST));
    assert_eq!(update_ended(&site, system).await, ("done".to_owned(), None));
    assert_eq!(known(&site, system).await.updated_at, None);
    // The owner is told, and nothing of the update goes on.
    assert_eq!(known(&site, system).await.failure, Some(Failure::Stopped));
    let log = entries(&site, "update_finished").await;
    assert!(log[0].1["ended_early"].is_string(), "{log:?}");
    let log = entries(&site, "stop_system").await;
    assert_eq!(log[0].1["update_interrupted"], true);
    assert_eq!(does(&site, Does::Start, system).await, done());
    site.finish().await;
}

#[tokio::test]
async fn an_admin_deletes_a_system_in_the_middle_of_an_update() {
    let (site, system, worker) = installing().await;
    let refused = admin_asks(
        &site,
        Method::DELETE,
        system,
        Some(json!({ "name": "box" })),
    )
    .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    let body = json!({ "name": "box", "even_if_updating": true });
    // Only for admins: the owner has it back in some hours at the latest.
    let ann = site.setup.ann().await;
    let path = format!("/api/systems/{}", system.0);
    let hers = ann.send(Method::DELETE, &path, Some(body.clone())).await;
    assert_eq!(hers.status, StatusCode::CONFLICT);
    assert!(is_waiting(&site, system).await);
    let reply = admin_asks(&site, Method::DELETE, system, Some(body)).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_deleted(&site, system, "an update").await;
    site.finish().await;
}

/// It only looks what there is, and nothing can break yet.
#[tokio::test]
async fn an_admin_is_not_warned_before_anything_is_installed() {
    let (site, system) = site().await;
    asks_to_update(&site, system).await;
    let reply = admin_asks(&site, Method::POST, system, None).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(site.setup.fake.tmux().kit.count("run"), 0);
    let failures = "SELECT count(*) FROM system_updates WHERE failure IS NOT NULL";
    let count = sqlx::query_scalar::<_, i64>(failures).fetch_one(site.pool());
    assert_eq!(count.await.unwrap(), 0);
    site.finish().await;
}

/// The warning is only for updates: nothing else is interrupted by it.
#[tokio::test]
async fn nothing_else_is_interrupted() {
    let (site, system) = site().await;
    common::snapshots::asks_to_take(&site, system).await;
    for method in [Method::POST, Method::DELETE] {
        let mut body = json!({ "even_if_updating": true });
        if method == Method::DELETE {
            body["name"] = "box".into();
        }
        let refused = admin_asks(&site, method, system, Some(body)).await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
        assert!(refused.text().contains("snapshot"), "{}", refused.text());
    }
    let job = jobs::unfinished(site.pool(), system).await.unwrap();
    assert_eq!(job.unwrap().kind, JobKind::Snapshot);
    site.finish().await;
}

/// It switches the VM on, and nobody has heard yet whether that came through.
#[tokio::test]
async fn a_call_that_is_under_way_is_waited_for() {
    for (step, seconds) in [("back", 20.0), ("wait", 0.0)] {
        let (site, system) = site().await;
        asks_to_update(&site, system).await;
        run(
            &site,
            &format!(
                "UPDATE jobs SET step = '{step}', lease = gen_random_uuid(),
                     lease_until = now() + interval '1 minute' WHERE state = 'waiting'"
            ),
        )
        .await;
        let body = json!({ "even_if_updating": true });
        let reply = admin_asks(&site, Method::POST, system, Some(body)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        let wait: f64 = sqlx::query_scalar(
            "SELECT extract(epoch FROM not_before - created_at)::float8 FROM jobs
             WHERE state = 'waiting' AND kind = 'stop'",
        )
        .fetch_one(site.pool())
        .await
        .unwrap();
        assert!((wait - seconds).abs() < 1.0, "{step}: {wait}");
        site.finish().await;
    }
}

#[tokio::test]
async fn blocking_its_owner_stops_it_in_the_middle_of_an_update() {
    for first in [None, Some(New::Made), Some(New::Rebuilt)] {
        let (site, system, worker) = match first {
            None => installing().await,
            Some(how) => first_updates(how, FIRST_INSTALLS).await,
        };
        site.setup.fake.tmux().kit.lies = Some(Lie::Waits);
        let path = format!("/api/users/{}/blocked", site.setup.ann);
        let body = json!({ "blocked": true });
        let reply = site.admin.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        reconcile::once(site.state()).await;
        assert_eq!(ended(site.pool(), system).await, done(), "{first:?}");
        worker.stop().await;
        assert!(!site.proxmox.is_running(FIRST), "{first:?}");
        site.finish().await;
    }
}

/// Somebody has deleted it there. Nothing can be installing.
#[tokio::test]
async fn one_whose_machine_is_gone_can_be_deleted_at_once() {
    for is_connected in [true, false] {
        let (site, system, worker) = installing().await;
        site.setup.fake.tmux().kit.is_silent = true;
        if !is_connected {
            run(&site, "UPDATE credentials SET state = 'revoked'").await;
            site.state().hub.disconnect_system(system);
        }
        site.proxmox.remove(FIRST);
        let reason = failed(ended(site.pool(), system).await);
        assert_eq!(reason, Failure::Gone.sentence());
        assert_eq!(switched(&site).0, 0);
        assert_eq!(does(&site, Does::Delete, system).await, done());
        worker.stop().await;
        assert_deleted(&site, system, "gone").await;
        site.finish().await;
    }
}

/// The same while it is switched off and on.
#[tokio::test]
async fn one_whose_machine_goes_later_can_be_deleted_too() {
    let (site, system, worker) = installing().await;
    site.proxmox.set_pending(FIRST, "scsi1", "local:other");
    passes(&site, system, 91).await;
    until_it_waits(&site, system, "back").await;
    site.proxmox.remove(FIRST);
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(reason, Failure::Gone.sentence());
    site.finish().await;
}

/// And after that, when nothing else is left to try but to wait.
#[tokio::test]
async fn one_whose_machine_goes_after_it_was_switched_on_can_be_deleted_too() {
    let (site, system, worker) = installing().await;
    passes(&site, system, 91).await;
    until(|| switched(&site).1 == 1).await;
    until_waits_for(&site, system, "wait", "the installation").await;
    site.setup.fake.tmux().kit.is_silent = true;
    until_waits_for(&site, system, "wait", "the end").await;
    site.proxmox.remove(FIRST);
    let reason = failed(ended(site.pool(), system).await);
    worker.stop().await;
    assert_eq!(reason, Failure::Gone.sentence());
    site.finish().await;
}

/// It installs, and an end of the job would let somebody in.
#[tokio::test]
async fn a_machine_that_is_not_seen_for_a_moment_is_not_gone() {
    let (site, system, worker) = installing().await;
    site.setup.fake.tmux().kit.is_silent = true;
    until_waits_for(&site, system, "wait", "the kit").await;
    for _ in 0..2 {
        // The job asks for two things in turn, and only one of them is whether it is gone:
        // so Proxmox says that three times, and then the VM is there again.
        let asked = AtomicUsize::new(0);
        site.proxmox.on_first(
            move |call| {
                asked.load(Ordering::SeqCst) >= 6
                    || call.contains("/cluster/nextid") && {
                        asked.fetch_add(1, Ordering::SeqCst);
                        false
                    }
            },
            |proxmox, _| proxmox.is_missing(FIRST, false),
        );
        site.proxmox.is_missing(FIRST, true);
        until(|| site.proxmox.is_running(FIRST)).await;
        let query = "SELECT data ->> 'missing' FROM jobs WHERE kind = 'update'";
        soon(async {
            loop {
                let missing: Option<String> = sqlx::query_scalar(query)
                    .fetch_one(site.pool())
                    .await
                    .unwrap();
                if missing.is_none() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        assert!(is_waiting(&site, system).await);
    }
    site.setup.fake.tmux().kit.is_silent = false;
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert_eq!(switched(&site), (0, 0));
    site.finish().await;
}

/// Proxmox makes a backup of it, for hours. Then it has the time to repair itself.
#[tokio::test]
async fn a_long_backup_costs_the_update_no_time() {
    let (site, system, worker) = installing().await;
    site.proxmox.hold_lock(FIRST, true);
    passes(&site, system, 91).await;
    until_it_waits(&site, system, "back").await;
    passes(&site, system, 180).await;
    until_it_waits(&site, system, "back").await;
    site.proxmox.hold_lock(FIRST, false);
    until(|| switched(&site).1 == 1).await;
    ends_well_after(site, system, worker).await;
}

/// The same for one that has used up its time before.
#[tokio::test]
async fn whoever_is_switched_off_and_on_has_time_to_repair_itself() {
    let (site, system) = site().await;
    plays(&site, &[INSTALLING, INSTALLING]);
    asks_to_update(&site, system).await;
    let worker = site.worker();
    until_waits_for(&site, system, "wait", "the installation").await;
    passes(&site, system, 85).await;
    goes_to(&site, Stage::Ended("cut_off", None));
    until(|| site.setup.fake.tmux().kit.count("run") == 2).await;
    until_waits_for(&site, system, "wait", "the installation").await;
    passes(&site, system, 91).await;
    until(|| switched(&site).1 == 1).await;
    ends_well_after(site, system, worker).await;
}

/// It was switched off and on, and is slow again.
async fn ends_well_after(site: Site, system: SystemId, worker: Worker) {
    until_waits_for(&site, system, "wait", "the installation").await;
    passes(&site, system, 85).await;
    stays_a_while(&site, system, "wait").await;
    assert_eq!(switched(&site).1, 1);
    goes_to(&site, Stage::Ended("ok", Some(0)));
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    assert!(site.proxmox.is_running(FIRST));
    site.finish().await;
}

/// How Ann's only system got to its first updates.
#[derive(Debug, Clone, Copy)]
enum New {
    Made,
    Rebuilt,
}

const NEW: [New; 2] = [New::Made, New::Rebuilt];

/// It installs its first updates, before its owner's repositories and script.
async fn first_updates(how: New, waits_for: (&str, &str)) -> (Site, SystemId, Worker) {
    let mut site = Site::with(|_| {}, |_| {}).await;
    site.setup.state.update_timing = common::updates::quick();
    common::updates::window_in(&site, chrono::TimeDelta::hours(12)).await;
    let system = match how {
        New::Made => {
            common::updates::at_start(&site, true).await;
            site.create("box").await
        }
        New::Rebuilt => {
            let system = site.created("box").await;
            until(|| site.state().hub.is_connected(system)).await;
            // Its set-up has run on the machine that it had.
            let last = "UPDATE systems SET setup_last = jsonb_build_object('at', now(),
                            'terminal', gen_random_uuid(), 'problem', NULL)";
            run(&site, last).await;
            common::updates::at_start(&site, true).await;
            let reply = common::rebuild::ask(&site, system).await;
            assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
            system
        }
    };
    {
        let kit = &mut site.setup.fake.tmux().kit;
        kit.waits(1);
        if waits_for.0 == "prepare" {
            kit.prepare_takes = 1_000_000;
        }
    }
    plays(&site, &[INSTALLING]);
    let worker = site.worker();
    until_waits_for(&site, system, waits_for.0, waits_for.1).await;
    (site, system, worker)
}

const FIRST_INSTALLS: (&str, &str) = ("wait", "the installation");
const FIRST_DOWNLOADS: (&str, &str) = ("prepare", "the download");

#[tokio::test]
async fn a_new_or_rebuilt_system_is_deleted_during_its_first_updates() {
    for how in NEW {
        for at in [FIRST_DOWNLOADS, FIRST_INSTALLS] {
            let (site, system, worker) = first_updates(how, at).await;
            let ann = site.setup.ann().await;
            let path = format!("/api/systems/{}", system.0);
            let shown = ann.get(&path).await.json();
            let first = &shown["doing"]["first_updates"];
            assert!(first["step"].is_string(), "{how:?}: {shown}");
            let all = site.admin.get("/api/admin/systems").await.json();
            assert_eq!(all[0]["first_updates"], true, "{how:?}");
            let delete = async |body| ann.send(Method::DELETE, &path, Some(body)).await;
            let refused = delete(json!({ "name": "box" })).await;
            assert_eq!(refused.status, StatusCode::CONFLICT);
            let text = refused.text();
            assert!(text.contains("its first updates"), "{text}");
            assert!(text.contains("even_if_updating"), "{text}");
            assert!(is_waiting(&site, system).await);
            let reply = delete(json!({ "name": "box", "even_if_updating": true })).await;
            assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
            assert_eq!(ended(site.pool(), system).await, done());
            worker.stop().await;
            assert_deleted(&site, system, &format!("{how:?} {at:?}")).await;
            for table in ["system_updates", "leftovers", "credentials"] {
                let count = format!("SELECT count(*) FROM {table}");
                let count = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count));
                assert_eq!(count.fetch_one(site.pool()).await.unwrap(), 0, "{table}");
            }
            site.finish().await;
        }
    }
}

/// Or they would think that all is in place.
#[tokio::test]
async fn the_owner_learns_that_the_set_up_was_left_out() {
    for how in NEW {
        for (at, script) in [
            (FIRST_DOWNLOADS, Some("true")),
            (FIRST_INSTALLS, Some("true")),
            (FIRST_INSTALLS, None),
        ] {
            let (site, system, worker) = first_updates(how, at).await;
            let ann = site.setup.ann().await;
            let path = format!("/api/systems/{}", system.0);
            let last = async || ann.get(&path).await.json()["setup"]["last"].clone();
            // What was so of the machine before the rebuild says nothing about this one.
            assert_eq!(last().await, Value::Null, "{how:?} {at:?}");
            let given = sqlx::query("UPDATE systems SET setup_script = $1").bind(script);
            given.execute(site.pool()).await.unwrap();
            let body = json!({ "even_if_updating": true });
            let reply = admin_asks(&site, Method::POST, system, Some(body)).await;
            assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
            assert_eq!(ended(site.pool(), system).await, done());
            worker.stop().await;
            let told = last().await;
            if script.is_none() {
                // Nothing was left out.
                assert_eq!(told, Value::Null, "{how:?} {at:?}");
                site.finish().await;
                continue;
            }
            assert_eq!(told["terminal"], Value::Null, "{how:?} {at:?}");
            let why = told["problem"].as_str().unwrap();
            assert!(why.contains("was stopped"), "{why}");
            // It does not run by itself, and can be run.
            common::updates::at_start(&site, false).await;
            site.setup.fake.tmux().kit.waits(0);
            assert_eq!(does(&site, Does::Start, system).await, done());
            until(|| site.state().hub.is_connected(system)).await;
            assert_eq!(last().await, told);
            let version = ann.get(&format!("{path}/setup")).await.json()["version"].clone();
            let run_it = format!("{path}/setup/run");
            let body = Some(json!({ "version": version }));
            let reply = ann.send(Method::POST, &run_it, body).await;
            assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
            assert_eq!(
                common::snapshots::to_the_end(&site, system).await,
                done(),
                "{how:?} {at:?}"
            );
            assert!(last().await["terminal"].is_string(), "{how:?} {at:?}");
            site.finish().await;
        }
    }
}

#[tokio::test]
async fn an_admin_stops_a_new_or_rebuilt_system_during_its_first_updates() {
    for how in NEW {
        let (site, system, worker) = first_updates(how, FIRST_INSTALLS).await;
        // Its owner waits, as with any update.
        let path = format!("/api/systems/{}/stop", system.0);
        let hers = site.setup.ann().await.send(Method::POST, &path, None).await;
        assert_eq!(hers.status, StatusCode::CONFLICT);
        assert!(hers.text().contains("its first updates"), "{}", hers.text());
        let refused = admin_asks(&site, Method::POST, system, None).await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
        let text = refused.text();
        assert!(text.contains("may not start again"), "{text}");
        let body = json!({ "even_if_updating": true });
        let reply = admin_asks(&site, Method::POST, system, Some(body)).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        assert_eq!(ended(site.pool(), system).await, done());
        worker.stop().await;
        assert!(!site.proxmox.is_running(FIRST));
        assert_eq!(known(&site, system).await.failure, Some(Failure::Stopped));
        // It is the owner's as any other that was stopped.
        assert_eq!(does(&site, Does::Start, system).await, done());
        assert_eq!(does(&site, Does::Stop, system).await, done());
        assert_eq!(does(&site, Does::Delete, system).await, done());
        assert_deleted(&site, system, "it was stopped").await;
        site.finish().await;
    }
}
