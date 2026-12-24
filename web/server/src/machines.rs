//! The VM behind a system: what the database knows of it, what may run on a
//! platform, and what its owner is told. What is done to it is in [`work`].
//!
//! Whatever adds a machine, or lets one run, locks the platform's row first.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::ApiError;
use crate::jobs::{Job, JobKind};
use crate::platforms::{self, Addressing, Platform, Size};
use crate::proxmox::{Vmid, VolumeId};
use crate::systems::{self, SystemId};

mod create;
mod delete;
pub mod leftover;
pub(crate) mod power;
pub mod rebuild;
pub mod work;

pub(crate) use delete::may_be_forgotten;
pub use work::MachineWork;

/// How long a machine that was started has to connect.
const CONNECTS_WITHIN: TimeDelta = TimeDelta::minutes(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Wanted {
    Running,
    Stopped,
}

/// What Proxmox said last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Power {
    Running,
    Stopped,
    /// No guest has its VMID: Proxmox lists none, and says so when it is asked
    /// for that number.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub system: SystemId,
    pub platform: Uuid,
    pub platform_name: String,
    pub cores: i32,
    pub memory_mib: i32,
    pub data_gib: i32,
    pub image: String,
    pub vmid: Option<Vmid>,
    /// `None` if the network's DHCP server gives it one.
    pub address: Option<Ipv4Addr>,
    /// What must be in `scsi0`.
    pub os_volume: Option<VolumeId>,
    /// What must be in `scsi1`.
    pub data_volume: Option<VolumeId>,
    /// OS disks that rebuilds have left, which may be in an unused slot until
    /// they are destroyed: see [`leftover`].
    pub leftovers: Vec<VolumeId>,
    /// Whether the owner may have put something on the data disk.
    pub data_ready: bool,
    pub wanted: Wanted,
    pub power: Option<Power>,
    pub power_since: Option<DateTime<Utc>>,
    /// Why it cannot be used at all.
    pub failure: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for Machine {
    fn from_row(row: &'r PgRow) -> sqlx::Result<Machine> {
        fn checked<T, E>(result: Result<T, E>) -> sqlx::Result<T>
        where
            E: std::error::Error + Send + Sync + 'static,
        {
            result.map_err(|error| sqlx::Error::Decode(Box::new(error)))
        }
        let volume = |column| {
            let volume: Option<String> = row.try_get(column)?;
            checked(volume.map(VolumeId::new).transpose())
        };
        let leftovers: Vec<String> = row.try_get("leftovers")?;
        let leftovers = leftovers.into_iter().map(VolumeId::new);
        let vmid: Option<i32> = row.try_get("vmid")?;
        let address: Option<String> = row.try_get("address")?;
        Ok(Machine {
            system: row.try_get("system_id")?,
            platform: row.try_get("platform_id")?,
            platform_name: row.try_get("platform_name")?,
            cores: row.try_get("cores")?,
            memory_mib: row.try_get("memory_mib")?,
            data_gib: row.try_get("data_gib")?,
            image: row.try_get("image")?,
            vmid: checked(vmid.map(|vmid| Vmid::new(vmid.into())).transpose())?,
            address: checked(address.map(|address| address.parse()).transpose())?,
            os_volume: volume("os_volume")?,
            data_volume: volume("data_volume")?,
            leftovers: checked(leftovers.collect())?,
            data_ready: row.try_get("data_ready")?,
            wanted: row.try_get("wanted")?,
            power: row.try_get("power")?,
            power_since: row.try_get("power_since")?,
            failure: row.try_get("failure")?,
        })
    }
}

/// The machine of this system, if it has one. Whether somebody may ask is not
/// looked at: for a request, call [`crate::systems::find`] before.
pub async fn find(db: impl PgExecutor<'_>, system: SystemId) -> Result<Option<Machine>> {
    let mut found = find_all(db, &[system]).await?;
    Ok(found.remove(&system))
}

/// As [`find`], for several.
pub async fn find_all(
    db: impl PgExecutor<'_>,
    systems: &[SystemId],
) -> Result<HashMap<SystemId, Machine>> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let found: Vec<Machine> = sqlx::query_as(
        "SELECT m.*, p.name AS platform_name,
                ARRAY(SELECT volume FROM leftovers l WHERE l.system_id = m.system_id
                      ORDER BY since, volume) AS leftovers
         FROM machines m JOIN platforms p ON p.id = m.platform_id
         WHERE m.system_id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(db)
    .await
    .context("cannot look up machines")?;
    let each = found.into_iter().map(|machine| (machine.system, machine));
    Ok(each.collect())
}

/// The machines on this platform.
pub async fn on_platform(db: impl PgExecutor<'_>, platform: Uuid) -> Result<Vec<Machine>> {
    sqlx::query_as(
        "SELECT m.*, p.name AS platform_name,
                ARRAY(SELECT volume FROM leftovers l WHERE l.system_id = m.system_id
                      ORDER BY since, volume) AS leftovers
         FROM machines m JOIN platforms p ON p.id = m.platform_id
         WHERE m.platform_id = $1",
    )
    .bind(platform)
    .fetch_all(db)
    .await
    .context("cannot look up the machines of a platform")
}

/// What somebody wants to have besides what they have already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Needs {
    /// Whether it is for a system that does not exist yet.
    pub new_system: bool,
    pub cores: i32,
    pub memory_mib: i32,
}

