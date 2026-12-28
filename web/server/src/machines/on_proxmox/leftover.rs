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
//! **Proxmox gives the name of a volume that is gone to the next one**, and that
//! may be somebody's work. So a name that was once seen to be gone is never
//! dropped again. Each drop is noted before it is sent, with the digest of the
//! configuration that it is for: if nobody hears what became of it, the volume is
//! still the same only if that digest is. In doubt it is left, and an admin is
//! told. Each leftover is looked at every minute, however long the next try waits.
//!
//! The VM is protected again before a row goes, so that a crash in between is put
//! right by the next try.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::work::{unknown_disk, Place};
use crate::error::ApiError;
use crate::jobs::{self, StepError};
use crate::machines::work::MachineWork;
use crate::machines::Machine;
use crate::proxmox::{Change, Marks, NotOurs, Owned, PveError, TaskState, VmConfig, VolumeId};
use crate::systems::{self, State, SystemId};
use crate::AppState;

const EVERY: Duration = Duration::from_secs(60);
/// The wait after a failure, doubled each time up to the second.
const TRY_AGAIN: Duration = Duration::from_secs(60);
const TRY_AGAIN_MOST: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a try has the VM to itself, counted from its last sign of life and
/// anew before each change. More than such a call may take and may have an effect
/// after that, and what the owner waits for at most if this process dies.
const LEASE: Duration = Duration::from_secs(60);
const RENEW: Duration = Duration::from_secs(15);
/// How long after a drop that nobody heard of the same digest says that the volume
/// is the same. Somebody could remove the disk by hand and put another into the
/// slot, with a configuration that reads like the first; not so soon.
const SURE: Duration = Duration::from_secs(5 * 60);
/// How long a look may take that changes nothing.
const LOOK: Duration = Duration::from_secs(30);
/// How long the question for the lease may take. It stands between the last look
/// at the VM and a call that cannot be undone, and without an answer that is not
/// made.
const ASK: Duration = Duration::from_secs(5);
/// Like that of a job, this is within what the service has to stop.
const GIVE_BACK: Duration = Duration::from_secs(2);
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

/// Finds out which leftovers the VM still has if a drop was sent of which nobody
/// heard, and gives `machine` with those. The digest is still the same, and not
/// for long: it is the leftover. Otherwise the volume is taken for gone, and what
/// has its name for somebody else's.
///
/// For whoever has the VM to itself and has just looked at it: a clean-up, by the
/// `token` of its lease, or a job. Everybody who destroys or judges the VM's disks
/// begins with this. Until then a volume in doubt is not in `machine.leftovers`.
pub(in crate::machines) async fn settle(
    pool: &PgPool,
    machine: &Machine,
    config: &VmConfig,
    token: Option<Uuid>,
) -> Result<Machine> {
    let there: Vec<&str> = config.unused.values().map(VolumeId::as_str).collect();
    let settled: Vec<(String, bool, bool)> = sqlx::query_as(
        "UPDATE leftovers l SET dropped_at = NULL, dropped_since = NULL,
             is_gone = NOT (l.volume = ANY($2) AND (l.dropped_at IS NULL OR l.dropped_at = $3
                 AND l.dropped_since > clock_timestamp() - make_interval(secs => $4)))
         FROM leftovers old
         WHERE l.system_id = $1 AND NOT l.is_gone
             AND (l.dropped_at IS NOT NULL OR l.volume <> ALL($2))
             AND (l.lease_until IS NULL OR l.lease_until <= clock_timestamp() OR l.lease = $5)
             AND old.system_id = l.system_id AND old.volume = l.volume
         RETURNING l.volume, l.is_gone, old.dropped_at IS NOT NULL",
    )
    .bind(machine.system)
    .bind(&there)
    .bind(config.digest.as_str())
    .bind(SURE.as_secs_f64())
    .bind(token)
    .fetch_all(pool)
    .await
    .context("cannot save what became of a leftover")?;
    let mut machine = machine.clone();
    for (volume, is_gone, was_dropped) in settled {
        let volume = VolumeId::new(volume)?;
        machine.leftovers.retain(|other| *other != volume);
        if !is_gone {
            machine.leftovers.push(volume);
            continue;
        }
        if was_dropped && there.contains(&volume.as_str()) {
            tracing::error!(
                "system {}: Proxmox was asked to destroy the disk {volume} that a rebuild has \
                 left, and it is not certain that the one of this name is still that. It is left \
                 as it is: look whose it is",
                machine.system.0
            );
        }
    }
    Ok(machine)
}

