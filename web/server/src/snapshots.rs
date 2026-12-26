//! Snapshots of systems: points to go back to. The rows here say which ones there are
//! and what may be done with them; what is on the disks is Proxmox's.

use std::fmt;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgExecutor};
use uuid::Uuid;

use crate::proxmox::SnapshotName;
use crate::systems::SystemId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct SnapshotId(pub Uuid);

impl SnapshotId {
    /// What it is called at Proxmox. The name that a person gave it is not known
    /// there.
    pub fn name(self) -> SnapshotName {
        SnapshotName::of(self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum SnapshotState {
    Taking,
    Ready,
    /// It was cut off, and can only be deleted.
    Broken,
}

#[derive(Clone, PartialEq, Eq, FromRow)]
pub struct Snapshot {
    pub id: SnapshotId,
    #[sqlx(rename = "system_id")]
    pub system: SystemId,
    /// What the owner calls it. For nobody else, and in no log.
    pub label: Option<String>,
    pub state: SnapshotState,
    /// Proxmox has said so. See [`crate::proxmox::Force::NeverComplete`].
    pub never_complete: bool,
    pub created_at: DateTime<Utc>,
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("id", &self.id)
            .field("system", &self.system)
            .field("state", &self.state)
            .field("never_complete", &self.never_complete)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// Those of a system, the newest first.
pub async fn list(db: impl PgExecutor<'_>, system: SystemId) -> Result<Vec<Snapshot>> {
    sqlx::query_as(
        "SELECT id, system_id, label, state, never_complete, created_at FROM snapshots
         WHERE system_id = $1 ORDER BY created_at DESC, id DESC",
    )
    .bind(system)
    .fetch_all(db)
    .await
    .context("cannot list a system's snapshots")
}

/// How many a system has, also those that are not complete.
pub async fn count(db: impl PgExecutor<'_>, system: SystemId) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM snapshots WHERE system_id = $1")
        .bind(system)
        .fetch_one(db)
        .await
        .context("cannot count a system's snapshots")
}