/// Whether so much more may run on the platform for `owner`. Fails as a
/// conflict if not. Locks the platform's row, so that this stays true until
/// `tx` ends. Every machine that is wanted to run counts, whether it does or
/// not: call this before the one it is for is. So does what a failed creation
/// left behind, unless it was seen to be off or gone.
pub async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    platform: Uuid,
    _owner: Uuid,
    needs: Needs,
) -> Result<(), ApiError> {
    let platform = platforms::find_for_update(tx, platform).await?;
    let (cores, memory_mib): (i64, i64) = sqlx::query_as(
        "SELECT coalesce(sum(cores), 0), coalesce(sum(memory_mib), 0)
         FROM machines WHERE platform_id = $1
             AND (wanted = 'running'
                  OR NOT data_ready AND vmid IS NOT NULL
                     AND (power IS NULL OR power = 'running'))",
    )
    .bind(platform.id)
    .fetch_one(&mut **tx)
    .await
    .context("cannot add up what runs on a platform")?;
    let has_room = |used: i64, more: i32, most: i32| used + i64::from(more) <= i64::from(most);
    if !has_room(cores, needs.cores, platform.max_running_cores) {
        return Err(full("processor cores"));
    }
    if !has_room(
        memory_mib,
        needs.memory_mib,
        platform.max_running_memory_mib,
    ) {
        return Err(full("memory"));
    }
    Ok(())
}

fn full(what: &str) -> ApiError {
    ApiError::Conflict(format!(
        "the platform has not enough {what} left for this; try again when other systems are stopped"
    ))
}

/// Gives a new system a machine that is wanted to run, with the lowest address
/// that no system in the same network has, whatever its platform gives out now.
/// The caller has locked the platform's row, with [`admit`].
pub async fn add(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    platform: &Platform,
    size: &Size,
) -> Result<(), ApiError> {
    let address = match &platform.network.addressing {
        Addressing::Dhcp => None,
        Addressing::Static(range) => {
            let others = platforms::neighbours(tx, platform).await?;
            let mut all: Vec<Uuid> = others.iter().map(|other| other.id).collect();
            all.push(platform.id);
            let taken: Vec<String> = sqlx::query_scalar(
                "SELECT address FROM machines WHERE platform_id = ANY($1) AND address IS NOT NULL",
            )
            .bind(all)
            .fetch_all(&mut **tx)
            .await
            .context("cannot look up addresses")?;
            let mut addresses = range.addresses().map(|address| address.to_string());
            let free = addresses.find(|address| !taken.contains(address));
            Some(free.ok_or_else(|| {
                ApiError::Conflict("the platform has no address left for another system".into())
            })?)
        }
    };
    sqlx::query(
        "INSERT INTO machines
             (system_id, platform_id, cores, memory_mib, data_gib, image, address, wanted)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'running')",
    )
    .bind(system)
    .bind(platform.id)
    .bind(size.cores)
    .bind(size.memory_mib)
    .bind(size.data_gib)
    .bind(&platform.image)
    .bind(address)
    .execute(&mut **tx)
    .await
    .context("cannot add a machine")?;
    // Nobody gets this one. If the owner disconnects the system before it has a
    // machine, this is what is gone then: see `systems::is_let_in`.
    systems::new_enrolment(tx, system).await?;
    Ok(())
}

