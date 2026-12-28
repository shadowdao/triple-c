//! Snapshots of systems: points to go back to. The rows here say which ones there are
//! and what may be done with them; what is on the disks is Proxmox's.

use std::fmt;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{FromRow, PgExecutor, Postgres, Transaction};
use uuid::Uuid;

use crate::activity::Actor;
use crate::error::ApiError;
use crate::jobs::{self, JobKind};
use crate::limits;
use crate::machines::{self, leftover, restore, set_up, Machine, Wanted};
use crate::platforms;
use crate::proxmox::SnapshotName;
use crate::systems::{self, System, SystemId};

/// What a job for a snapshot has in its `data`: which one.
pub(crate) const SNAPSHOT: &str = "snapshot";
/// The most characters of what a person calls one.
pub const LONGEST_LABEL: usize = 60;

/// Of a machine with `restore_unfinished`, to whoever asks for something else.
pub(crate) const CUT_OFF: &str = "Going back was cut off. Go back again, or delete the system.";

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

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT id, system_id, label, state, never_complete, created_at FROM snapshots ",
            $rest
        )
    };
}

/// Those of a system, the newest first.
pub async fn list(db: impl PgExecutor<'_>, system: SystemId) -> Result<Vec<Snapshot>> {
    sqlx::query_as(select!(
        "WHERE system_id = $1 ORDER BY created_at DESC, id DESC"
    ))
    .bind(system)
    .fetch_all(db)
    .await
    .context("cannot list a system's snapshots")
}

/// As [`list`], for several systems together.
pub async fn list_of(db: impl PgExecutor<'_>, systems: &[SystemId]) -> Result<Vec<Snapshot>> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    sqlx::query_as(select!(
        "WHERE system_id = ANY($1) ORDER BY created_at DESC, id DESC"
    ))
    .bind(ids)
    .fetch_all(db)
    .await
    .context("cannot list snapshots")
}

/// Only if it is one of this system.
pub async fn find(
    db: impl PgExecutor<'_>,
    system: SystemId,
    id: SnapshotId,
) -> Result<Option<Snapshot>> {
    sqlx::query_as(select!("WHERE system_id = $1 AND id = $2"))
        .bind(system)
        .bind(id)
        .fetch_optional(db)
        .await
        .context("cannot look up a snapshot")
}

/// How many a system has, also those that are not complete.
pub async fn count(db: impl PgExecutor<'_>, system: SystemId) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM snapshots WHERE system_id = $1")
        .bind(system)
        .fetch_one(db)
        .await
        .context("cannot count a system's snapshots")
}

/// Proxmox has it complete. So it is none of which it said something else.
pub(crate) async fn set_ready(db: impl PgExecutor<'_>, id: SnapshotId) -> Result<()> {
    let query = "UPDATE snapshots SET state = 'ready', never_complete = false WHERE id = $1";
    change(db, query, id).await
}

/// It is not complete, or nobody can say.
pub(crate) async fn set_broken(db: impl PgExecutor<'_>, id: SnapshotId) -> Result<()> {
    change(
        db,
        "UPDATE snapshots SET state = 'broken' WHERE id = $1",
        id,
    )
    .await
}

/// It never was complete, and will not be. **Only right before it is deleted with
/// [`crate::proxmox::Force::NeverComplete`]**, which says when that is so.
pub(crate) async fn set_never_complete(db: impl PgExecutor<'_>, id: SnapshotId) -> Result<()> {
    let query = "UPDATE snapshots SET state = 'broken', never_complete = true WHERE id = $1";
    change(db, query, id).await
}

/// It is not at Proxmox any more, or never was.
pub(crate) async fn remove(db: impl PgExecutor<'_>, id: SnapshotId) -> Result<()> {
    change(db, "DELETE FROM snapshots WHERE id = $1", id).await
}

async fn change(db: impl PgExecutor<'_>, query: &'static str, id: SnapshotId) -> Result<()> {
    let changed = sqlx::query(query).bind(id).execute(db).await;
    changed.context("cannot change a snapshot")?;
    Ok(())
}

fn conflict(text: impl Into<String>) -> ApiError {
    ApiError::Conflict(text.into())
}

/// The system's machine, as it stays until `tx` ends.
async fn machine_of(
    tx: &mut Transaction<'_, Postgres>,
    system: &System,
) -> Result<Machine, ApiError> {
    let none = || {
        conflict("This system has no machine that this service made, so it cannot have snapshots.")
    };
    let machine = machines::find(&mut **tx, system.id).await?;
    let platform = machine.ok_or_else(none)?.platform;
    // In this order everywhere.
    let platform = platforms::find_for_update(tx, platform).await?;
    if !platform.kind().can().snapshots {
        return Err(conflict("Systems on this platform cannot have snapshots."));
    }
    systems::lock(tx, system.id).await?;
    let machine = machines::find(&mut **tx, system.id).await?;
    machine.ok_or(ApiError::NotFound)
}

