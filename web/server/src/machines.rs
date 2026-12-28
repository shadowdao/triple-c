//! The VM behind a system: what the database knows of it, what may run on a
//! platform, and what its owner is told. What is done to it is in [`work`].
//!
//! Whatever adds a machine, or lets one run, locks its owner's row first and
//! then the platform's.

use std::collections::HashMap;
use std::fmt::Display;
use std::net::Ipv4Addr;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgExecutor, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::aws::ec2::{InstanceId, InstanceType};
use crate::error::ApiError;
use crate::jobs::{Job, JobKind};
use crate::limits;
use crate::platforms::{self, Addressing, AwsPlatform, Kind, OfKind, Platform, Size};
use crate::proxmox::{Vmid, VolumeId};
use crate::systems::{self, SystemId};
use crate::users;

mod create;
mod delete;
mod enrolment;
mod on_ec2;
mod on_proxmox;
pub(crate) mod power;
pub mod set_up;
pub(crate) mod update;
pub mod work;

pub(crate) use delete::may_be_forgotten;
pub(crate) use on_proxmox::restore;
use on_proxmox::snapshot;
pub use on_proxmox::{leftover, rebuild};
pub use work::MachineWork;

/// How long a machine that was started has to connect.
const CONNECTS_WITHIN: TimeDelta = TimeDelta::minutes(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Wanted {
    Running,
    Stopped,
}

/// What Proxmox or AWS said last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Power {
    Running,
    Stopped,
    /// No guest has its VMID: Proxmox lists none, and says so when it is asked
    /// for that number. Or AWS has ended it.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub system: SystemId,
    pub platform: Uuid,
    pub platform_name: String,
    pub kind: Kind,
    pub cores: i32,
    pub memory_mib: i32,
    pub data_gib: i32,
    pub image: String,
    pub vmid: Option<Vmid>,
    /// At AWS, what a VMID is at Proxmox.
    pub instance: Option<InstanceId>,
    pub instance_type: Option<InstanceType>,
    /// The job whose launch may have made an instance, whether that is known or not.
    pub launch_job: Option<Uuid>,
    /// `None` if the network's DHCP server gives it one.
    pub address: Option<Ipv4Addr>,
    /// What must be in `scsi0`.
    pub os_volume: Option<VolumeId>,
    /// What must be in `scsi1`.
    pub data_volume: Option<VolumeId>,
    /// OS disks that rebuilds have left, which may be in an unused slot until
    /// they are destroyed: see [`leftover`]. Not those of which it is in doubt
    /// whether they are gone already: see [`leftover::settle`].
    pub leftovers: Vec<VolumeId>,
    /// Those of the VM that this service did not know when it last looked: a
    /// `slot` and a `volume` each. For an admin.
    pub unknown_disks: Value,
    /// Whether the owner may have put something on the data disk.
    pub data_ready: bool,
    pub wanted: Wanted,
    pub power: Option<Power>,
    pub power_since: Option<DateTime<Utc>>,
    /// Why it cannot be used at all.
    pub failure: Option<String>,
    /// Going back to a snapshot was begun and has not ended well, so its disks may be of
    /// two moments.
    pub restore_unfinished: bool,
    /// The `name` of a lock that a snapshot has left at Proxmox, and when that was seen
    /// first (`at`). For an admin.
    pub seen_lock: Option<Value>,
}