/// What the owner of a system is told that it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemState {
    Creating,
    /// It runs, and has not connected yet.
    Starting,
    Running,
    /// It should be connected, and is not.
    Unreachable,
    Stopping,
    Stopped,
    Rebuilding,
    Deleting,
    /// It cannot be used.
    Failed,
}

impl SystemState {
    pub fn as_str(self) -> &'static str {
        match self {
            SystemState::Creating => "creating",
            SystemState::Starting => "starting",
            SystemState::Running => "running",
            SystemState::Unreachable => "unreachable",
            SystemState::Stopping => "stopping",
            SystemState::Stopped => "stopped",
            SystemState::Rebuilding => "rebuilding",
            SystemState::Deleting => "deleting",
            SystemState::Failed => "failed",
        }
    }
}

/// What a system with this machine does. `job` is its unfinished one.
pub fn state(
    machine: &Machine,
    job: Option<&Job>,
    connected: bool,
    now: DateTime<Utc>,
) -> SystemState {
    if let Some(job) = job {
        return match job.kind {
            JobKind::Create => SystemState::Creating,
            JobKind::Start => SystemState::Starting,
            JobKind::Stop => SystemState::Stopping,
            JobKind::Rebuild => SystemState::Rebuilding,
            JobKind::Delete => SystemState::Deleting,
        };
    }
    let is_new = machine
        .power_since
        .is_some_and(|since| now - since < CONNECTS_WITHIN);
    match machine.power {
        _ if machine.failure.is_some() => SystemState::Failed,
        Some(Power::Missing) => SystemState::Failed,
        Some(Power::Stopped) => SystemState::Stopped,
        _ if connected => SystemState::Running,
        Some(Power::Running) if is_new => SystemState::Starting,
        _ => SystemState::Unreachable,
    }
}

/// How long the steps wait. The defaults are for everything but tests.
#[derive(Debug, Clone, Copy)]
pub struct MachineTiming {
    /// How often to ask whether a task at Proxmox has ended.
    pub task: Duration,
    /// How often to look for what takes longer, such as a VM that starts.
    pub look: Duration,
    /// How long a clone may stay out of sight while its task runs. It is given
    /// up then.
    pub clone: Duration,
    /// How long the guest agent of a VM that was started may take to answer.
    pub agent: Duration,
    /// How long a machine has to enrol before it gets another token.
    pub token: Duration,
    /// How long it has with all its tokens.
    pub enrol: Duration,
    /// How long the system in a VM has to shut down before its plug is pulled.
    pub shutdown: Duration,
    /// How long a call that was not answered may still take effect. More than any
    /// call may take.
    pub unanswered: Duration,
    /// How long the workspace may take to come up. Its image is pulled then.
    pub workspace: Duration,
    /// How long a VM that is to be removed may be out of sight, or not as it was
    /// left, before it is left alone.
    pub unproven: Duration,
}

impl Default for MachineTiming {
    fn default() -> MachineTiming {
        let minutes = |minutes: u64| Duration::from_secs(60 * minutes);
        MachineTiming {
            task: Duration::from_millis(500),
            look: Duration::from_secs(2),
            clone: minutes(5),
            agent: minutes(5),
            token: minutes(3),
            // These two are a little less than their steps have, to say more
            // than that the step took too long.
            enrol: minutes(9),
            shutdown: Duration::from_secs(90),
            unanswered: Duration::from_secs(25),
            workspace: minutes(19),
            unproven: minutes(10),
        }
    }
}
