//! A system in use that is to be rebuilt, and what must be so afterwards: it has
//! the new machine or the old one, and its data either way.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::Value;
use triple_c_web::machines::{MachineTiming, Power, Wanted};
use triple_c_web::systems::{self, CredentialId, SystemId};

use super::cases::{ended_already, guests, At};
use super::creation::{with_addresses, Site};
use super::jobs::{age, expire_leases, HOUR};
use super::machine::{soon, until};
use super::proxmox::{How, FIRST};
use super::Reply;

/// What the owner has on the data disk.
pub const WORK: &[u8] = b"the only copy of somebody's work";
/// The platform's image after the system was made.
pub const NEW_IMAGE: &str = "registry.example.com/workspace:2";

/// Every call that changes something while a machine is replaced.
pub const FORWARD: [&str; 8] = [
    "POST nodes/node1/qemu/n/status/shutdown",
    "POST nodes/node1/qemu/n/config scsi0=",
    "POST nodes/node1/qemu/n/status/start",
    "POST nodes/node1/qemu/n/agent/ping",
    "POST nodes/node1/qemu/n/agent/file-write",
    "POST nodes/node1/qemu/n/config protection=0",
    "POST nodes/node1/qemu/n/config delete=",
    "POST nodes/node1/qemu/n/config protection=1",
];

/// And while the old one is put back.
pub const BACK: [&str; 6] = [
    FORWARD[0], FORWARD[1], FORWARD[2], FORWARD[5], FORWARD[6], FORWARD[7],
];

/// The system before it was rebuilt.
pub struct Before {
    pub system: SystemId,
    pub os: String,
    pub data: String,
    pub image: String,
    /// `None` if the system was shut out.
    pub credential: Option<CredentialId>,
    /// How many calls there were.
    pub calls: usize,
}

impl Before {
    /// As the system is now.
    pub async fn of(site: &Site, system: SystemId) -> Before {
        let volume = |slot| site.proxmox.volume(FIRST, slot).unwrap();
        Before {
            system,
            os: volume("scsi0"),
            data: volume("scsi1"),
            image: site.row(system).await.image,
            credential: credential(site, system).await,
            calls: site.proxmox.calls().len(),
        }
    }
}

pub async fn credential(site: &Site, system: SystemId) -> Option<CredentialId> {
    let newest = systems::enrolled(site.pool(), system, None).await.unwrap();
    newest.map(|(credential, _)| credential)
}

/// The one that counts for the owner.
pub async fn active(site: &Site, system: SystemId) -> Option<CredentialId> {
    let query = "SELECT id FROM credentials WHERE system_id = $1 AND state = 'active'";
    sqlx::query_scalar(query)
        .bind(system)
        .fetch_optional(site.pool())
        .await
        .unwrap()
}

pub async fn set_image(site: &Site, image: &str) {
    sqlx::query("UPDATE platforms SET image = $1")
        .bind(image)
        .execute(site.pool())
        .await
        .unwrap();
}

/// Ann's system, with work on its disk. From now on nothing may happen to that,
/// which [`assert_kept`] looks at.
pub async fn in_use(timing: impl FnOnce(&mut MachineTiming)) -> (Site, SystemId) {
    let timing = |quick: &mut MachineTiming| {
        // For a Proxmox where it never works.
        quick.shutdown = Duration::from_secs(1);
        timing(quick);
    };
    let site = Site::with(with_addresses, timing).await;
    let system = site.created("box").await;
    let data = site.proxmox.volume(FIRST, "scsi1").unwrap();
    site.proxmox.write(&data, WORK);
    site.proxmox.keep(FIRST, "scsi1");
    set_image(&site, NEW_IMAGE).await;
    (site, system)
}

pub async fn ask(site: &Site, system: SystemId) -> Reply {
    let path = format!("/api/systems/{}/rebuild", system.0);
    site.setup.ann().await.send(Method::POST, &path, None).await
}

