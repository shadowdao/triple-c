//! A creation that is interrupted, or refused something, at each of its calls
//! to Proxmox. Each case has a service, a database and a Proxmox of its own;
//! many run together.

use std::collections::BTreeSet;
use std::future::Future;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::json;
use sqlx::{Connection, PgConnection};
use tokio::sync::{OnceCell, Semaphore};
use triple_c_web::machines::{MachineTiming, Wanted};
use triple_c_web::systems::SystemId;

use super::creation::{with_addresses, Site};
use super::jobs::{age, ended, expire_leases, HOUR};
use super::machine::soon;
use super::proxmox::{FakeProxmox, How, FIRST, TEMPLATE};

/// How many cases run together, in all tests of a binary: about five of the
/// database's connections each, and a few for each processor. With too few of
/// either everybody waits, which looks as if a test hung.
async fn room() -> &'static Semaphore {
    static ROOM: OnceCell<Semaphore> = OnceCell::const_new();
    let count = async {
        let mut database = PgConnection::connect(&super::database_url()).await.unwrap();
        let most: i32 = sqlx::query_scalar("SELECT current_setting('max_connections')::int")
            .fetch_one(&mut database)
            .await
            .unwrap();
        let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
        Semaphore::new((most as usize / 8).min(4 * processors).clamp(1, 32))
    };
    ROOM.get_or_init(|| count).await
}

/// Runs `case` with each of `inputs`, and gives what each hit.
pub async fn all<I, F>(inputs: Vec<I>, case: impl Fn(I) -> F) -> BTreeSet<String>
where
    I: Send + 'static,
    F: Future<Output = Option<String>> + Send + 'static,
{
    let cases = inputs.into_iter().map(|input| {
        let case = case(input);
        async {
            let _room = room().await.acquire().await.unwrap();
            // In a task of its own, for the other threads.
            tokio::spawn(case).await
        }
    });
    let ended: Vec<_> = futures_util::stream::iter(cases)
        .buffer_unordered(64)
        .collect()
        .await;
    let all = ended.len();
    let good: Vec<_> = ended.into_iter().flatten().collect();
    assert_eq!(good.len(), all, "some cases failed, see above");
    good.into_iter().flatten().collect()
}

/// What a call does, without its numbers and values.
pub fn kind(call: &str) -> String {
    let mut words = call.split(' ');
    let (method, path) = (words.next().unwrap(), words.next().unwrap());
    let parts = path.split('/').filter(|part| !part.is_empty());
    let parts = parts.map(|part| match part.starts_with("UPID") {
        true => "task",
        false if part.parse::<u32>().is_ok() => "n",
        false => part,
    });
    let mut kind = format!("{method} {}", parts.collect::<Vec<_>>().join("/"));
    if path.ends_with("/config") {
        let mut names = Vec::new();
        for name in [
            "tags=",
            "cores=",
            "scsi1=",
            "protection=0",
            "scsi0=",
            "delete=",
            "revert=",
        ] {
            if words.clone().any(|word| word.starts_with(name)) {
                names.push(name);
            }
        }
        // It comes with others too, which say more.
        if names.is_empty() && words.any(|word| word == "protection=1") {
            names.push("protection=1");
        }
        for name in names {
            kind += &format!(" {name}");
        }
    }
    kind
}

/// Every call that changes something while a VM is made.
pub const FORWARD: [&str; 11] = [
    "POST nodes/node1/qemu/n/clone",
    "POST nodes/node1/qemu/n/config tags=",
    "POST nodes/node1/qemu/n/config cores=",
    "POST nodes/node1/qemu/n/config scsi1=",
    "PUT nodes/node1/qemu/n/firewall/options",
    "POST nodes/node1/qemu/n/firewall/rules",
    "POST nodes/node1/qemu/n/firewall/ipset",
    "POST nodes/node1/qemu/n/firewall/ipset/ipfilter-net0",
    "POST nodes/node1/qemu/n/status/start",
    "POST nodes/node1/qemu/n/agent/ping",
    "POST nodes/node1/qemu/n/agent/file-write",
];

/// And while it is taken apart.
pub const BACK: [&str; 3] = [
    "POST nodes/node1/qemu/n/status/stop",
    "POST nodes/node1/qemu/n/config protection=0",
    "DELETE nodes/node1/qemu/n",
];

pub fn assert_all_hit(expected: &[&str], hit: &BTreeSet<String>) {
    for call in expected {
        assert!(hit.contains(*call), "{call} was not among {hit:#?}");
    }
}

/// A platform with addresses of its own, so that the firewall has every part.
pub async fn site() -> Site {
    Site::with(with_addresses, |_| {}).await
}

