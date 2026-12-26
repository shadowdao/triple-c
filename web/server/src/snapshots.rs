//! Snapshots of systems: points to go back to.

use uuid::Uuid;

use crate::proxmox::SnapshotName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnapshotId(pub Uuid);

impl SnapshotId {
    /// What it is called at Proxmox. The name that a person gave it is not known
    /// there.
    pub fn name(self) -> SnapshotName {
        SnapshotName::of(self.0)
    }
}