/// The rebuild is asked for, and not begun yet.
pub async fn asks(site: &Site, system: SystemId) -> Before {
    let before = Before::of(site, system).await;
    let reply = ask(site, system).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
    before
}

pub async fn asked() -> (Site, Before) {
    let (site, system) = in_use(|_| {}).await;
    let before = asks(&site, system).await;
    (site, before)
}

/// A rebuild that is at this step, and whose worker is dead. The workspace of the
/// new machine does not come up.
pub async fn at(step: &str) -> (Site, Before) {
    let (site, before) = asked().await;
    site.setup.fake.tmux().read_only = true;
    let worker = site.worker();
    reaches(&site, &before, step).await;
    worker.kill().await;
    expire_leases(site.pool()).await;
    (site, before)
}

/// A rebuild whose new machine is complete, and that is about to go back all the
/// same.
pub async fn about_to_go_back() -> (Site, Before) {
    let (site, mut before) = at("verify").await;
    age(site.pool(), before.system, HOUR).await;
    before.calls = site.proxmox.calls().len();
    (site, before)
}

pub async fn reaches(site: &Site, before: &Before, step: &str) {
    soon(async {
        while site.place(before.system).await.0 != step {
            assert_eq!(ended_already(site, before.system).await, None);
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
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

/// Runs the job until the worker is killed at this call, or to the end.
pub async fn die(site: &Site, before: &Before, call: At, dies: Dies) {
    match dies {
        Dies::WithoutAnswer => call.when(site, before.calls, |p, n| p.fail(n, How::Late(HOUR))),
        Dies::Before => call.when(site, before.calls, |p, n| {
            p.fail(n, How::Away(Duration::from_millis(1)))
        }),
        Dies::WithAnswer => {}
    }
    let worker = site.worker();
    soon(async {
        while call.number(site, before.calls).is_none()
            && ended_already(site, before.system).await.is_none()
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    worker.kill().await;
    expire_leases(site.pool()).await;
}

/// Each kind of change goes wrong in each of these ways, and each single call, of
/// which most are questions, in one of them in turn.
pub fn mixed<T: Copy>(calls: Vec<At>, ways: &[T]) -> Vec<(At, T)> {
    let of = |(number, call)| match call {
        At::First(_) => ways.iter().map(|way| (call, *way)).collect(),
        At::Call(_) => vec![(call, ways[number % ways.len()])],
    };
    calls
        .into_iter()
        .enumerate()
        .flat_map(of)
        .collect::<Vec<_>>()
}

/// The calls of the job, which must end like this.
async fn calls(site: Site, before: Before, end: &str, kinds: &[&'static str]) -> Vec<At> {
    let worker = site.worker();
    let ended = super::jobs::ended(site.pool(), before.system).await;
    assert_eq!(ended.0, end, "{:?}", ended.1);
    worker.stop().await;
    let calls = site.proxmox.calls().len() - before.calls;
    site.finish().await;
    let numbers = (1..=calls + 5).map(At::Call);
    numbers
        .chain(kinds.iter().map(|kind| At::First(kind)))
        .collect()
}

pub async fn forward() -> Vec<At> {
    let (site, before) = asked().await;
    calls(site, before, "done", &FORWARD).await
}

pub async fn back() -> Vec<At> {
    let (site, before) = about_to_go_back().await;
    calls(site, before, "failed", &BACK).await
}

/// The data disk was in its slot after every call and every part of a task, with
/// what was on it, and nothing was asked for that could touch it.
pub fn assert_kept(site: &Site, before: &Before, case: &str) {
    assert_eq!(site.proxmox.not_kept(), [""; 0], "{case}");
    let volume = site.proxmox.volume(FIRST, "scsi1");
    assert_eq!(volume.as_deref(), Some(&*before.data), "{case}");
    assert_eq!(
        site.proxmox.read(&before.data).as_deref(),
        Some(WORK),
        "{case}"
    );
    let calls = site.proxmox.calls();
    // The creation made it, and is over.
    let calls = calls.iter().skip(before.calls);
    for call in calls.filter(|call| !call.starts_with("GET ")) {
        assert!(!call.starts_with("DELETE "), "{case}: {call}");
        assert!(!call.contains("scsi1"), "{case}: {call}");
        assert!(!call.contains(&before.data), "{case}: {call}");
    }
    // The first file was the creation's.
    let inside = site.inside.lock().unwrap();
    for file in &inside.files[1..] {
        assert_eq!(file["data"]["new"], false, "{case}");
    }
}

/// One VM, which runs with two disks and nothing left over, and is connected with
/// its only credential.
async fn assert_complete(site: &Site, before: &Before, case: &str) {
    assert_kept(site, before, case);
    assert_eq!(guests(site), [FIRST], "{case}");
    let config = site.proxmox.config(FIRST);
    assert!(!config.keys().any(|k| k.starts_with("unused")), "{case}");
    assert!(site.proxmox.pending(FIRST).is_empty(), "{case}");
    assert_eq!(config["protection"], "1", "{case}");
    assert_eq!(site.volumes().len(), 3, "{case}: {:?}", site.volumes());
    let row = site.row(before.system).await;
    let os = site.proxmox.volume(FIRST, "scsi0");
    assert_eq!(row.os_volume.as_ref().map(|v| v.as_str()), os.as_deref());
    let data = row.data_volume.as_ref().map(|v| v.as_str());
    assert_eq!(data, Some(&*before.data), "{case}");
    assert!(row.data_ready && row.failure.is_none(), "{case}");
    assert_eq!(row.vmid.map(|vmid| vmid.get()), Some(FIRST), "{case}");
    assert_eq!(row.address.unwrap().to_string(), "192.0.2.10", "{case}");
    assert_eq!(row.wanted, Wanted::Running, "{case}");
    assert_eq!(row.power, Some(Power::Running), "{case}");
    assert!(site.proxmox.is_running(FIRST), "{case}");
}

pub async fn is_connected(site: &Site, before: &Before) {
    until(|| site.state().hub.is_connected(before.system)).await;
}

pub async fn assert_new(site: &Site, before: &Before, case: &str) {
    assert_complete(site, before, case).await;
    let row = site.row(before.system).await;
    assert_ne!(row.os_volume.unwrap().as_str(), before.os, "{case}");
    assert_eq!(row.image, NEW_IMAGE, "{case}");
    assert_eq!(site.proxmox.destroyed(), [&*before.os], "{case}");
    assert_eq!(site.good_credentials(before.system).await, 1, "{case}");
    let credential = credential(site, before.system).await;
    assert!(credential.is_some(), "{case}");
    assert_ne!(credential, before.credential, "{case}");
    is_connected(site, before).await;
}

/// The machine from before runs again, and nothing is left of the other.
pub async fn assert_old(site: &Site, before: &Before, case: &str) {
    assert_complete(site, before, case).await;
    let row = site.row(before.system).await;
    assert_eq!(row.os_volume.unwrap().as_str(), before.os, "{case}");
    assert_eq!(row.image, before.image, "{case}");
    let destroyed = site.proxmox.destroyed();
    assert!(destroyed.len() <= 1, "{case}: {destroyed:?}");
    assert!(!destroyed.contains(&before.os), "{case}");
    let credential = credential(site, before.system).await;
    assert_eq!(credential, before.credential, "{case}");
    let count = i64::from(credential.is_some());
    assert_eq!(site.good_credentials(before.system).await, count, "{case}");
    match credential {
        Some(_) => is_connected(site, before).await,
        None => assert!(!site.state().hub.is_connected(before.system), "{case}"),
    }
}

/// What Ann is shown of her system.
pub async fn shown(site: &Site, before: &Before) -> (String, String) {
    let shown: Value = site.shown(before.system).await;
    let text = |name: &str| shown[name].as_str().unwrap_or_default().to_owned();
    (text("state"), text("error"))
}
