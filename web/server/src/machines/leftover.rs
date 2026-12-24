//! Destroys the OS disks that rebuilds have left: the old one, or the new one of
//! a rebuild that went back.
//!
//! The system is in use meanwhile, and does not need this to work. So it is no
//! job: it does not keep the owner from asking for one, waits longer after each
//! failure, and only an admin is told. It never runs together with a job of the
//! system: it begins only while there is none, with the system locked, as
//! whoever adds one has it, and jobs are not run while it has its lease.
//!
//! **Only a volume with a row in `leftovers` is destroyed**, by its exact name
//! and from an unused slot. Rebuilds add the row for a disk that was the
//! system's, or that they have seen to be their own copy.
//!
//! The VM is protected again before a row goes, so that a crash in between is put
//! right by the next try.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::work::{unknown_disk, MachineWork, Place};
use super::Machine;
use crate::error::ApiError;
use crate::jobs::StepError;
use crate::proxmox::{Change, Marks, NotOurs, Owned, PveError, TaskState, VmConfig, VolumeId};
use crate::systems::{self, State, SystemId};
use crate::AppState;

const EVERY: Duration = Duration::from_secs(60);
/// The wait after a failure, doubled each time up to the second.
const TRY_AGAIN: Duration = Duration::from_secs(60);
const TRY_AGAIN_MOST: Duration = Duration::from_secs(24 * 60 * 60);
/// How long one try may take.
const LONGEST: Duration = Duration::from_secs(2 * 60);
/// What must be left of the lease before a call: more than until it is made, for
/// which the proof has to be good still, and what it can take then.
const MARGIN: Duration = Duration::from_secs(45);
/// How long the question for the lease may take. It stands between the last look
/// at the VM and a call that cannot be undone, and without an answer that is not
/// made.
const ASK: Duration = Duration::from_secs(5);
/// How many systems are seen to together.
const AT_ONCE: usize = 4;
/// How many looks a try has. A good one needs four.
const MOST_LOOKS: usize = 10;

/// One that is still there, for an admin.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Leftover {
    #[sqlx(rename = "system_id")]
    pub system: SystemId,
    pub volume: String,
    pub since: DateTime<Utc>,
    /// Why the last try failed.
    pub error: Option<String>,
}

/// Those of these systems.
pub async fn of(
    db: impl PgExecutor<'_>,
    systems: &[SystemId],
) -> Result<HashMap<SystemId, Vec<Leftover>>> {
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let found: Vec<Leftover> = sqlx::query_as(
        "SELECT system_id, volume, since, error FROM leftovers
         WHERE system_id = ANY($1) ORDER BY since, volume",
    )
    .bind(ids)
    .fetch_all(db)
    .await
    .context("cannot look up leftovers")?;
    let mut all: HashMap<SystemId, Vec<Leftover>> = HashMap::new();
    for leftover in found {
        all.entry(leftover.system).or_default().push(leftover);
    }
    Ok(all)
}

