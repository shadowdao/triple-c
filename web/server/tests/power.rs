//! Systems are stopped and started, by their owners.

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::json;
use triple_c_web::jobs::{self, JobKind};
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::reconcile;

mod common;

use common::creation::Site;
use common::enrol::{add_system, enrol, with_credential};
use common::jobs::{actor, age, ended, HOUR};
use common::machine::{soon, stand_in, until, Machine};
use common::managed::*;
use common::ports::{add_used_port, count};
use common::proxmox::{How, FIRST, POOL};
use common::{add_user, process_id, wait_for_blocked};

#[tokio::test]
async fn stop_and_start_keep_the_terminal_route_working() {
    let mut site = Site::new().await;
    let system = site.created("box").await;
    site.setup.system = system;
    let volumes = site.volumes();
    let terminal = site.setup.terminal().await;
    let mut browser = site.setup.attached(terminal).await;
    add_used_port(site.pool(), site.setup.ann, system).await;

    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert!(!site.proxmox.is_running(FIRST));
    // It keeps its address, and nobody is let in there any more.
    assert_eq!(count(site.pool(), system).await, (1, 0, 0));
    assert_eq!(browser.closed().await, 4503);
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Stopped, Some(Power::Stopped))
    );
    let shown = site.shown(system).await;
    assert_eq!(
        (&shown["state"], &shown["error"]),
        (&json!("stopped"), &json!(null))
    );
    assert_eq!(shown["connected"], false);
    let address = row.address;

    assert_eq!(does(&site, Does::Start, system).await, done());
    assert!(site.proxmox.is_running(FIRST));
    until_shown(&site, system, "running").await;
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Running, Some(Power::Running))
    );
    assert_eq!(row.address, address);
    assert_eq!(site.volumes(), volumes);
    // The same terminal, over the machine's new connection.
    let mut browser = site.setup.attached(terminal).await;
    browser.types("again").await;
    browser.shows("again").await;

    let entries: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM activity WHERE action IN ('stop_system', 'start_system')
             AND target_id = $1 AND actor_label = 'ann@example.com' ORDER BY id",
    )
    .bind(system)
    .fetch_all(site.pool())
    .await
    .unwrap();
    assert_eq!(entries, ["stop_system", "start_system"]);
    site.finish().await;
}

#[tokio::test]
async fn a_vm_that_does_not_shut_down_is_stopped() {
    let site = Site::with(|_| {}, |timing| timing.shutdown = Duration::from_secs(1)).await;
    let system = site.created("box").await;
    site.proxmox.ignore_shutdown(true);
    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert!(!site.proxmox.is_running(FIRST));
    let changes = site.proxmox.changes();
    let shutdown = changes
        .iter()
        .position(|call| call.contains("/status/shutdown"));
    let stop = changes
        .iter()
        .position(|call| call.contains("/status/stop"));
    assert!(shutdown.unwrap() < stop.unwrap(), "{changes:#?}");
    site.finish().await;
}

#[tokio::test]
async fn a_vm_that_shuts_down_keeps_its_plug() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let changes = site.proxmox.changes();
    assert!(!changes.iter().any(|call| call.contains("/status/stop")));
    site.finish().await;
}

#[tokio::test]
async fn what_is_so_already_is_not_done_again() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let before = site.proxmox.changes().len();
    assert_eq!(does(&site, Does::Start, system).await, done());
    assert_eq!(site.proxmox.changes().len(), before);
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let before = site.proxmox.changes().len();
    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert_eq!(site.proxmox.changes().len(), before);
    site.finish().await;
}

#[tokio::test]
async fn a_system_without_a_machine_is_neither_started_nor_stopped() {
    let site = Site::new().await;
    let ann = site.setup.ann().await;
    let system = add_system(site.pool(), site.setup.ann, "box").await;
    for does in [Does::Start, Does::Stop] {
        let reply = does.ask(&ann, system).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{does:?}");
    }
    site.finish().await;
}

#[tokio::test]
async fn one_thing_at_a_time() {
    let site = Site::new().await;
    let system = site.created("box").await;
    asks(&site, Does::Stop, system).await;
    let ann = site.setup.ann().await;
    for does in [Does::Start, Does::Stop, Does::Delete] {
        let reply = does.ask(&ann, system).await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{does:?}");
    }
    // A deletion that was refused shut nobody out.
    assert_eq!(site.good_credentials(system).await, 1);
    assert_eq!(site.row(system).await.wanted, Wanted::Running);
    site.finish().await;
}

