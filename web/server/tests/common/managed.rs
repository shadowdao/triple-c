//! What is done with a system once it is there: started, stopped and deleted.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::systems::SystemId;

use super::creation::Site;
use super::jobs::{ended, expire_leases, HOUR};
use super::machine::soon;
use super::proxmox::{How, FIRST};
use super::{cases, Client, Reply};
use cases::At;

/// What an owner does with a system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does {
    Start,
    Stop,
    Delete,
}

impl Does {
    /// Asks for it. The system's name must be `box`.
    pub async fn ask(self, client: &Client, system: SystemId) -> Reply {
        let path = format!("/api/systems/{}", system.0);
        match self {
            Does::Start => post(client, &format!("{path}/start")).await,
            Does::Stop => post(client, &format!("{path}/stop")).await,
            Does::Delete => delete(client, &path, "box").await,
        }
    }
}

pub async fn post(client: &Client, path: &str) -> Reply {
    client.send(Method::POST, path, None).await
}

pub async fn delete(client: &Client, path: &str, name: &str) -> Reply {
    let body = json!({ "name": name });
    client.send(Method::DELETE, path, Some(body)).await
}

/// Ann asks for it, and nobody has begun it.
pub async fn asks(site: &Site, does: Does, system: SystemId) {
    let reply = does.ask(&site.setup.ann().await, system).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
}

/// Ann asks for it, and it is tried to the end.
pub async fn does(site: &Site, does: Does, system: SystemId) -> (String, Option<String>) {
    asks(site, does, system).await;
    let worker = site.worker();
    let ended = ended(site.pool(), system).await;
    worker.stop().await;
    ended
}

pub fn done() -> (String, Option<String>) {
    ("done".into(), None)
}

/// Waits until the system is shown in this state.
pub async fn until_shown(site: &Site, system: SystemId, state: &str) -> Value {
    soon(async {
        loop {
            let shown = site.shown(system).await;
            if shown["state"] == state {
                return shown;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

pub async fn is_there(site: &Site, system: SystemId) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM systems WHERE id = $1)")
        .bind(system)
        .fetch_one(site.pool())
        .await
        .unwrap()
}

/// Nothing is left of the system, at Proxmox or here.
pub async fn assert_deleted(site: &Site, system: SystemId, case: &str) {
    assert!(!is_there(site, system).await, "{case}");
    assert_eq!(cases::guests(site), [0; 0], "{case}");
    assert_eq!(site.volumes(), [""; 0], "{case}");
    assert!(!site.state().hub.is_connected(system), "{case}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM machines")
        .fetch_one(site.pool())
        .await
        .unwrap();
    assert_eq!(left, 0, "{case}");
}

/// The system is shut out, and its VM has all that it had.
pub async fn assert_kept(site: &Site, system: SystemId, volumes: &[String], case: &str) {
    assert!(is_there(site, system).await, "{case}");
    let row = site.row(system).await;
    assert_eq!(row.vmid.map(|vmid| vmid.get()), Some(FIRST), "{case}");
    assert!(row.failure.is_some(), "{case}");
    assert_eq!(site.volumes(), volumes, "{case}");
    assert_eq!(site.proxmox.destroyed(), [""; 0], "{case}");
    assert_eq!(site.good_credentials(system).await, 0, "{case}");
    assert_eq!(site.shown(system).await["state"], "failed", "{case}");
}

/// When the worker dies.
#[derive(Debug, Clone, Copy)]
pub enum Dies {
    /// The call is done, and nobody hears it.
    WithoutAnswer,
    /// The call was never made.
    Before,
    /// The answer comes, and there is no time to do much with it.
    WithAnswer,
}

pub const DEATHS: [Dies; 3] = [Dies::WithoutAnswer, Dies::Before, Dies::WithAnswer];

/// Runs the last job until the worker is killed at its `call`-th call, or to
/// the end.
pub async fn die(site: &Site, system: SystemId, before: usize, call: At, dies: Dies) {
    match dies {
        Dies::WithoutAnswer => call.when(site, before, |p, n| p.fail(n, How::Late(HOUR))),
        Dies::Before => call.when(site, before, |p, n| {
            p.fail(n, How::Away(Duration::from_millis(1)))
        }),
        Dies::WithAnswer => {}
    }
    let worker = site.worker();
    soon(async {
        while call.number(site, before).is_none() && is_waiting(site, system).await {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    worker.kill().await;
    expire_leases(site.pool()).await;
}

pub async fn is_waiting(site: &Site, system: SystemId) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE system_id = $1 AND state = 'waiting')",
    )
    .bind(system)
    .fetch_one(site.pool())
    .await
    .unwrap()
}

/// The calls of it that change something.
pub fn changes_of(what: Does) -> &'static [&'static str] {
    match what {
        Does::Start => &["POST nodes/node1/qemu/n/status/start"],
        Does::Stop => &["POST nodes/node1/qemu/n/status/shutdown"],
        Does::Delete => &[
            "POST nodes/node1/qemu/n/status/stop",
            "POST nodes/node1/qemu/n/config protection=0",
            "DELETE nodes/node1/qemu/n",
        ],
    }
}

/// A system for which Ann has asked for this, and how many calls there were.
pub async fn asked(what: Does) -> (Site, SystemId, usize) {
    let site = cases::site().await;
    let system = site.created("box").await;
    if what == Does::Start {
        assert_eq!(does(&site, Does::Stop, system).await, done());
    }
    asks(&site, what, system).await;
    let before = site.proxmox.calls().len();
    (site, system, before)
}

/// The calls that it makes.
pub async fn calls(what: Does) -> Vec<At> {
    let (site, system, before) = asked(what).await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, done());
    worker.stop().await;
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    At::all(calls, changes_of(what))
}

/// It ends well, in spite of all.
pub async fn assert_done(site: &Site, what: Does, system: SystemId, case: &str) {
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "done", "{case}: {error:?}");
    if what == Does::Delete {
        return assert_deleted(site, system, case).await;
    }
    let row = site.row(system).await;
    let is_on = what == Does::Start;
    assert_eq!(site.proxmox.is_running(FIRST), is_on, "{case}");
    let expected = match is_on {
        true => (Wanted::Running, Some(Power::Running)),
        false => (Wanted::Stopped, Some(Power::Stopped)),
    };
    assert_eq!((row.wanted, row.power), expected, "{case}");
    assert_eq!(site.volumes().len(), 3, "{case}");
    assert_eq!(site.proxmox.destroyed(), [""; 0], "{case}");
    assert_eq!(site.good_credentials(system).await, 1, "{case}");
    if is_on {
        until_shown(site, system, "running").await;
    }
}

/// Why the system's last job waits or has failed.
pub async fn reason(site: &Site, system: SystemId) -> Option<String> {
    sqlx::query_scalar(
        "SELECT error FROM jobs WHERE system_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(system)
    .fetch_one(site.pool())
    .await
    .unwrap()
}

/// Waits until the last try of the system's job has failed, at this step.
pub async fn until_it_waits(site: &Site, system: SystemId, step: &str) -> String {
    soon(async {
        loop {
            if site.place(system).await.0 == step {
                if let Some(reason) = reason(site, system).await {
                    return reason;
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
}