/// Has the volume destroyed from now on. Tell `AppState::wake_leftovers` once
/// `tx` is committed.
pub(super) async fn add(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    volume: &VolumeId,
) -> Result<()> {
    sqlx::query("INSERT INTO leftovers (system_id, volume) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(system)
        .bind(volume.as_str())
        .execute(&mut **tx)
        .await
        .context("cannot save what a rebuild has left")?;
    Ok(())
}

/// Forgets those that the VM does not have any more: Proxmox gives the name of a
/// volume that is gone to the next one. Only for a job that has looked at the VM.
pub(super) async fn forget_gone(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    config: &VmConfig,
) -> Result<()> {
    let there: Vec<&str> = config.unused.values().map(VolumeId::as_str).collect();
    sqlx::query("DELETE FROM leftovers WHERE system_id = $1 AND volume <> ALL($2)")
        .bind(system)
        .bind(there)
        .execute(&mut **tx)
        .await
        .context("cannot forget what a rebuild had left")?;
    Ok(())
}

/// Sees to what is due once a minute and whenever `AppState::wake_leftovers` is
/// told, until `stopping`. It can be dropped at any time.
pub async fn run(state: AppState, stopping: CancellationToken) {
    let work = async {
        loop {
            once(&state).await;
            tokio::select! {
                () = sleep(EVERY) => {}
                () = state.wake_leftovers.notified() => {}
            }
        }
    };
    tokio::select! {
        () = stopping.cancelled() => {}
        () = work => {}
    }
}

/// Tries each that is due once.
pub async fn once(state: &AppState) {
    let due = match due(&state.pool).await {
        Ok(due) => due,
        Err(error) => return tracing::error!("{error:#}"),
    };
    let mut systems: Vec<(SystemId, Vec<VolumeId>)> = Vec::new();
    for (system, volume) in due {
        match systems.last_mut() {
            Some((last, volumes)) if *last == system => volumes.push(volume),
            _ => systems.push((system, vec![volume])),
        }
    }
    let each = systems.into_iter().map(|(system, volumes)| async move {
        for volume in volumes {
            if let Err(error) = try_one(state, system, &volume).await {
                tracing::error!("{error:#}");
            }
        }
    });
    let each = futures_util::stream::iter(each);
    each.for_each_concurrent(AT_ONCE, |one| one).await;
}

async fn due(pool: &PgPool) -> Result<Vec<(SystemId, VolumeId)>> {
    let due: Vec<(SystemId, String)> = sqlx::query_as(
        "SELECT system_id, volume FROM leftovers WHERE not_before <= clock_timestamp()
         ORDER BY system_id, since, volume",
    )
    .fetch_all(pool)
    .await
    .context("cannot look for leftovers")?;
    due.into_iter()
        .map(|(system, volume)| Ok((system, VolumeId::new(volume)?)))
        .collect()
}

/// The right to change the system's VM, for a while.
struct Lease {
    pool: PgPool,
    system: SystemId,
    volume: VolumeId,
    token: Uuid,
    /// Whether an earlier try may have left the VM without its protection.
    was_open: bool,
}

impl Lease {
    /// `None` if a job of the system is not finished, or somebody else is at it.
    async fn take(pool: &PgPool, system: SystemId, volume: &VolumeId) -> Result<Option<Lease>> {
        let context = "cannot begin to clean up";
        let token = Uuid::new_v4();
        let mut tx = pool.begin().await.context(context)?;
        // Whoever adds a job has it locked too, so either is seen by the other.
        systems::lock(&mut tx, system).await?;
        let taken: Option<bool> = sqlx::query_scalar(
            "UPDATE leftovers SET lease = $3,
                 lease_until = clock_timestamp() + make_interval(secs => $4)
             WHERE system_id = $1 AND volume = $2 AND not_before <= clock_timestamp()
                 AND NOT EXISTS (SELECT 1 FROM jobs WHERE system_id = $1 AND state = 'waiting')
                 AND NOT EXISTS (SELECT 1 FROM leftovers
                     WHERE system_id = $1 AND lease_until > clock_timestamp())
             RETURNING is_open",
        )
        .bind(system)
        .bind(volume.as_str())
        .bind(token)
        .bind((LONGEST + MARGIN).as_secs_f64())
        .fetch_optional(&mut *tx)
        .await
        .context(context)?;
        tx.commit().await.context(context)?;
        Ok(taken.map(|was_open| Lease {
            pool: pool.clone(),
            system,
            volume: volume.clone(),
            token,
            was_open,
        }))
    }

    /// Whether a call that is made now ends before a job can begin. Asked before
    /// each one that changes something, since this process may have slept.
    /// `opens`: it takes the protection away, which is noted.
    ///
    /// Nothing else may wait between the look at the VM and the call. `configure`
    /// sees to the rest right before it: the look is not older than
    /// [`crate::proxmox::PROOF_VALID`], and by its digest Proxmox refuses the call if
    /// anything in the configuration has changed since.
    async fn is_good(&self, opens: bool) -> Result<bool> {
        let asked = sqlx::query(
            "UPDATE leftovers SET is_open = is_open OR $3
             WHERE lease = $1 AND lease_until > clock_timestamp() + make_interval(secs => $2)",
        )
        .bind(self.token)
        .bind(MARGIN.as_secs_f64())
        .bind(opens)
        .execute(&self.pool);
        let context = "cannot look whether a clean-up may go on";
        let done = timeout(ASK, asked).await.context(context)?;
        let done = done.context(context)?;
        Ok(done.rows_affected() == 1)
    }

    /// The volume is gone, and the VM is protected.
    async fn done(&self) -> Result<()> {
        sqlx::query("DELETE FROM leftovers WHERE lease = $1")
            .bind(self.token)
            .execute(&self.pool)
            .await
            .context("cannot save that a leftover is gone")?;
        Ok(())
    }

    /// Says whether the reason is a new one. `is_over`: no call of this can take
    /// effect any more, so others may begin at once.
    /// `is_open`: the VM may be without its protection, which does not wait longer
    /// each time.
    async fn failed(&self, reason: &str, is_open: bool, is_over: bool) -> Result<bool> {
        let before: Option<Option<String>> = sqlx::query_scalar(
            "UPDATE leftovers l SET error = $2, tries = l.tries + 1, is_open = $3,
                 not_before = clock_timestamp() + make_interval(secs =>
                     CASE WHEN $3 THEN $4 ELSE least($4 * 2::float8 ^ least(l.tries, 30), $5) END),
                 lease = CASE WHEN $6 THEN NULL ELSE l.lease END,
                 lease_until = CASE WHEN $6 THEN NULL ELSE l.lease_until END
             FROM leftovers old
             WHERE l.lease = $1 AND old.system_id = l.system_id AND old.volume = l.volume
             RETURNING old.error",
        )
        .bind(self.token)
        .bind(reason)
        .bind(is_open)
        .bind(TRY_AGAIN.as_secs_f64())
        .bind(TRY_AGAIN_MOST.as_secs_f64())
        .bind(is_over)
        .fetch_optional(&self.pool)
        .await
        .context("cannot save why a leftover is still there")?;
        Ok(before.is_some_and(|before| before.as_deref() != Some(reason)))
    }
}

/// Why it is still there. For an admin, and written in this service.
struct Failure(String);

impl Failure {
    fn new(reason: impl Into<String>) -> Failure {
        Failure(reason.into())
    }
}

impl From<NotOurs> for Failure {
    fn from(error: NotOurs) -> Failure {
        Failure::new(error.to_string())
    }
}

impl From<PveError> for Failure {
    fn from(error: PveError) -> Failure {
        NotOurs::from(error).into()
    }
}

impl From<ApiError> for Failure {
    fn from(error: ApiError) -> Failure {
        tracing::error!("cannot clean up: {error:?}");
        Failure::new("internal error")
    }
}

impl From<StepError> for Failure {
    fn from(error: StepError) -> Failure {
        let (StepError::Retry(reason) | StepError::Fail(reason)) = error;
        Failure::new(reason)
    }
}

async fn try_one(state: &AppState, system: SystemId, volume: &VolumeId) -> Result<()> {
    let Some(lease) = Lease::take(&state.pool, system, volume).await? else {
        return Ok(());
    };
    let work = MachineWork(state.clone());
    // Until the VM was looked at, it is as an earlier try has left it.
    let mut is_open = lease.was_open;
    let tried = timeout(LONGEST, work.clean_up(&lease, &mut is_open)).await;
    let is_over = tried.is_ok();
    match tried.unwrap_or_else(|_| Err(Failure::new("it took too long"))) {
        Ok(()) => lease.done().await?,
        Err(Failure(reason)) => {
            if lease.failed(&reason, is_open, is_over).await? {
                tracing::error!(
                    "system {}: the disk {volume} that a rebuild has left cannot be destroyed so \
                     far: {reason}",
                    system.0
                );
            }
        }
    }
    // One may have been added meanwhile.
    state.wake_jobs.notify_one();
    Ok(())
}

impl MachineWork {
    /// One change after each look, until the volume is gone and the VM protected.
    /// After the first thing that is wrong only the protection is put back.
    async fn clean_up(&self, lease: &Lease, is_open: &mut bool) -> Result<(), Failure> {
        let state = self.state();
        let active = systems::enrolled(&state.pool, lease.system, None).await;
        if let Some((credential, State::Active)) = active.map_err(ApiError::from)? {
            // The rebuild tells it so too, unless the database was away for long.
            state.hub.activate(lease.system, credential);
        }
        let machine = self.machine(lease.system).await?;
        let place = self.place(&machine).await?;
        let mut failure: Option<Failure> = None;
        for _ in 0..MOST_LOOKS {
            let owned = match self.look_at(&place).await {
                Ok(owned) => owned,
                Err(error) => return Err(failure.unwrap_or(error)),
            };
            let config = owned.config();
            *is_open = !config.is_protected;
            // Any change would make it.
            if config.has_pending_disk() {
                let error = "a change to one of the machine's disks is pending";
                return Err(failure.unwrap_or(Failure::new(error)));
            }
            let mut unused = config.unused.iter();
            let slot = unused.find(|(_, unused)| **unused == lease.volume);
            if let (Some(_), None) = (slot, &failure) {
                failure = in_the_way(&place, &owned, &machine, &lease.volume)
                    .await
                    .err();
            }
            let change = match slot {
                Some(_) if failure.is_none() && config.is_protected => Change::Protection(false),
                Some((slot, volume)) if failure.is_none() => Change::DropUnused {
                    slot: slot.clone(),
                    volume: volume.clone(),
                },
                _ if !config.is_protected => Change::Protection(true),
                Some(_) => break,
                None => return Ok(()),
            };
            *is_open |= change == Change::Protection(false);
            if let Err(error) = self.change_vm(lease, &place, &owned, change).await {
                failure.get_or_insert(error);
            }
        }
        let error = "the machine's configuration changes all the time";
        Err(failure.unwrap_or(Failure::new(error)))
    }

    /// Once no task of the VM is under way and nobody has it locked.
    async fn look_at(&self, place: &Place) -> Result<Owned, Failure> {
        let Place { proxmox, expected } = place;
        while !proxmox
            .running_tasks(&expected.node, expected.vmid)
            .await?
            .is_empty()
        {
            sleep(self.state().machine_timing.task).await;
        }
        let owned = proxmox.prove(expected, Marks::Tags).await?;
        super::work::is_unlocked(owned.config())?;
        Ok(owned)
    }

    /// Makes one change, and waits until it can have no effect any more.
    async fn change_vm(
        &self,
        lease: &Lease,
        place: &Place,
        owned: &Owned,
        change: Change,
    ) -> Result<(), Failure> {
        let timing = self.state().machine_timing;
        let opens = change == Change::Protection(false);
        if !lease.is_good(opens).await.map_err(ApiError::from)? {
            return Err(Failure::new("internal error"));
        }
        let changes = [change];
        let task = match place.proxmox.configure(owned, &changes).await {
            Ok(None) => return Ok(()),
            Ok(Some(task)) => task,
            Err(error) => {
                if !super::work::is_answer(error) {
                    sleep(timing.unanswered).await;
                }
                return Err(error.into());
            }
        };
        loop {
            match place.proxmox.task(&place.expected.node, &task).await? {
                TaskState::Running => sleep(timing.task).await,
                TaskState::Ok => return Ok(()),
                TaskState::Failed { .. } => {
                    return Err(Failure::new("Proxmox refused it, and its log says why"))
                }
            }
        }
    }
}

/// Fails unless the system's own disks are where they should be, all others are
/// known, and nothing holds the volume.
async fn in_the_way(
    place: &Place,
    owned: &Owned,
    machine: &Machine,
    volume: &VolumeId,
) -> Result<(), Failure> {
    let config = owned.config();
    let own = [
        ("scsi0", &machine.os_volume),
        ("scsi1", &machine.data_volume),
    ];
    let is_so = own.iter().all(|(slot, own)| {
        own.is_some() && config.volume(slot) == own.as_ref() && own.as_ref() != Some(volume)
    });
    if !is_so || unknown_disk(machine, machine.os_volume.as_ref(), None, config).is_some() {
        return Err(Failure::new(
            "the machine's disks are not those it should have",
        ));
    }
    // Proxmox keeps what a snapshot has, but looks only once the VM is not
    // protected any more.
    match place.proxmox.has_snapshots(owned).await? {
        true => Err(Failure::new(
            "the machine has a snapshot: remove it in Proxmox",
        )),
        false => Ok(()),
    }
}