impl Machine {
    /// Whether there is, or may be, something at its platform.
    pub fn is_made(&self) -> bool {
        self.vmid.is_some() || self.instance.is_some() || self.launch_job.is_some()
    }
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
        fn id<T: TryFrom<String, Error = &'static str>>(
            row: &PgRow,
            column: &str,
        ) -> sqlx::Result<Option<T>> {
            let id: Option<String> = row.try_get(column)?;
            let id = id.map(T::try_from).transpose();
            id.map_err(|error| sqlx::Error::Decode(error.into()))
        }
        Ok(Machine {
            system: row.try_get("system_id")?,
            platform: row.try_get("platform_id")?,
            platform_name: row.try_get("platform_name")?,
            kind: Kind::of_row(row, "platform_kind")?,
            cores: row.try_get("cores")?,
            memory_mib: row.try_get("memory_mib")?,
            data_gib: row.try_get("data_gib")?,
            image: row.try_get("image")?,
            vmid: checked(vmid.map(|vmid| Vmid::new(vmid.into())).transpose())?,
            instance: id(row, "instance_id")?,
            instance_type: id(row, "instance_type")?,
            launch_job: row.try_get("launch_job")?,
            address: checked(address.map(|address| address.parse()).transpose())?,
            os_volume: volume("os_volume")?,
            data_volume: volume("data_volume")?,
            leftovers: checked(leftovers.collect())?,
            unknown_disks: row.try_get("unknown_disks")?,
            data_ready: row.try_get("data_ready")?,
            wanted: row.try_get("wanted")?,
            power: row.try_get("power")?,
            power_since: row.try_get("power_since")?,
            failure: row.try_get("failure")?,
            restore_unfinished: row.try_get("restore_unfinished")?,
            seen_lock: row.try_get("seen_lock")?,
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
        "SELECT m.*, p.name AS platform_name, p.kind AS platform_kind,
                ARRAY(SELECT volume FROM leftovers l
                      WHERE l.system_id = m.system_id AND NOT is_gone AND dropped_at IS NULL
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
        "SELECT m.*, p.name AS platform_name, p.kind AS platform_kind,
                ARRAY(SELECT volume FROM leftovers l
                      WHERE l.system_id = m.system_id AND NOT is_gone AND dropped_at IS NULL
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

/// Whose systems to add up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Owner(Uuid),
    Platform(Uuid),
}

/// What systems take together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, FromRow, Serialize)]
pub struct InUse {
    /// All there are, also those that have no machine or cannot be used.
    pub systems: i64,
    /// Of every machine that is wanted to run, whether it does or not. So does
    /// what a failed creation left behind count, unless it was seen to be off or
    /// gone.
    pub cores: i64,
    /// Of the same ones.
    pub memory_mib: i64,
    /// Of all machines, stopped ones too.
    pub data_gib: i64,
}

/// The one place that says what counts, for users and platforms alike.
pub async fn taken(db: impl PgExecutor<'_>, by: By) -> Result<InUse> {
    let (owner, platform) = match by {
        By::Owner(owner) => (Some(owner), None),
        By::Platform(platform) => (None, Some(platform)),
    };
    sqlx::query_as(
        "SELECT count(*) AS systems,
                coalesce(sum(cores) FILTER (WHERE counts), 0) AS cores,
                coalesce(sum(memory_mib) FILTER (WHERE counts), 0) AS memory_mib,
                coalesce(sum(data_gib), 0) AS data_gib
         FROM (SELECT m.cores, m.memory_mib, m.data_gib,
                      m.wanted = 'running'
                      OR NOT m.data_ready AND num_nonnulls(m.vmid, m.instance_id, m.launch_job) > 0
                         AND (m.power IS NULL OR m.power = 'running') AS counts
               FROM systems s LEFT JOIN machines m ON m.system_id = s.id
               WHERE s.owner_id = $1 OR m.platform_id = $2) AS each",
    )
    .bind(owner)
    .bind(platform)
    .fetch_one(db)
    .await
    .context("cannot add up what systems take")
}

fn has_room(used: i64, more: i32, most: i32) -> bool {
    used + i64::from(more) <= i64::from(most)
}

/// Whether so much more may run on the platform, and `owner` may have it. Fails
/// as a conflict if not. Locks the owner's row and then the platform's, so that
/// this stays true until `tx` ends; lock no platform and no system before,
/// unless you have locked the owner. Every machine that is wanted to run counts:
/// call this before the one it is for is. For a new system, call [`admit_data`]
/// too.
pub async fn admit(
    tx: &mut Transaction<'_, Postgres>,
    platform: Uuid,
    owner: Uuid,
    needs: Needs,
) -> Result<(), ApiError> {
    // Their systems may be on several platforms, so that the lock on one is not
    // enough. Whoever makes a change for a request has it already.
    users::lock_rows(tx, &[owner]).await?;
    let platform = platforms::find_for_update(tx, platform).await?;
    let limits = limits::of(&mut **tx, owner).await?;
    let used = taken(&mut **tx, By::Owner(owner)).await?;
    let most = limits.max_systems;
    if needs.new_system && !has_room(used.systems, 1, most) {
        let plural = if most == 1 { "" } else { "s" };
        return Err(ApiError::Conflict(format!(
            "you may have at most {most} system{plural}, also counting those that are stopped or \
             failed; delete one first"
        )));
    }
    let running = |most: &dyn Display, what: &str| {
        ApiError::Conflict(format!(
            "your running systems may have at most {most} {what} together; stop another one first"
        ))
    };
    if !has_room(used.cores, needs.cores, limits.max_cores) {
        return Err(running(&limits.max_cores, "processor cores"));
    }
    if !has_room(used.memory_mib, needs.memory_mib, limits.max_memory_mib) {
        let most = limits.max_memory_mib;
        return Err(running(&in_gb(most), "of memory"));
    }
    let used = taken(&mut **tx, By::Platform(platform.id)).await?;
    if !has_room(used.cores, needs.cores, platform.max_running_cores) {
        return Err(full("processor cores"));
    }
    if !has_room(
        used.memory_mib,
        needs.memory_mib,
        platform.max_running_memory_mib,
    ) {
        return Err(full("memory"));
    }
    Ok(())
}

/// As the page writes it, and most people say it: 1 GB are 1024 MiB.
fn in_gb(mib: i32) -> String {
    let tenths = (f64::from(mib) / 102.4).round();
    format!("{} GB", tenths / 10.0)
}

fn full(what: &str) -> ApiError {
    ApiError::Conflict(format!(
        "the platform has not enough {what} left for this; try again when other systems are stopped"
    ))
}

/// Whether `owner` may have a new data disk of this size, and the platform has
/// room for it. Fails as a conflict if not. Call [`admit`] before, which locks
/// both.
pub async fn admit_data(
    tx: &mut Transaction<'_, Postgres>,
    platform: &Platform,
    owner: Uuid,
    data_gib: i32,
) -> Result<(), ApiError> {
    let most = limits::of(&mut **tx, owner).await?.max_data_gib;
    let used = taken(&mut **tx, By::Owner(owner)).await?;
    if !has_room(used.data_gib, data_gib, most) {
        return Err(ApiError::Conflict(format!(
            "your systems may have at most {most} GB of data disks together, also counting those \
             that are stopped or failed; delete one first"
        )));
    }
    let Some(most) = platform.max_data_gib else {
        return Ok(());
    };
    let used = taken(&mut **tx, By::Platform(platform.id)).await?;
    if !has_room(used.data_gib, data_gib, most) {
        return Err(ApiError::Conflict(
            "the platform has not enough disk space left for this; ask an administrator".into(),
        ));
    }
    Ok(())
}

/// Gives a new system a machine that is wanted to run, with the lowest address
/// that no system in the same network has, whatever its platform gives out now.
/// The caller has locked the platform's row, with [`admit`], and called
/// [`admit_data`].
pub async fn add(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    platform: &Platform,
    size: &Size,
) -> Result<(), ApiError> {
    let platform = match platform.of_kind() {
        OfKind::Proxmox(platform) => platform,
        OfKind::Aws(platform) => return add_at_aws(tx, system, &platform, size).await,
    };
    let address = match &platform.network.addressing {
        Addressing::Dhcp => None,
        Addressing::Static(range) => {
            let others = platforms::neighbours(tx, &platform).await?;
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
             (system_id, platform_id, cores, memory_mib, data_gib, image, address, wanted,
              template_vmid)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'running', $8)",
    )
    .bind(system)
    .bind(platform.id)
    .bind(size.cores)
    .bind(size.memory_mib)
    .bind(size.data_gib)
    .bind(&platform.image)
    .bind(address)
    .bind(platform.template_vmid.as_i32())
    .execute(&mut **tx)
    .await
    .context("cannot add a machine")?;
    // Nobody gets this one. If the owner disconnects the system before it has a
    // machine, this is what is gone then: see `systems::is_let_in`.
    systems::new_enrolment(tx, system).await?;
    Ok(())
}

/// Its address is AWS's business, and changes with each start.
async fn add_at_aws(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    platform: &AwsPlatform,
    size: &Size,
) -> Result<(), ApiError> {
    if !platforms::aws::is_in_order(platform) {
        return Err(ApiError::Conflict(
            "the settings or sizes of this platform were changed, or something was found to be \
             wrong with them: an administrator has to check it first"
                .into(),
        ));
    }
    sqlx::query(
        "INSERT INTO machines
             (system_id, platform_id, cores, memory_mib, data_gib, image, wanted, instance_type)
         VALUES ($1, $2, $3, $4, $5, $6, 'running', $7)",
    )
    .bind(system)
    .bind(platform.id)
    .bind(size.cores)
    .bind(size.memory_mib)
    .bind(size.data_gib)
    .bind(&platform.image)
    .bind(&size.instance_type)
    .execute(&mut **tx)
    .await
    .context("cannot add a machine")?;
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
    /// It goes back to a snapshot.
    Restoring,
    /// Its terminals have ended, and updates are being installed.
    Updating,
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
            SystemState::Restoring => "restoring",
            SystemState::Updating => "updating",
            SystemState::Deleting => "deleting",
            SystemState::Failed => "failed",
        }
    }
}

/// Whether the system can be used while this is done with it, as if there were no job.
fn is_in_nobodys_way(job: &Job) -> bool {
    set_up::is_for(job)
        || matches!(job.kind, JobKind::Snapshot | JobKind::DropSnapshot)
        || job.kind == JobKind::Update && !update::is_in_the_way(job)
}

/// What a system with this machine does. `job` is its unfinished one.
pub fn state(
    machine: &Machine,
    job: Option<&Job>,
    connected: bool,
    now: DateTime<Utc>,
) -> SystemState {
    let job = job.filter(|job| !is_in_nobodys_way(job));
    if let Some(job) = job {
        return match job.kind {
            JobKind::Create => SystemState::Creating,
            JobKind::Start => SystemState::Starting,
            JobKind::Stop => SystemState::Stopping,
            JobKind::Rebuild => SystemState::Rebuilding,
            JobKind::Restore if restore::is_starting(job) => SystemState::Starting,
            JobKind::Restore => SystemState::Restoring,
            JobKind::Update => SystemState::Updating,
            JobKind::Delete => SystemState::Deleting,
            // Not asked for these.
            JobKind::SetUp | JobKind::Snapshot | JobKind::DropSnapshot => SystemState::Running,
        };
    }
    let is_new = machine
        .power_since
        .is_some_and(|since| now - since < CONNECTS_WITHIN);
    match machine.power {
        _ if machine.failure.is_some() || machine.restore_unfinished => SystemState::Failed,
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
    /// How long one try to destroy what a rebuild has left may take.
    pub clean_up: Duration,
    /// How long the workspace may take to come up. Its image is pulled then.
    pub workspace: Duration,
    /// How long the set-up terminal is waited for while the system cannot be
    /// asked for it.
    pub set_up: Duration,
    /// How long a VM that is to be removed may be out of sight, or not as it was
    /// left, before it is left alone.
    pub unproven: Duration,
    /// How long Proxmox must have been out of reach, without a break, before an
    /// admin can have a system forgotten that is still being deleted.
    pub away: Duration,
    /// How long a job keeps its place among those that run while it waits for a
    /// task at Proxmox. Then it lets others go first, and looks again later.
    pub task_most: Duration,
    /// How long a job for a snapshot waits while Proxmox has the VM locked, such as for a
    /// backup. Then it ends without having done anything.
    pub lock: Duration,
    /// How long a system that was switched off to go back, and did not, waits for that lock
    /// to be started again. A backup may take hours, and while there is a lock its owner
    /// could neither start nor delete it anyway.
    pub busy: Duration,
    /// How long after the call to go back a VM without a lock proves that no disk was
    /// touched. Later somebody may have taken the lock away.
    pub untouched: Duration,
    /// How often AWS is asked about a machine that should run, while it is waited for in
    /// other ways.
    pub watch: Duration,
    /// How long after a change AWS may show a machine as it was before.
    pub settles: Duration,
    /// How long after the first sending the same launch may be sent again. AWS forgets it
    /// some time later, and would make a second machine.
    pub resend: Duration,
    /// How long after it was put together a launch may be sent for the first time.
    pub order: Duration,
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
            clean_up: minutes(2),
            workspace: minutes(19),
            set_up: minutes(5),
            unproven: minutes(10),
            away: minutes(10),
            task_most: minutes(1),
            lock: minutes(10),
            busy: minutes(12 * 60),
            untouched: Duration::from_secs(30),
            watch: Duration::from_secs(15),
            settles: minutes(1),
            resend: minutes(8),
            // Less than the token in it is good for.
            order: minutes(15),
        }
    }
}
