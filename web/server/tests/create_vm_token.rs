//! Creations whose VM gets a second token while it enrols with the first, or
//! after that. The real connector keeps its credential and is refused with the
//! second token; one that has lost its credential enrols once more.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use triple_c_web::systems::{self, SystemId};

mod common;

use common::cases::{ended_already, kind, FORWARD};
use common::creation::{Inside, Site, ENROL_FILE};
use common::enrol::{authenticate, new_credential, new_token, with_token};
use common::jobs::ended;
use common::machine::{soon, until};
use common::proxmox::FIRST;

/// Waits until so many of the system's credentials are good.
async fn enrolled(site: &Site, system: SystemId, many: i64) {
    soon(async {
        while sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credentials WHERE system_id = $1 AND state <> 'revoked'",
        )
        .bind(system)
        .fetch_one(site.pool())
        .await
        .unwrap()
            < many
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

/// The VM gets another token, as if it had been on its way for long.
async fn send_token(site: &Site, system: SystemId) -> String {
    let token = new_token(site.pool(), system).await;
    let file = site.proxmox.file(FIRST, ENROL_FILE).unwrap();
    let mut file: Value = serde_json::from_str(&file).unwrap();
    file["token"] = token.clone().into();
    site.proxmox.put_file(FIRST, ENROL_FILE, &file.to_string());
    token
}

/// A system whose VM has enrolled and is connected, while its workspace is not
/// up yet.
async fn at_verify(forgets: bool) -> (Site, SystemId) {
    let site = Site::new().await;
    site.inside.lock().unwrap().forgets = forgets;
    site.setup.fake.tmux().read_only = true;
    let system = site.create("box").await;
    (site, system)
}

async fn verifies(site: &Site, system: SystemId) {
    soon(async {
        while site.place(system).await.0 != "verify" {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

/// Waits until a query like this waits for a lock that `holder` has.
async fn waits_for(site: &Site, holder: i32, query: &str) {
    soon(async {
        let waiting = "SELECT count(*) FROM pg_stat_activity
             WHERE wait_event_type = 'Lock' AND query LIKE $1
                 AND $2 = ANY(pg_blocking_pids(pid))";
        while sqlx::query_scalar::<_, i64>(waiting)
            .bind(query)
            .bind(holder)
            .fetch_one(site.pool())
            .await
            .unwrap()
            == 0
        {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}

fn files(inside: &Arc<Mutex<Inside>>) -> usize {
    inside.lock().unwrap().files.len()
}

/// The machine enrols after the job saw that it had not, and before it gets the
/// next token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_token_that_comes_while_the_vm_enrols_does_no_harm() {
    for forgets in [true, false] {
        let site = Site::with(|_| {}, |t| t.token = Duration::from_millis(300)).await;
        {
            let mut inside = site.inside.lock().unwrap();
            (inside.waits, inside.forgets) = (true, forgets);
        }
        // Between those two is only the proof that the VM is ours: it is held
        // until the VM has enrolled.
        let (inside, hub) = (site.inside.clone(), site.state().hub.clone());
        let system = site.create("box").await;
        site.proxmox.on_first(
            |call| kind(call) == FORWARD[10],
            move |proxmox, _| {
                proxmox.on_first(
                    |call| call.starts_with("GET"),
                    move |_, _| {
                        tokio::task::block_in_place(|| {
                            inside.lock().unwrap().waits = false;
                            for _ in 0..10_000 {
                                if hub.is_connected(system) {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(1));
                            }
                            panic!("the VM did not enrol");
                        })
                    },
                );
            },
        );
        let worker = site.worker();
        let ended = ended(site.pool(), system).await;
        assert_eq!(ended, ("done".into(), None), "{forgets}");

        worker.stop().await;
        until(|| files(&site.inside) == 2).await;
        until(|| site.state().hub.is_connected(system)).await;
        site.assert_whole(system, FIRST, "").await;
        site.finish().await;
    }
}

#[tokio::test]
async fn a_token_that_comes_while_the_workspace_starts_does_no_harm() {
    for forgets in [true, false] {
        let (site, system) = at_verify(forgets).await;
        let worker = site.worker();
        verifies(&site, system).await;
        let token = send_token(&site, system).await;
        match forgets {
            true => enrolled(&site, system, 2).await,
            false => until(|| files(&site.inside) == 2).await,
        }
        site.setup.fake.tmux().read_only = false;

        let ended = ended(site.pool(), system).await;
        assert_eq!(ended, ("done".into(), None), "{forgets}");

        worker.stop().await;
        until(|| site.state().hub.is_connected(system)).await;
        site.assert_whole(system, FIRST, "").await;
        // Used or not, nobody else gets in with it.
        let other = with_token(&token, &new_credential());
        assert_eq!(authenticate(site.pool(), &other).await, None);
        site.finish().await;
    }
}

/// It was found well with the credential before.
#[tokio::test]
async fn a_vm_that_enrols_again_at_the_last_moment_is_looked_at_again() {
    let (site, system) = at_verify(true).await;
    let worker = site.worker();
    verifies(&site, system).await;
    // What was found cannot be saved yet.
    let mut held = site.pool().begin().await.unwrap();
    let lock = "SELECT pg_backend_pid() FROM platforms FOR UPDATE";
    let holder: i32 = sqlx::query_scalar(lock)
        .fetch_one(&mut *held)
        .await
        .unwrap();
    site.setup.fake.tmux().read_only = false;
    waits_for(&site, holder, "UPDATE platforms%").await;
    site.setup.fake.tmux().read_only = true;
    send_token(&site, system).await;
    enrolled(&site, system, 2).await;
    held.commit().await.unwrap();

    // The new one is not well yet.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(ended_already(&site, system).await, None);
    assert!(!site.row(system).await.data_ready);
    site.setup.fake.tmux().read_only = false;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

/// The enrolment is not committed yet when the first machine was found well.
#[tokio::test]
async fn an_enrolment_under_way_is_waited_for() {
    let (site, system) = at_verify(true).await;
    let worker = site.worker();
    verifies(&site, system).await;
    enrolled(&site, system, 1).await;
    let mut enrolling = site.pool().begin().await.unwrap();
    systems::lock(&mut enrolling, system).await.unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *enrolling)
        .await
        .unwrap();
    site.setup.fake.tmux().read_only = false;
    waits_for(&site, holder, "SELECT 1 FROM systems%FOR UPDATE").await;
    let new = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id, system_id, hash, state)
         VALUES ($1, $2, sha256($3), 'pending')",
    )
    .bind(new)
    .bind(system)
    .bind(new.as_bytes().as_slice())
    .execute(&mut *enrolling)
    .await
    .unwrap();
    enrolling.commit().await.unwrap();

    // Its machine is not connected yet.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(ended_already(&site, system).await, None);
    let newest = systems::enrolled(site.pool(), system, None).await.unwrap();
    assert_eq!(newest.unwrap().0 .0, new);
    sqlx::query("UPDATE credentials SET state = 'revoked' WHERE id = $1")
        .bind(new)
        .execute(site.pool())
        .await
        .unwrap();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

#[tokio::test]
async fn a_vm_whose_new_connection_ends_may_come_back() {
    let (site, system) = at_verify(true).await;
    let worker = site.worker();
    verifies(&site, system).await;
    send_token(&site, system).await;
    enrolled(&site, system, 2).await;
    let hub = &site.state().hub;
    until(|| hub.pending_agent(system).is_ok()).await;
    hub.disconnect_system(system);
    assert!(hub.pending_agent(system).is_err());
    site.setup.fake.tmux().read_only = false;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

/// As when whoever made the credential the active one did not get to telling
/// the hub.
#[tokio::test]
async fn a_hub_that_was_not_told_is_put_right() {
    let (site, system) = at_verify(true).await;
    let worker = site.worker();
    verifies(&site, system).await;
    send_token(&site, system).await;
    enrolled(&site, system, 2).await;
    let hub = &site.state().hub;
    until(|| hub.pending_agent(system).is_ok()).await;
    let newest = systems::enrolled(site.pool(), system, None).await.unwrap();
    let mut tx = site.pool().begin().await.unwrap();
    assert!(systems::activate(&mut tx, newest.unwrap().0).await.unwrap());
    tx.commit().await.unwrap();
    assert!(!hub.is_connected(system));
    site.setup.fake.tmux().read_only = false;
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
    site.assert_whole(system, FIRST, "").await;
    site.finish().await;
}

/// The guest agent wrote the file, but the VM looks at it only when all is done.
#[tokio::test]
async fn a_token_that_is_read_too_late_is_good_for_nothing() {
    for forgets in [true, false] {
        let (site, system) = at_verify(forgets).await;
        let worker = site.worker();
        verifies(&site, system).await;
        site.inside.lock().unwrap().waits = true;
        send_token(&site, system).await;
        site.setup.fake.tmux().read_only = false;
        assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
        worker.stop().await;
        assert_eq!(site.good_credentials(system).await, 1, "{forgets}");

        until(|| files(&site.inside) == 2).await;
        let hub = &site.state().hub;
        let before = systems::enrolled(site.pool(), system, None).await.unwrap();
        let refused = site.state().refused_connections.load(Ordering::Relaxed);
        site.inside.lock().unwrap().waits = false;
        until(|| site.state().refused_connections.load(Ordering::Relaxed) > refused).await;
        until(|| hub.is_connected(system)).await;
        let after = systems::enrolled(site.pool(), system, None).await.unwrap();
        assert_eq!(before, after, "{forgets}");
        site.assert_whole(system, FIRST, "").await;
        site.finish().await;
    }
}