async fn is_in_doubt(db: impl PgExecutor<'_>, system: SystemId) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM leftovers
             WHERE system_id = $1 AND NOT is_gone AND dropped_at IS NOT NULL)",
    )
    .bind(system)
    .fetch_one(db)
    .await
    .context("cannot look for a drop")
}

/// Whether somebody cleans up the system's VM right now. The caller has locked the
/// system.
pub(in crate::machines) async fn is_under_way(
    db: impl PgExecutor<'_>,
    system: SystemId,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM leftovers
             WHERE system_id = $1 AND lease_until > clock_timestamp())",
    )
    .bind(system)
    .fetch_one(db)
    .await
    .context("cannot look for a clean-up")
}

/// Sees to what is due once a minute and whenever `AppState::wake_leftovers` is
/// told, and looks at the rest every minute, until `AppState::stopping`. Returns
/// once it has given back what it had, which does not take long.
pub async fn run(state: AppState) {
    let tries = async {
        while !state.stopping.is_cancelled() {
            try_all(&state).await;
            tokio::select! {
                () = sleep(EVERY) => {}
                () = state.wake_leftovers.notified() => {}
                () = state.stopping.cancelled() => {}
            }
        }
    };
    // On their own, since a try may take longer. They can be dropped at any time.
    let looks = async {
        loop {
            look_at_all(&state).await;
            sleep(EVERY).await;
        }
    };
    let looks = async {
        tokio::select! {
            () = state.stopping.cancelled() => {}
            () = looks => {}
        }
    };
    tokio::join!(tries, looks);
}

/// One look at each that waits, and one try of each that is due.
pub async fn once(state: &AppState) {
    look_at_all(state).await;
    try_all(state).await;
}

/// Forgets what is gone, and changes no VM. For those that are not tried now, and
/// for systems whose VM has a disk that nobody knows.
async fn look_at_all(state: &AppState) {
    let query = sqlx::query_as(
        "SELECT m.system_id, clock_timestamp() FROM machines m
         WHERE m.unknown_disks <> '[]' OR EXISTS (SELECT 1 FROM leftovers l
             WHERE l.system_id = m.system_id
                 AND l.not_before NOT BETWEEN clock_timestamp() - make_interval(secs => $1)
                     AND clock_timestamp())",
    );
    let found = query.bind(EVERY.as_secs_f64()).fetch_all(&state.pool).await;
    let systems: Vec<(SystemId, DateTime<Utc>)> = match found {
        Ok(systems) => systems,
        Err(error) => return tracing::error!("cannot look for leftovers: {error}"),
    };
    let each = systems.into_iter().map(|(system, since)| async move {
        let work = MachineWork(state.clone());
        match timeout(LOOK, work.forget_what_is_gone(system, since)).await {
            Ok(Ok(())) => {}
            // It is tried again soon, and Proxmox being away is known already.
            Ok(Err(Failure(reason))) => {
                tracing::debug!("system {}: cannot look for leftovers: {reason}", system.0)
            }
            Err(_) => tracing::debug!("system {}: looking for leftovers took too long", system.0),
        }
    });
    let each = futures_util::stream::iter(each);
    each.for_each_concurrent(AT_ONCE, |one| one).await;
}

