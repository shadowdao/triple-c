//! A system with work done since its snapshot, and what must be so if it did not go back.

use std::time::Duration;

use serde_json::json;
use triple_c_web::machines::{Power, Wanted};
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;

use super::creation::Site;
use super::jobs::{ended, expire_leases, HOUR};
use super::machine::{soon, until};
use super::managed::is_waiting;
use super::proxmox::{never_two_moments, How, FIRST};
use super::snapshots::{asks_to_go_back, name, run, taken, there};

pub const UNCHANGED: &str = "Nothing was changed: ";
pub const THEN: &[u8] = b"when the snapshot was taken";
pub const SINCE: &[u8] = b"what was done since";
pub const DISKS: [&str; 2] = ["scsi0", "scsi1"];

/// A running system with a snapshot and work done since.
pub async fn site_of(site: Site) -> (Site, SystemId, SnapshotId) {
    let system = site.created("box").await;
    write(&site, THEN);
    let id = taken(&site, system).await;
    write(&site, SINCE);
    (site, system, id)
}

pub fn write(site: &Site, bytes: &[u8]) {
    for slot in DISKS {
        let volume = site.proxmox.volume(FIRST, slot).unwrap();
        site.proxmox.write(&volume, bytes);
    }
}

/// What each disk has.
pub fn bytes(site: &Site) -> [Option<Vec<u8>>; 2] {
    DISKS.map(|slot| {
        let volume = site.proxmox.volume(FIRST, slot).unwrap();
        site.proxmox.read(&volume)
    })
}

pub fn both(bytes: &[u8]) -> [Option<Vec<u8>>; 2] {
    [Some(bytes.into()), Some(bytes.into())]
}

pub fn assert_all_bytes(site: &Site, case: &str) {
    assert_eq!(bytes(site), both(SINCE), "{case}");
}

/// How often this was asked for since the first `before` calls.
pub fn times(site: &Site, before: usize, what: &str) -> usize {
    let calls = site.proxmox.calls().into_iter().skip(before);
    calls.filter(|call| call.contains(what)).count()
}

/// The system is as it was, and runs. Says why it did not go back.
pub async fn assert_as_before(site: &Site, system: SystemId, id: SnapshotId, case: &str) -> String {
    let (state, error) = ended(site.pool(), system).await;
    let error = error.unwrap_or_default();
    assert_eq!(state, "failed", "{case}");
    assert!(error.starts_with(UNCHANGED), "{case}: {error}");
    let row = site.row(system).await;
    assert!(!row.restore_unfinished, "{case}");
    assert_eq!(
        (row.wanted, row.power),
        (Wanted::Running, Some(Power::Running)),
        "{case}"
    );
    assert!(site.proxmox.is_running(FIRST), "{case}");
    assert_all_bytes(site, case);
    assert_eq!(there(site), [name(id)], "{case}");
    never_two_moments(&site.proxmox);
    error
}

/// It went back, and does what it did before.
pub async fn assert_went_back(
    site: &Site,
    system: SystemId,
    id: SnapshotId,
    runs: bool,
    case: &str,
) {
    let (state, error) = ended(site.pool(), system).await;
    assert_eq!((state.as_str(), error), ("done", None), "{case}");
    let row = site.row(system).await;
    assert!(!row.restore_unfinished, "{case}");
    let expected = match runs {
        true => (Wanted::Running, Some(Power::Running)),
        false => (Wanted::Stopped, Some(Power::Stopped)),
    };
    assert_eq!((row.wanted, row.power), expected, "{case}");
    assert_eq!(site.proxmox.is_running(FIRST), runs, "{case}");
    assert_eq!(bytes(site), both(THEN), "{case}");
    assert_eq!(there(site), [name(id)], "{case}");
    assert!(!site.proxmox.config(FIRST).contains_key("lock"), "{case}");
    never_two_moments(&site.proxmox);
}

/// The last job has failed, and the machine is off and marked. There were `starts` starts
/// before. Says why.
pub async fn assert_between(site: &Site, system: SystemId, starts: usize, case: &str) -> String {
    let (state, error) = ended(site.pool(), system).await;
    let error = error.unwrap_or_default();
    assert_eq!(state, "failed", "{case}");
    assert!(!error.contains("Nothing was changed"), "{case}: {error}");
    let row = site.row(system).await;
    assert!(row.restore_unfinished, "{case}: {error}");
    assert_eq!(row.wanted, Wanted::Stopped, "{case}");
    assert_eq!(times(site, 0, "/status/start"), starts, "{case}");
    let shown = site.shown(system).await;
    assert_eq!(shown["state"], json!("failed"), "{case}");
    let shown = shown["error"].as_str().unwrap();
    assert!(
        shown.starts_with("Going back was cut off, so the system is not started"),
        "{case}: {shown}"
    );
    never_two_moments(&site.proxmox);
    error
}

/// From now on nothing can be saved about a call to go back, so none is made, and a job
/// stays at `roll_back`.
pub async fn hold(site: &Site) {
    run(
        site,
        "CREATE OR REPLACE FUNCTION hold() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'held by the test'; END $$",
    )
    .await;
    run(
        site,
        "CREATE TRIGGER hold BEFORE UPDATE ON jobs FOR EACH ROW
         WHEN (NEW.step = 'roll_back' AND NEW.data #>> '{asked,calls}' IS NOT NULL)
         EXECUTE FUNCTION hold()",
    )
    .await;
}

pub async fn let_go(site: &Site) {
    run(site, "DROP TRIGGER hold ON jobs").await;
}

pub async fn until_step(site: &Site, system: SystemId, step: &str) {
    soon(async {
        while site.place(system).await.0 != step {
            assert!(is_waiting(site, system).await, "it ended before {step}");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

/// Ann asks to go back, and the service stops once it knows the task, whose end it has not
/// seen. The task ends meanwhile.
pub async fn stops_after_the_call(site: &Site, system: SystemId, id: SnapshotId) {
    asks_to_go_back(site, system, id).await;
    let before = site.proxmox.calls().len();
    site.proxmox.on_first(
        |call| call.contains("/rollback"),
        |proxmox, _| {
            proxmox.on_first(
                |call| call.contains("/tasks/UPID"),
                |proxmox, n| proxmox.fail(n, How::Late(HOUR)),
            )
        },
    );
    let worker = site.worker();
    let asked_about_it = || {
        let calls = site.proxmox.calls().into_iter().skip(before);
        let mut calls = calls.skip_while(|call| !call.contains("/rollback"));
        calls.any(|call| call.contains("/tasks/UPID"))
    };
    until(asked_about_it).await;
    worker.kill().await;
    until(|| site.proxmox.is_idle()).await;
    site.proxmox.recover();
    expire_leases(site.pool()).await;
}

/// Moves the moment of the last call. More than 30 seconds later nothing can be proven.
pub async fn asked_ago(site: &Site, seconds: i32) {
    let sql = format!(
        "UPDATE jobs SET data = jsonb_set(data, '{{asked,at}}',
             to_jsonb(now() - interval '1 second' * {seconds})) WHERE state = 'waiting'"
    );
    run(site, &sql).await;
}