/// A site with a system that is not begun, and how many calls there were.
pub async fn asked() -> (Site, SystemId, usize) {
    let site = site().await;
    let system = site.create("box").await;
    let before = site.proxmox.calls().len();
    (site, system, before)
}

/// The call of a job where something happens.
#[derive(Debug, Clone, Copy)]
pub enum At {
    /// By its number, which reaches also those that only look. Which call that is
    /// depends on how often the job had to ask for the end of its tasks.
    Call(usize),
    /// The first of this [`kind`], whatever its number.
    First(&'static str),
}

impl At {
    pub fn all(calls: usize, kinds: &[&'static str]) -> Vec<At> {
        // A few more than there were this time.
        let numbers = (1..=calls + 5).map(At::Call);
        numbers
            .chain(kinds.iter().map(|kind| At::First(kind)))
            .collect()
    }

    /// Does something with the call's number just before it is made.
    pub fn when(
        self,
        site: &Site,
        before: usize,
        what: impl FnOnce(&FakeProxmox, usize) + Send + 'static,
    ) {
        match self {
            At::Call(call) => what(&site.proxmox, before + call),
            At::First(of) => site.proxmox.on_first(move |call| kind(call) == of, what),
        }
    }

    /// The call's number, once it was made.
    pub fn number(self, site: &Site, before: usize) -> Option<usize> {
        let calls = site.proxmox.calls();
        match self {
            At::Call(call) => (calls.len() >= before + call).then_some(before + call),
            At::First(of) => {
                let mut calls = calls.iter().skip(before);
                Some(before + 1 + calls.position(|call| kind(call) == of)?)
            }
        }
    }
}

/// The calls that a creation makes.
pub async fn forward() -> Vec<At> {
    let (site, system, before) = asked().await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "done");
    worker.stop().await;
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    At::all(calls, &FORWARD)
}

/// The kind of the call, if it came to that.
pub fn hit(site: &Site, before: usize, at: At) -> Option<String> {
    let number = at.number(site, before)?;
    Some(kind(&site.proxmox.calls()[number - 1]))
}

pub fn pairs<A: Copy, T: Copy>(calls: Vec<A>, how: &[T]) -> Vec<(A, T)> {
    let each = calls.into_iter();
    let each = each.flat_map(|call| how.iter().map(move |how| (call, *how)));
    each.collect()
}

pub async fn is_back(site: &Site, system: SystemId) -> bool {
    site.place(system).await.1 == "back"
}

/// The guests besides the template, without what a killed clone leaves, which
/// nobody but an admin can remove.
pub fn guests(site: &Site) -> Vec<u32> {
    let mut guests = site.proxmox.guests();
    guests.retain(|vmid| *vmid != TEMPLATE && !is_ruin(site, *vmid));
    guests
}

/// Whether that is all there is of the guest.
pub fn is_ruin(site: &Site, vmid: u32) -> bool {
    let config = site.proxmox.config(vmid);
    config.len() == 1 && config.get("lock").is_some_and(|lock| lock == "clone")
}

pub async fn ended_already(site: &Site, system: SystemId) -> Option<String> {
    let state = "SELECT state FROM jobs WHERE system_id = $1 ORDER BY created_at DESC LIMIT 1";
    let state: String = sqlx::query_scalar(state)
        .bind(system)
        .fetch_one(site.pool())
        .await
        .unwrap();
    (state != "waiting").then_some(state)
}

/// A system whose VM is complete and runs, but that goes back since it was
/// never verified. The worker is stopped, and nothing was undone yet.
pub async fn about_to_go_back() -> (Site, SystemId, usize) {
    about_to_go_back_with(|_| {}).await
}

pub async fn about_to_go_back_with(
    timing: impl FnOnce(&mut MachineTiming),
) -> (Site, SystemId, usize) {
    let site = Site::with(with_addresses, timing).await;
    let system = site.create("box").await;
    site.setup.fake.tmux().read_only = true;
    let worker = site.worker();
    soon(async {
        while site.place(system).await.0 != "verify" {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    worker.kill().await;
    expire_leases(site.pool()).await;
    age(site.pool(), system, HOUR).await;
    let before = site.proxmox.calls().len();
    (site, system, before)
}

/// [`about_to_go_back`], but the job is to go on at `step`, and nothing is wrong
/// with the machine any more.
pub async fn about_to(step: &str) -> (Site, SystemId, usize) {
    let (site, system, _) = about_to_go_back().await;
    site.setup.fake.tmux().read_only = false;
    go_to(&site, "forward", step).await;
    let before = site.proxmox.calls().len();
    (site, system, before)
}

pub async fn go_to(site: &Site, phase: &str, step: &str) {
    let error = (phase == "back").then_some("a reason");
    sqlx::query("UPDATE jobs SET phase = $1, step = $2, error = $3, step_since = now()")
        .bind(phase)
        .bind(step)
        .bind(error)
        .execute(site.pool())
        .await
        .unwrap();
}

/// The VMID and the address stay with the row, for an admin to look at, and the
/// machine is shut out.
pub async fn assert_left_alone(site: &Site, system: SystemId) {
    let row = site.row(system).await;
    assert_eq!(row.vmid.unwrap().get(), FIRST);
    assert!(row.address.is_some());
    let failure = row.failure.unwrap();
    assert!(failure.contains("an administrator has to look at it"));
    assert_eq!(row.wanted, Wanted::Stopped);
    assert_eq!(site.good_credentials(system).await, 0);
    assert!(!site.state().hub.is_connected(system));
    let shown = site.shown(system).await;
    assert_eq!(
        (&shown["state"], &shown["error"]),
        (&json!("failed"), &json!(failure))
    );
}

/// The dead worker's job goes on, and ends.
pub async fn fails(site: &Site, system: SystemId) -> String {
    let worker = site.worker();
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "failed", "{error:?}");
    worker.stop().await;
    error.unwrap()
}

pub async fn succeeds(site: &Site, system: SystemId) {
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await, ("done".into(), None));
    worker.stop().await;
}

pub async fn back() -> Vec<At> {
    let (site, system, before) = about_to_go_back().await;
    let worker = site.worker();
    assert_eq!(ended(site.pool(), system).await.0, "failed");
    worker.stop().await;
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    At::all(calls, &BACK)
}

pub async fn assert_removed(site: &Site, system: SystemId, case: &str) {
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "failed", "{case}");
    assert!(error.unwrap().contains("verify"), "{case}");
    site.assert_nothing(system, case).await;
    assert_eq!(guests(site), [0; 0], "{case}");
}

/// Not refused twice in a row, so that no step has enough of it.
pub const ONCE: [How; 7] = [
    How::Refuse(500),
    How::Refuse(403),
    How::Refuse(595),
    How::LoseAnswer,
    How::Garble,
    How::WarnTask,
    How::Away(Duration::from_millis(20)),
];

pub const TASKS: [How; 2] = [How::FailTask, How::KillTask];

/// Somebody else is at work on the VM from the `call`-th call on, for a while.
#[derive(Debug, Clone, Copy)]
pub enum Busy {
    /// Holds the lock file: tasks fail.
    File,
    /// Has set a lock in the configuration, as a backup does.
    Backup,
}

pub async fn waits(site: &Site, system: SystemId, before: usize, call: At, busy: Busy) {
    let lock = move |site: &FakeProxmox, on| match busy {
        Busy::File => site.hold_lock(FIRST, on),
        // Not before there is a VM.
        Busy::Backup if !site.config(FIRST).contains_key("scsi0") => {}
        Busy::Backup if on => site.set(FIRST, "lock", "backup"),
        Busy::Backup => site.unset(FIRST, "lock"),
    };
    call.when(site, before, move |proxmox, n| {
        proxmox.meanwhile(n, move |proxmox| lock(proxmox, true))
    });
    let worker = site.worker();
    let is_long = || {
        let begun = call.number(site, before);
        begun.is_some_and(|begun| site.proxmox.calls().len() >= begun + 40)
    };
    soon(async {
        while !is_long() && ended_already(site, system).await.is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    // It waits, and neither goes back nor destroys anything.
    lock(&site.proxmox, false);
    ended(site.pool(), system).await;
    worker.stop().await;
}

/// A creation, one call of which goes wrong, is finished all the same.
pub async fn goes_on(call: At, how: How) -> Option<String> {
    let (site, system, before) = asked().await;
    let case = format!("{call:?} {how:?}");
    call.when(&site, before, move |proxmox, n| proxmox.fail(n, how));
    let worker = site.worker();
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!(state, "done", "{case}: {error:?}");
    worker.stop().await;
    let hit = hit(&site, before, call);
    let vmids = guests(&site);
    assert_eq!(vmids.len(), 1, "{case}: {vmids:?}");
    site.assert_whole(system, vmids[0], &case).await;
    // Another VMID only after a clone that was killed.
    let is_killed = matches!(how, How::KillTask) && hit.as_deref() == Some(FORWARD[0]);
    assert_eq!(vmids[0], FIRST + u32::from(is_killed), "{case}");
    site.finish().await;
    hit
}