#[tokio::test]
async fn a_start_needs_room_and_a_running_system_needs_none() {
    let site = Site::with(|platform| platform["max_running_cores"] = json!(2), |_| {}).await;
    let first = site.created("box").await;
    // It has its room already.
    assert_eq!(does(&site, Does::Start, first).await, done());
    assert_eq!(does(&site, Does::Stop, first).await, done());
    let second = site.created("other").await;
    let reply = Does::Start.ask(&site.setup.ann().await, first).await;
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    assert_eq!(site.row(first).await.wanted, Wanted::Stopped);
    assert_eq!(does(&site, Does::Stop, second).await, done());
    assert_eq!(does(&site, Does::Start, first).await, done());
    site.finish().await;
}

#[tokio::test]
async fn a_start_that_fails_gives_its_room_back() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let next = site.proxmox.calls().len() + 1;
    site.proxmox.fail_from(next, How::FailTask);
    let (state, error) = does(&site, Does::Start, system).await;
    assert_eq!(state, "failed", "{error:?}");
    // Asked for, and not so.
    assert_eq!(site.row(system).await.wanted, Wanted::Running);
    site.proxmox.recover();
    reconcile::once(site.state()).await;
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Stopped, Some(Power::Stopped))
    );
    assert_eq!(row.failure, None);
    assert_eq!(does(&site, Does::Start, system).await, done());
    site.finish().await;
}

/// The VM is out of sight, so nothing else would ever say that it is off.
#[tokio::test]
async fn a_start_that_never_reached_proxmox_holds_no_room() {
    let site = Site::with(|platform| platform["max_running_cores"] = json!(2), |_| {}).await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    site.proxmox.move_to_pool(FIRST, None);
    assert_eq!(does(&site, Does::Start, system).await.0, "failed");
    let row = site.row(system).await;
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Stopped, Some(Power::Stopped))
    );
    let other = site.created("other").await;
    // One that runs keeps its room.
    site.proxmox.move_to_pool(FIRST + 1, None);
    assert_eq!(does(&site, Does::Start, other).await.0, "failed");
    assert_eq!(site.row(other).await.wanted, Wanted::Running);
    site.proxmox.move_to_pool(FIRST + 1, Some(POOL));
    site.finish().await;
}

/// A look at the platform saves just now that it runs after all.
#[tokio::test]
async fn a_start_that_failed_does_not_undo_what_was_just_seen() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    site.proxmox.move_to_pool(FIRST, None);
    asks(&site, Does::Start, system).await;
    let mut tx = site.pool().begin().await.unwrap();
    triple_c_web::systems::lock(&mut tx, system).await.unwrap();
    sqlx::query("UPDATE machines SET power = 'running', wanted = 'running'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let holder = process_id(&mut tx).await;
    let worker = site.worker();
    wait_for_blocked(site.pool(), holder, 1).await;
    tx.commit().await.unwrap();
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert_eq!(site.row(system).await.wanted, Wanted::Running);
    site.finish().await;
}

/// The VM may run by now, though nobody heard so.
#[tokio::test]
async fn a_start_without_an_answer_keeps_its_room() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    asks(&site, Does::Start, system).await;
    site.proxmox.on_first(
        |call| call.contains("/status/start"),
        |proxmox, call| proxmox.fail_from(call, How::LoseAnswer),
    );
    let worker = site.worker();
    until_it_waits(&site, system, "start").await;
    age(site.pool(), system, HOUR).await;
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert_eq!(site.row(system).await.wanted, Wanted::Running);
    assert!(site.proxmox.is_running(FIRST));
    site.finish().await;
}