/// Why nothing can be done with a system that is between two moments: it is still being taken
/// back, or that was cut off.
pub(crate) async fn not_whole(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<ApiError, ApiError> {
    let job = jobs::unfinished(&mut **tx, system).await?;
    Ok(ApiError::Conflict(match job {
        Some(_) => jobs::in_the_way(tx, system).await?,
        None => CUT_OFF.into(),
    }))
}

/// Adds a snapshot and the job that takes it, for a system that the caller may change.
/// Fails as a conflict, with the reason, if none can be taken now. What only Proxmox
/// knows the job asks first.
pub async fn ask_take(
    tx: &mut Transaction<'_, Postgres>,
    system: &System,
    label: Option<String>,
    actor: Actor,
) -> Result<SnapshotId, ApiError> {
    let machine = machine_of(tx, system).await?;
    if !machine.data_ready {
        return Err(conflict(
            "This system was never ready to be used, so there is nothing to take a snapshot of.",
        ));
    }
    if machine.restore_unfinished {
        return Err(not_whole(tx, system.id).await?);
    }
    // It is not ended for this: its repositories would never be cloned.
    let job = jobs::unfinished(&mut **tx, system.id).await?;
    if job.is_some_and(|job| set_up::is_for(&job)) {
        return Err(conflict("Its set-up has not begun yet."));
    }
    let most = limits::of(&mut **tx, system.owner_id).await?.max_snapshots;
    if most == 0 {
        return Err(conflict(
            "An administrator has set that your systems have no snapshots.",
        ));
    }
    let there = count(&mut **tx, system.id).await?;
    if there >= i64::from(most) {
        let plural = if most == 1 { "" } else { "s" };
        let too_many = match there - i64::from(most) + 1 {
            1 => "one".into(),
            count => count.to_string(),
        };
        return Err(conflict(format!(
            "This system may have at most {most} snapshot{plural}. Delete {too_many} first."
        )));
    }
    // It would keep the disk that is to be destroyed.
    let left = leftover::of(&mut **tx, &[system.id]).await?;
    if let Some(left) = left.get(&system.id) {
        return Err(conflict(match left.iter().any(|one| one.error.is_some()) {
            true => {
                "An old disk of a rebuild could not be removed yet. The service tries again once \
                 a day; an administrator can see why."
            }
            false => {
                "The service is still tidying up after the rebuild. Try again in a few minutes."
            }
        }));
    }
    let id = SnapshotId(Uuid::new_v4());
    let kind = JobKind::Snapshot;
    jobs::enqueue(tx, system.id, kind, json!({ SNAPSHOT: id.0 }), actor).await?;
    sqlx::query("INSERT INTO snapshots (id, system_id, label) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(system.id)
        .bind(label)
        .execute(&mut **tx)
        .await
        .context("cannot add a snapshot")?;
    Ok(id)
}

/// Adds the job that takes the system back to its newest snapshot, for its owner, who has
/// said what is lost with that. Also of a machine that is between two moments: it is the
/// one way out of that.
pub async fn ask_restore(
    tx: &mut Transaction<'_, Postgres>,
    system: &System,
    id: SnapshotId,
    actor: Actor,
) -> Result<(), ApiError> {
    let found = find(&mut **tx, system.id, id).await?;
    found.ok_or(ApiError::NotFound)?;
    let machine = machine_of(tx, system).await?;
    set_up::go_ahead(tx, system.id).await?;
    let data = json!({
        SNAPSHOT: id.0,
        restore::WAS_STOPPED: machine.wanted == Wanted::Stopped,
    });
    // First, so that no job changes the rows any more.
    jobs::enqueue(tx, system.id, JobKind::Restore, data, actor).await?;
    let all = list(&mut **tx, system.id).await?;
    let at = all.iter().position(|one| one.id == id);
    let at = at.ok_or(ApiError::NotFound)?;
    if all[at].state != SnapshotState::Ready {
        return Err(conflict(
            "This snapshot is not complete, so it can only be deleted.",
        ));
    }
    if at != 0 {
        return Err(conflict(
            "Delete the newer ones first to go back to this one.",
        ));
    }
    Ok(())
}

/// Adds the job that deletes a snapshot of this system, which the caller may change.
pub async fn ask_drop(
    tx: &mut Transaction<'_, Postgres>,
    system: &System,
    id: SnapshotId,
    actor: Actor,
) -> Result<(), ApiError> {
    let found = find(&mut **tx, system.id, id).await?;
    found.ok_or(ApiError::NotFound)?;
    let machine = machine_of(tx, system).await?;
    if machine.restore_unfinished {
        // It may be the one that is needed.
        return Err(not_whole(tx, system.id).await?);
    }
    set_up::go_ahead(tx, system.id).await?;
    let kind = JobKind::DropSnapshot;
    jobs::enqueue(tx, system.id, kind, json!({ SNAPSHOT: id.0 }), actor).await?;
    // The last job may have removed it meanwhile.
    let found = find(&mut **tx, system.id, id).await?;
    found.ok_or(ApiError::NotFound)?;
    Ok(())
}