async fn try_all(state: &AppState) {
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
            if state.stopping.is_cancelled() {
                return;
            }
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
        .bind(LEASE.as_secs_f64())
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
    /// What the call may do is noted: `opens`, that it takes the protection away,
    /// and `dropped_at`, that it drops the volume.
    ///
    /// Nothing else may wait between the look at the VM and the call. `configure`
    /// sees to the rest right before it: the look is not older than
    /// [`crate::proxmox::PROOF_VALID`], and by its digest Proxmox refuses the call if
    /// anything in the configuration has changed since.
    async fn is_good(&self, opens: bool, dropped_at: Option<String>) -> Result<bool> {
        let asked = sqlx::query(
            "UPDATE leftovers SET is_open = is_open OR $3,
                 dropped_at = coalesce($4, dropped_at),
                 dropped_since = CASE WHEN $4 IS NULL THEN dropped_since
                     ELSE clock_timestamp() END,
                 lease_until = clock_timestamp() + make_interval(secs => $2)
             WHERE lease = $1 AND lease_until > clock_timestamp()",
        )
        .bind(self.token)
        .bind(LEASE.as_secs_f64())
        .bind(opens)
        .bind(dropped_at)
        .execute(&self.pool);
        let context = "cannot look whether a clean-up may go on";
        let done = timeout(ASK, asked).await.context(context)?;
        let done = done.context(context)?;
        Ok(done.rows_affected() == 1)
    }

    /// The drop had no effect, and will have none.
    async fn not_dropped(&self) -> Result<()> {
        sqlx::query(
            "UPDATE leftovers SET dropped_at = NULL, dropped_since = NULL WHERE lease = $1",
        )
        .bind(self.token)
        .execute(&self.pool)
        .await
        .context("cannot save that a leftover was not dropped")?;
        Ok(())
    }

    /// From now on the volume is not touched, also if there is one of its name.
    async fn is_gone_now(&self) -> Result<()> {
        sqlx::query("UPDATE leftovers SET is_gone = true WHERE lease = $1")
            .bind(self.token)
            .execute(&self.pool)
            .await
            .context("cannot save that a leftover is gone")?;
        Ok(())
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
                 lease_until = CASE WHEN $6 THEN NULL
                     ELSE clock_timestamp() + make_interval(secs => $7) END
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
        .bind(LEASE.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
        .context("cannot save why a leftover is still there")?;
        Ok(before.is_some_and(|before| before.as_deref() != Some(reason)))
    }
}

/// Keeps the lease for as long as this is asked for.
async fn keep(pool: &PgPool, token: Uuid) {
    loop {
        sleep(RENEW).await;
        let renewed = sqlx::query(
            "UPDATE leftovers SET lease_until = clock_timestamp() + make_interval(secs => $2)
             WHERE lease = $1 AND lease_until > clock_timestamp()",
        )
        .bind(token)
        .bind(LEASE.as_secs_f64())
        .execute(pool);
        // Whether it is still good is asked before each change.
        if let Ok(Err(error)) = timeout(ASK, renewed).await {
            tracing::warn!("cannot keep a clean-up's lease: {error}");
        }
    }
}

/// For the end of the service: the next one, or a job, can begin at once.
async fn give_back(pool: &PgPool, token: Uuid, is_open: bool) {
    let update = sqlx::query(
        "UPDATE leftovers SET lease = NULL, lease_until = NULL, is_open = $2 WHERE lease = $1",
    )
    .bind(token)
    .bind(is_open)
    .execute(pool);
    // If this fails, the lease runs out by itself.
    if !matches!(timeout(GIVE_BACK, update).await, Ok(Ok(_))) {
        tracing::warn!("cannot give back a clean-up's lease");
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
    let (token, longest) = (lease.token, state.machine_timing.clean_up);
    // Whether a call was made that may still take effect.
    let is_calling = AtomicBool::new(false);
    let tried = tokio::select! {
        tried = timeout(longest, work.clean_up(&lease, &mut is_open, &is_calling)) => tried,
        () = keep(&state.pool, token) => return Ok(()),
        () = state.stopping.cancelled() => {
            if !is_calling.load(Ordering::Relaxed) {
                give_back(&state.pool, token, is_open).await;
            }
            return Ok(());
        }
    };
    let is_over = !is_calling.load(Ordering::Relaxed);
    match tried.unwrap_or_else(|_| Err(Failure::new("it took too long"))) {
        Ok(()) => lease.done().await?,
        Err(Failure(mut reason)) => {
            if is_open {
                reason.push_str("; the VM may be without its protection in Proxmox until then");
            }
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
    async fn clean_up(
        &self,
        lease: &Lease,
        is_open: &mut bool,
        is_calling: &AtomicBool,
    ) -> Result<(), Failure> {
        let state = self.state();
        let active = systems::enrolled(&state.pool, lease.system, None).await;
        if let Some((credential, State::Active)) = active.map_err(ApiError::from)? {
            // The rebuild tells it so too, unless the database was away for long.
            state.hub.activate(lease.system, credential);
        }
        let mut machine = self.machine(lease.system).await?;
        let place = self.place(&machine).await?;
        let mut failure: Option<Failure> = None;
        for _ in 0..MOST_LOOKS {
            let owned = match self.look_at(&place).await {
                Ok(owned) => owned,
                Err(error) => return Err(failure.unwrap_or(error)),
            };
            let config = owned.config();
            *is_open = !config.is_protected;
            let mut unused = config.unused.iter();
            let slot = unused.find(|(_, unused)| **unused == lease.volume);
            let settled = settle(&state.pool, &machine, config, Some(lease.token)).await;
            machine = settled.map_err(ApiError::from)?;
            let is_gone = !machine.leftovers.contains(&lease.volume);
            if is_gone && slot.is_some() {
                self.save_unknown(&machine, None, config).await?;
            }
            let slot = slot.filter(|_| !is_gone);
            // Any change would make it.
            if config.has_pending_disk() {
                let error = "a change to one of the machine's disks is pending, and any other \
                             would make it: complete or revert it in Proxmox";
                return Err(failure.unwrap_or(Failure::new(error)));
            }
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
            let is_drop = matches!(change, Change::DropUnused { .. });
            is_calling.store(true, Ordering::Relaxed);
            let changed = self.change_vm(lease, &place, &owned, change).await;
            is_calling.store(false, Ordering::Relaxed);
            match changed {
                Ok(()) if is_drop => {
                    // Whatever has the name at the next look came after it.
                    machine.leftovers.retain(|other| *other != lease.volume);
                    lease.is_gone_now().await.map_err(ApiError::from)?;
                }
                Ok(()) => {}
                Err(error) => _ = failure.get_or_insert(error),
            }
        }
        let error = "the machine's configuration changes all the time";
        Err(failure.unwrap_or(Failure::new(error)))
    }

    /// Asked for since `since`, by the database's clock.
    async fn forget_what_is_gone(
        &self,
        system: SystemId,
        since: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let pool = &self.state().pool;
        let machine = self.machine(system).await?;
        let Place { proxmox, expected } = self.place(&machine).await?;
        let owned = proxmox.prove(&expected, Marks::Tags).await?;
        let config = owned.config();
        let there: Vec<&str> = config.unused.values().map(VolumeId::as_str).collect();
        // One that was added since may be missing in what was looked at. And if
        // the VM is not protected, that has to be put right before the row goes.
        let context = "cannot forget what a rebuild had left";
        let forgotten = sqlx::query(
            "DELETE FROM leftovers WHERE system_id = $1 AND volume <> ALL($2) AND since < $3
                 AND $4 AND (lease_until IS NULL OR lease_until <= clock_timestamp())",
        )
        .bind(system)
        .bind(&there)
        .bind(since)
        .bind(config.is_protected);
        let forgotten = forgotten.execute(pool).await.context(context);
        forgotten.map_err(ApiError::from)?;
        let noted = sqlx::query(
            "UPDATE leftovers SET is_gone = true, not_before = clock_timestamp()
             WHERE system_id = $1 AND volume <> ALL($2) AND since < $3 AND NOT is_gone
                 AND (lease_until IS NULL OR lease_until <= clock_timestamp())",
        )
        .bind(system)
        .bind(&there)
        .bind(since);
        let noted = noted.execute(pool).await.context(context);
        noted.map_err(ApiError::from)?;
        // While a job is at work, its own disks may be among them.
        // And while it is in doubt what became of a drop, nobody can say.
        let was_busy = jobs::was_busy(pool, system, since).await;
        let is_in_doubt = is_in_doubt(pool, system).await;
        if !was_busy.map_err(ApiError::from)? && !is_in_doubt.map_err(ApiError::from)? {
            let machine = self.machine(system).await?;
            self.save_unknown(&machine, None, config).await?;
        }
        Ok(())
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
        let is_drop = matches!(change, Change::DropUnused { .. });
        let digest = is_drop.then(|| owned.config().digest.to_string());
        let is_good = lease.is_good(opens, digest).await;
        if !is_good.map_err(ApiError::from)? {
            return Err(Failure::new("internal error"));
        }
        let changes = [change];
        let task = match place.proxmox.configure(owned, &changes).await {
            Ok(None) => return Ok(()),
            Ok(Some(task)) => task,
            Err(error) => {
                match super::work::is_answer(error) {
                    false => sleep(timing.unanswered).await,
                    true if is_drop => lease.not_dropped().await.map_err(ApiError::from)?,
                    true => {}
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