#[tokio::test]
async fn starts_and_stops_are_not_tried_for_ever() {
    for what in [Does::Stop, Does::Start] {
        let site = Site::new().await;
        let system = site.created("box").await;
        asks(&site, what, system).await;
        let next = site.proxmox.calls().len() + 1;
        site.proxmox.fail_from(next, How::Refuse(595));
        let worker = site.worker();
        soon(async {
            while reason(&site, system).await.is_none() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        assert!(is_waiting(&site, system).await, "{what:?}");
        age(site.pool(), system, HOUR).await;
        let (state, error) = ended(site.pool(), system).await;
        assert_eq!(state, "failed", "{what:?}");
        assert!(error.unwrap().contains("took too long"), "{what:?}");
        worker.stop().await;
        site.finish().await;
    }
}

/// Such as one whose plug was pulled: its connection seems to live on.
#[tokio::test]
async fn a_stopped_system_is_disconnected() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    // A machine that does not go off with the VM.
    let revoke = "UPDATE credentials SET state = 'revoked'";
    sqlx::query(revoke).execute(site.pool()).await.unwrap();
    let (credential, ..) = enrol(site.pool(), system).await;
    let authorization = with_credential(&credential);
    let agent = stand_in("stays");
    let mut machine = Machine::connect(site.setup.address, &authorization, agent).await;
    until(|| site.state().hub.is_connected(system)).await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    soon(machine.closed()).await;
    assert!(!site.state().hub.is_connected(system));
    site.finish().await;
}

#[tokio::test]
async fn power_since_says_when_the_power_changed() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let since = site.row(system).await.power_since;
    assert!(since.is_some());
    assert_eq!(does(&site, Does::Start, system).await, done());
    assert_eq!(site.row(system).await.power_since, since);
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let stopped = site.row(system).await.power_since;
    assert!(stopped > since);
    assert_eq!(does(&site, Does::Stop, system).await, done());
    assert_eq!(site.row(system).await.power_since, stopped);
    site.finish().await;
}

