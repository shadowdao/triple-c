//! A way back that is interrupted at each of its calls.

use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;

use super::cases::At;
use super::creation::Site;
use super::managed::{does, done, Does};
use super::restore::{assert_went_back, site_of};
use super::snapshots::{asks_to_go_back, to_the_end};

pub const SHUTDOWN: &str = "POST nodes/node1/qemu/n/status/shutdown";
pub const START: &str = "POST nodes/node1/qemu/n/status/start";
/// The settings of the service.
pub const SETTINGS: &str = "POST nodes/node1/qemu/n/config cores=";
pub const ROLLBACK: &str = "/rollback";

/// The job is asked for, and how many calls there were before it.
pub async fn asked(runs: bool) -> (Site, SystemId, SnapshotId, usize) {
    let (site, system, id) = site_of(Site::new().await).await;
    if !runs {
        assert_eq!(does(&site, Does::Stop, system).await, done());
    }
    asks_to_go_back(&site, system, id).await;
    let before = site.proxmox.calls().len();
    (site, system, id, before)
}

pub fn is_rollback(hit: &Option<String>) -> bool {
    hit.as_deref().is_some_and(|hit| hit.ends_with(ROLLBACK))
}

pub async fn calls(runs: bool) -> Vec<At> {
    let (site, system, id, before) = asked(runs).await;
    assert_eq!(to_the_end(&site, system).await, done());
    assert_went_back(&site, system, id, runs, "").await;
    let calls = site.proxmox.calls().len() - before;
    site.finish().await;
    match runs {
        true => At::all(calls, &[SHUTDOWN, SETTINGS, START]),
        false => At::all(calls, &[SETTINGS]),
    }
}
