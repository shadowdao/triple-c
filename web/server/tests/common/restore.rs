//! A system with work done since its snapshot, and what must be so if it did not go back.

use triple_c_web::machines::{Power, Wanted};
use triple_c_web::snapshots::SnapshotId;
use triple_c_web::systems::SystemId;

use super::creation::Site;
use super::jobs::ended;
use super::proxmox::{never_two_moments, FIRST};
use super::snapshots::{name, taken, there};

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

pub fn assert_all_bytes(site: &Site, case: &str) {
    for slot in DISKS {
        let volume = site.proxmox.volume(FIRST, slot).unwrap();
        assert_eq!(site.proxmox.read(&volume).as_deref(), Some(SINCE), "{case}");
    }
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
    assert_eq!(times(site, 0, "/rollback"), 0, "{case}");
    never_two_moments(&site.proxmox);
    error
}