/// Not only within its minute.
#[tokio::test]
async fn a_start_that_failed_has_the_platform_looked_at() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let state = site.state().clone();
    let run = tokio::spawn(reconcile::run(state.clone(), state.stopping.clone()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let next = site.proxmox.calls().len() + 1;
    site.proxmox.fail_from(next, How::FailTask);
    assert_eq!(does(&site, Does::Start, system).await.0, "failed");
    site.proxmox.recover();
    soon(async {
        while site.row(system).await.wanted != Wanted::Stopped {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    state.stopping.cancel();
    soon(run).await.unwrap();
    site.finish().await;
}

/// The platform's row, so that nobody else takes the last room, and the
/// system's, so that what is read of it stays so.
#[tokio::test]
async fn a_start_waits_for_whoever_changes_the_platform_or_the_system() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let ann = site.setup.ann().await;
    for row in [
        "SELECT 1 FROM platforms FOR UPDATE",
        "SELECT 1 FROM systems FOR UPDATE",
    ] {
        let mut tx = site.pool().begin().await.unwrap();
        sqlx::query(row).execute(&mut *tx).await.unwrap();
        let holder = process_id(&mut tx).await;
        let start = Does::Start.ask(&ann, system);
        let release = async {
            wait_for_blocked(site.pool(), holder, 1).await;
            // What it was told before does not count.
            sqlx::query("UPDATE machines SET failure = 'since then'")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        let (reply, ()) = tokio::join!(start, release);
        assert_eq!(reply.status, StatusCode::CONFLICT, "{row}");
        sqlx::query("UPDATE machines SET failure = NULL")
            .execute(site.pool())
            .await
            .unwrap();
    }
    site.finish().await;
}

/// A start makes what is pending, so it is not done with a disk that is not
/// the one it should be.
#[tokio::test]
async fn a_machine_with_another_disk_is_not_started() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    let slot = format!("local-zfs:vm-{FIRST}-disk-9,size=1G");
    site.proxmox.set(FIRST, "scsi2", &slot);
    let (state, error) = does(&site, Does::Start, system).await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("its disks are not those"));
    assert!(!site.proxmox.is_running(FIRST));
    site.finish().await;
}

#[tokio::test]
async fn a_foreign_vm_is_neither_started_nor_stopped() {
    let site = Site::new().await;
    let system = site.created("box").await;
    site.proxmox.set(FIRST, "tags", "something-else");
    let before = site.proxmox.changes().len();
    asks(&site, Does::Stop, system).await;
    age(site.pool(), system, HOUR).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert!(site.proxmox.is_running(FIRST));
    assert_eq!(site.proxmox.changes().len(), before);
    site.finish().await;
}

/// Everything at the same time, over and over: no deadlock, never more than
/// the platform may run.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn all_at_once_never_locks_up_or_runs_too_much() {
    let site = Site::with(|platform| platform["max_running_cores"] = json!(6), |_| {}).await;
    // Each has one, since nobody may change more than so much in a minute.
    let mut systems = Vec::new();
    for name in ["one", "two", "three"] {
        let owner = add_user(site.pool(), name, false, &[]).await;
        let owner = site.setup.client(owner).await;
        let system = site.create_as(&owner, name).await;
        systems.push((owner, system, name));
    }
    let ann = site.setup.ann().await;
    let worker = site.worker();
    for (_, system, _) in &systems {
        assert_eq!(ended(site.pool(), *system).await, done());
    }
    let is_over = std::sync::atomic::AtomicBool::new(false);
    let watch = async {
        while !is_over.load(std::sync::atomic::Ordering::SeqCst) {
            let running: i64 = sqlx::query_scalar(
                "SELECT coalesce(sum(cores), 0) FROM machines WHERE wanted = 'running'",
            )
            .fetch_one(site.pool())
            .await
            .unwrap();
            assert!(running <= 6, "{running} cores");
            let guests = site.proxmox.guests();
            let on = guests.iter().filter(|vmid| site.proxmox.is_running(**vmid));
            assert!(on.count() <= 3);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    let work = async {
        for round in 0..12 {
            let name = format!("new-{round}");
            let asked = async {
                let reply = site.ask(&ann, &name).await;
                let status = reply.status;
                assert!(
                    [202, 409].contains(&status.as_u16()),
                    "{status}: {}",
                    reply.text()
                );
            };
            let others = systems.iter().map(|(owner, system, name)| async move {
                let path = format!("/api/systems/{}", system.0);
                let (start, stop) = (format!("{path}/start"), format!("{path}/stop"));
                let gone = async {
                    match round {
                        9 => Some(delete(owner, &path, name).await),
                        _ => None,
                    }
                };
                let (start, stop, gone) =
                    tokio::join!(post(owner, &start), post(owner, &stop), gone);
                for reply in [Some(start), Some(stop), gone].into_iter().flatten() {
                    let status = reply.status.as_u16();
                    assert!(
                        [202, 404, 409].contains(&status),
                        "{status}: {}",
                        reply.text()
                    );
                }
            });
            tokio::join!(
                asked,
                futures_util::future::join_all(others),
                reconcile::once(site.state()),
            );
        }
        is_over.store(true, std::sync::atomic::Ordering::SeqCst);
    };
    soon(async { tokio::join!(watch, work) }).await;
    // Every job comes to its end.
    soon(async {
        loop {
            let waiting: i64 =
                sqlx::query_scalar("SELECT count(*) FROM jobs WHERE state = 'waiting'")
                    .fetch_one(site.pool())
                    .await
                    .unwrap();
            if waiting == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    worker.stop().await;
    let failed: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT kind, error FROM jobs WHERE state = 'failed'")
            .fetch_all(site.pool())
            .await
            .unwrap();
    assert_eq!(failed, []);
    site.finish().await;
}

/// Nobody can ask for that, since a system that was never ready is not started.
#[tokio::test]
async fn what_a_failed_creation_left_is_never_started() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    sqlx::query("UPDATE machines SET data_ready = false, failure = 'a reason'")
        .execute(site.pool())
        .await
        .unwrap();
    let reply = Does::Start.ask(&site.setup.ann().await, system).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let mut tx = site.pool().begin().await.unwrap();
    jobs::enqueue(&mut tx, system, JobKind::Start, json!({}), actor())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    assert!(!site.proxmox.is_running(FIRST));
    // But it can be turned off.
    site.proxmox.power_off(FIRST);
    until(|| !site.proxmox.is_running(FIRST)).await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    site.finish().await;
}

#[tokio::test]
async fn a_vm_that_turns_off_each_time_is_not_started_for_ever() {
    let site = Site::new().await;
    let system = site.created("box").await;
    assert_eq!(does(&site, Does::Stop, system).await, done());
    site.proxmox
        .on_start(|started| async move { started.proxmox.power_off(started.vmid) });
    // The VM needs a moment to turn itself off.
    let (state, error) = soon(async {
        loop {
            let last = does(&site, Does::Start, system).await;
            if last.0 == "failed" {
                return last;
            }
            until(|| !site.proxmox.is_running(FIRST)).await;
        }
    })
    .await;
    assert_eq!(state, "failed");
    assert!(error.unwrap().contains("turned off again"));
    site.finish().await;
}
