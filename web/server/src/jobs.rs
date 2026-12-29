//! Slow work on systems, as jobs that survive a crash of the service.
//!
//! A job is a row, and a sequence of named steps that [`Work`] knows. Whoever
//! runs it holds a lease on it, by the database's clock. Every write names the
//! lease and changes nothing once that is no longer the job's. A step can end
//! at any point, when the process dies, the lease is lost or its time is up,
//! and is then run again: so each looks at the world before it acts.
//!
//! No transaction is open and no row is locked while a step runs.
//!
//! The database cannot hold back a call to somebody else. So every changing
//! one goes through [`Running::act_now`], and nobody goes on with a job while
//! such a call may still take effect.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::IpAddr;
use std::ops::{Deref, DerefMut};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::activity::{self, Actor, Entry, Outcome, Target};
use crate::error::ApiError;
use crate::machines::update;
use crate::systems::SystemId;
use crate::updates;

/// What a user is told when the reason is in the log only.
const INTERNAL: &str = "internal error";
/// How long giving a lease back may take.
const GIVE_BACK: Duration = Duration::from_secs(3);
/// The connections that jobs have for themselves. What a step does to other
/// tables is on the service's own.
const CONNECTIONS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(transparent)]
pub struct JobId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum JobKind {
    Create,
    Start,
    Stop,
    Rebuild,
    Delete,
    /// Runs the owner's repositories and script again.
    #[sqlx(rename = "setup")]
    SetUp,
    /// Takes a snapshot of the system.
    Snapshot,
    /// Goes back to one.
    Restore,
    #[sqlx(rename = "drop_snapshot")]
    DropSnapshot,
    /// Installs updates in the VM and in the workspace.
    Update,
}

impl JobKind {
    pub const ALL: [JobKind; 10] = [
        JobKind::Create,
        JobKind::Start,
        JobKind::Stop,
        JobKind::Rebuild,
        JobKind::Delete,
        JobKind::SetUp,
        JobKind::Snapshot,
        JobKind::Restore,
        JobKind::DropSnapshot,
        JobKind::Update,
    ];

    /// What the activity entry at the end is called.
    fn finished(self) -> &'static str {
        match self {
            JobKind::Create => "create_finished",
            JobKind::Start => "start_finished",
            JobKind::Stop => "stop_finished",
            JobKind::Rebuild => "rebuild_finished",
            JobKind::Delete => "delete_finished",
            JobKind::SetUp => "set_up_finished",
            JobKind::Snapshot => "snapshot_finished",
            JobKind::Restore => "restore_finished",
            JobKind::DropSnapshot => "drop_snapshot_finished",
            JobKind::Update => "update_finished",
        }
    }

    /// Whether it takes a snapshot, deletes one or goes back to one.
    pub(crate) fn is_for_snapshot(self) -> bool {
        matches!(
            self,
            JobKind::Snapshot | JobKind::Restore | JobKind::DropSnapshot
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
pub enum Phase {
    Forward,
    /// Undoing what was done, after a failure.
    Back,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: JobId,
    pub system: SystemId,
    pub kind: JobKind,
    pub phase: Phase,
    /// Empty until a worker has begun the job.
    pub step: String,
    /// What the steps noted. It must never hold a secret, unless that is sealed.
    pub data: Value,
    /// In [`Phase::Back`], why the job failed. Before, why the last try of
    /// this step did, if it did: that will be tried again.
    pub error: Option<String>,
    pub actor: Actor,
    /// When it was asked for, by the database's clock.
    pub created_at: DateTime<Utc>,
}

/// What a job can do, step by step.
pub trait Work: Send + Sync + 'static {
    fn first(&self, kind: JobKind, phase: Phase) -> &'static str;

    /// How long the job's step may take, with all its tries and the waits
    /// between them. After that the job goes back. `None`: tried for ever. So
    /// is a step of a job that goes back already or that cannot any more: then
    /// this only ends a try that takes so long.
    fn limit(&self, job: &Job) -> Option<Duration>;

    /// Runs the job's step once. This can be dropped at any `await`.
    fn run<'a>(&'a self, job: &'a mut Running) -> BoxFuture<'a, Result<Next, StepError>>;
}

/// What a step came to. `job.data` is saved with it.
pub struct Next {
    pub to: To,
    /// What the step did to other tables: committed together with the job, or
    /// not at all. Begin it last, and wait for nothing else while it is open.
    pub tx: Option<Transaction<'static, Postgres>>,
    /// Runs once that is committed, also if the answer to the commit is lost.
    /// It never runs if the process ends in between, or if the database cannot
    /// be asked for as long as a lease lasts.
    pub after: Option<Box<dyn FnOnce() + Send>>,
}

impl From<To> for Next {
    fn from(to: To) -> Next {
        Next {
            to,
            tx: None,
            after: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// Goes on with that step at once.
    Step(&'static str),
    /// The same, past the point of no return: from now on the job never goes
    /// back. `Fail` is the same as `Retry`, and limits only end single tries.
    StepForGood(&'static str),
    /// The same step again after this long. Others can run meanwhile.
    Again(Duration),
    /// The end of the job, or of going back.
    Done,
}

/// Both texts are for the user, and written in this service. What the step
/// changed in `job.data` since the last [`Running::save`] is forgotten.
///
/// After [`Running::act_now`] an error may mean that the call was made and is
/// still taking effect, so nothing more happens before that is over. A step
/// that knows better says so with [`Running::answered`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepError {
    Retry(String),
    /// Goes back. If the job does so already, or cannot, the same as `Retry`,
    /// with an error in the log.
    Fail(String),
}

/// The defaults are for everything but tests.
#[derive(Debug, Clone, Copy)]
pub struct JobTiming {
    /// How long a job is kept from others without a renewal.
    pub lease: Duration,
    /// How often the lease is renewed, and how long that may take.
    pub renew: Duration,
    /// What must be left of the lease for [`Running::act_now`]. More than
    /// `call`.
    pub margin: Duration,
    /// The longest that a call allowed by [`Running::act_now`] takes.
    pub call: Duration,
    /// How often to look for jobs that are due.
    pub poll: Duration,
    /// The wait after a failed try, doubled each time up to `retry_most`.
    pub retry_first: Duration,
    pub retry_most: Duration,
    /// What a try gets at least, even if the step's limit is over before.
    pub last_try: Duration,
    /// What a try gets at most, also without a limit. Then there is another.
    pub longest_try: Duration,
    /// How long [`work`] takes at most to return once the service stops.
    pub stop: Duration,
    /// The most jobs that run together. Those that wait do not count.
    pub at_once: usize,
}

impl Default for JobTiming {
    fn default() -> JobTiming {
        JobTiming {
            lease: Duration::from_secs(60),
            renew: Duration::from_secs(15),
            margin: Duration::from_secs(30),
            call: Duration::from_secs(20),
            poll: Duration::from_secs(1),
            retry_first: Duration::from_secs(2),
            retry_most: Duration::from_secs(60),
            last_try: Duration::from_secs(60),
            longest_try: Duration::from_secs(30 * 60),
            stop: Duration::from_secs(3),
            at_once: 8,
        }
    }
}

impl JobTiming {
    /// The wait after a try that failed after `tries` others.
    fn retry_after(&self, tries: i32) -> Duration {
        let doubled = 2_u32.saturating_pow(tries.max(0) as u32);
        self.retry_first
            .saturating_mul(doubled)
            .min(self.retry_most)
    }
}

/// Adds a job for this system. Once `tx` is committed, tell
/// `AppState::wake_jobs` with `notify_one`, or it begins a little later.
/// Fails as a conflict while the system has an unfinished one. `data` must
/// not hold a secret.
pub async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    kind: JobKind,
    data: Value,
    actor: Actor,
) -> Result<JobId, ApiError> {
    let id: Option<JobId> = sqlx::query_scalar(
        "INSERT INTO jobs (id, system_id, system_label, kind, data, actor_id, actor_label, address)
         VALUES ($1, $2, coalesce((SELECT name FROM systems WHERE id = $2), ''), $3, $4, $5, $6, $7)
         ON CONFLICT (system_id) WHERE state = 'waiting' DO NOTHING
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(system)
    .bind(kind)
    .bind(data)
    .bind(actor.id)
    .bind(actor.label)
    .bind(actor.address.map(|address| address.to_string()))
    .fetch_optional(&mut **tx)
    .await
    .context("cannot add a job")?;
    match id {
        Some(id) => Ok(id),
        None => Err(ApiError::Conflict(in_the_way(tx, system).await?)),
    }
}

/// Why nothing else can be done with this system now. What is done with a snapshot may wait
/// for hours for a backup, and an update is not interrupted, so these are named, and since
/// when.
pub(crate) async fn in_the_way(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<String, ApiError> {
    let job = unfinished(&mut **tx, system).await?;
    let what = job.as_ref().and_then(|job| match job.kind {
        JobKind::Snapshot => Some("a snapshot of this system is being taken"),
        JobKind::Restore => Some("this system is being taken back to a snapshot"),
        JobKind::DropSnapshot => Some("a snapshot of this system is being deleted"),
        JobKind::Update => Some("this system is being updated"),
        _ if update::comes_before_set_up(job) => Some(match job.kind {
            JobKind::Rebuild => "this system was rebuilt and gets its first updates",
            _ => "this system is new and gets its first updates",
        }),
        _ => None,
    });
    Ok(match (what, job) {
        (Some(what), Some(job)) => {
            let since = job.created_at.format("%Y-%m-%d %H:%M UTC");
            let waits = match waits_for_backup(tx, system).await? {
                true => ", which waits for a backup of the machine",
                false => "",
            };
            format!("{what} (since {since}){waits}; wait until that is finished")
        }
        _ => "something else is being done with this system; wait until it is finished".into(),
    })
}

async fn waits_for_backup(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<bool, ApiError> {
    let sql = "SELECT EXISTS (SELECT FROM machines
                              WHERE system_id = $1 AND seen_lock ->> 'name' = 'backup')";
    let waits = sqlx::query_scalar(sql).bind(system).fetch_one(&mut **tx);
    let waits = waits.await;
    Ok(waits.context("cannot look up what a machine is locked for")?)
}

/// Ends a job that somebody may be running, as if it had just finished. Whoever
/// runs it finds that it is not theirs any more, and saves nothing of its last
/// step; but a call that was made before may still take effect. Changes nothing
/// if the job has left this step or ended meanwhile. `reason` goes into the log
/// of activity. The caller has locked the system.
pub(crate) async fn end_early(
    tx: &mut Transaction<'_, Postgres>,
    job: &Job,
    reason: &str,
) -> Result<()> {
    let label: Option<String> = sqlx::query_scalar(
        "UPDATE jobs SET state = 'done', error = NULL, finished_at = clock_timestamp(),
             lease = NULL, lease_until = NULL
         WHERE id = $1 AND step = $2 AND state = 'waiting'
         RETURNING system_label",
    )
    .bind(job.id)
    .bind(&job.step)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot end a job")?;
    if let Some(label) = label {
        let mut entry = finished(job, &job.data, &label, None);
        entry.detail = json!({ "ended_early": reason });
        activity::record(tx, entry).await?;
    }
    Ok(())
}

/// The same for the update that this system has, whatever step it is at, if it has one: also
/// for its first one, with which the job that has made it ends. Its set-up is left out then.
/// Says whether somebody was running it at that moment.
pub(crate) async fn end_update(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
    reason: &str,
) -> Result<Option<(Job, bool)>> {
    let context = "cannot end an update";
    // From here on whoever runs it has to wait, and then finds that it is not theirs.
    let row: Option<Row> = sqlx::query_as(
        "SELECT *, 0::float8 AS step_age FROM jobs
         WHERE system_id = $1 AND state = 'waiting' AND (kind = 'update'
             OR kind IN ('create', 'rebuild') AND data ->> 'updates_first' = 'true')
         FOR UPDATE",
    )
    .bind(system)
    .fetch_optional(&mut **tx)
    .await
    .context(context)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let is_held = row.lease.is_some();
    let job = row.job();
    end_early(tx, &job, reason).await?;
    Ok(Some((job, is_held)))
}

/// Lets nobody begin this job before that.
pub(crate) async fn not_before(
    tx: &mut Transaction<'_, Postgres>,
    job: JobId,
    wait: Duration,
) -> Result<()> {
    sqlx::query(
        "UPDATE jobs SET not_before = clock_timestamp() + make_interval(secs => $2) WHERE id = $1",
    )
    .bind(job)
    .bind(wait.as_secs_f64())
    .execute(&mut **tx)
    .await
    .context("cannot let a job wait")?;
    Ok(())
}

/// Whether the system has a job, or had one that finished after `since` by the
/// database's clock: then nothing that was seen of it since is certain.
pub async fn was_busy(
    db: impl PgExecutor<'_>,
    system: SystemId,
    since: DateTime<Utc>,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE system_id = $1
             AND (state = 'waiting' OR finished_at >= $2))",
    )
    .bind(system)
    .bind(since)
    .fetch_one(db)
    .await
    .context("cannot look up jobs")
}

/// The job this system has now, if any.
pub async fn unfinished(db: impl PgExecutor<'_>, system: SystemId) -> Result<Option<Job>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT *, 0::float8 AS step_age FROM jobs WHERE system_id = $1 AND state = 'waiting'",
    )
    .bind(system)
    .fetch_optional(db)
    .await
    .context("cannot look up a job")?;
    Ok(row.map(|row| row.job()))
}

/// The unfinished jobs of these systems.
pub async fn unfinished_of(
    db: impl PgExecutor<'_>,
    systems: &[SystemId],
) -> Result<HashMap<SystemId, Job>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT *, 0::float8 AS step_age FROM jobs WHERE system_id = ANY($1) AND state = 'waiting'",
    )
    .bind(ids(systems))
    .fetch_all(db)
    .await
    .context("cannot look up jobs")?;
    let jobs = rows.into_iter().map(Row::job);
    Ok(jobs.map(|job| (job.system, job)).collect())
}

/// A job that has ended.
#[derive(Debug, Clone)]
pub struct Finished {
    pub job: Job,
    /// Then `job.error` says why.
    pub has_failed: bool,
    /// By the database's clock.
    pub finished_at: DateTime<Utc>,
}

/// The last job of this system that failed, even if others were done since.
pub async fn last_failed(db: impl PgExecutor<'_>, system: SystemId) -> Result<Option<Finished>> {
    let row: Option<Row> = sqlx::query_as(
        "SELECT *, 0::float8 AS step_age FROM jobs WHERE system_id = $1 AND state = 'failed'
         ORDER BY finished_at DESC LIMIT 1",
    )
    .bind(system)
    .fetch_optional(db)
    .await
    .context("cannot look up a job")?;
    Ok(row.and_then(Row::finished))
}

/// The last job of each of these systems that has ended, failed or not.
pub async fn last_finished_of(
    db: impl PgExecutor<'_>,
    systems: &[SystemId],
) -> Result<HashMap<SystemId, Finished>> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT DISTINCT ON (system_id) *, 0::float8 AS step_age FROM jobs
         WHERE system_id = ANY($1) AND finished_at IS NOT NULL
         ORDER BY system_id, finished_at DESC",
    )
    .bind(ids(systems))
    .fetch_all(db)
    .await
    .context("cannot look up jobs")?;
    let jobs = rows.into_iter().filter_map(Row::finished);
    Ok(jobs.map(|last| (last.job.system, last)).collect())
}

fn ids(systems: &[SystemId]) -> Vec<Uuid> {
    systems.iter().map(|system| system.0).collect()
}

/// Removes jobs that finished more than `older_than` ago, and says how many
/// there were.
pub async fn prune(pool: &PgPool, older_than: Duration) -> Result<u64> {
    let done =
        sqlx::query("DELETE FROM jobs WHERE finished_at < now() - make_interval(secs => $1)")
            .bind(older_than.as_secs_f64())
            .execute(pool)
            .await
            .context("cannot prune jobs")?;
    Ok(done.rows_affected())
}

#[derive(sqlx::FromRow)]
struct Row {
    id: JobId,
    system_id: SystemId,
    system_label: String,
    kind: JobKind,
    phase: Phase,
    step: String,
    data: Value,
    error: Option<String>,
    tries: i32,
    lease: Option<Uuid>,
    for_good: bool,
    state: String,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    actor_id: Option<Uuid>,
    actor_label: String,
    address: Option<String>,
    /// How many seconds ago the step began.
    step_age: f64,
}

impl Row {
    fn finished(self) -> Option<Finished> {
        Some(Finished {
            finished_at: self.finished_at?,
            has_failed: self.state == "failed",
            job: self.job(),
        })
    }

    fn job(self) -> Job {
        Job {
            id: self.id,
            system: self.system_id,
            kind: self.kind,
            phase: self.phase,
            step: self.step,
            data: self.data,
            error: self.error,
            actor: Actor {
                id: self.actor_id,
                label: self.actor_label,
                address: self.address.and_then(|text| text.parse::<IpAddr>().ok()),
                token_of: None,
            },
            created_at: self.created_at,
        }
    }
}

/// The right to run a job. Another one takes its place after each step, so
/// that a write of an earlier step that arrives late changes nothing.
struct Lease {
    pool: PgPool,
    job: JobId,
    token: Uuid,
    timing: JobTiming,
    times: Mutex<Times>,
}

struct Times {
    /// When the lease ends at the earliest: counted from before the database
    /// was asked for it.
    until: Instant,
    /// The last [`Running::act_now`] that said yes, unless its call was
    /// answered.
    acted: Option<Instant>,
}

impl Lease {
    fn times(&self) -> MutexGuard<'_, Times> {
        self.times.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes the lease last its full time from now, and saves `data` if there
    /// is any. `false`, and nothing is changed, if it is no longer the job's.
    async fn renew(&self, data: Option<&Value>) -> Result<bool> {
        let asked = Instant::now();
        let done = sqlx::query(
            "UPDATE jobs SET data = coalesce($3, data),
                 lease_until = clock_timestamp() + make_interval(secs => $4)
             WHERE id = $1 AND lease = $2",
        )
        .bind(self.job)
        .bind(self.token)
        .bind(data)
        .bind(self.timing.lease.as_secs_f64())
        .execute(&self.pool)
        .await
        .context("cannot renew the lease of a job")?;
        let is_ours = done.rows_affected() == 1;
        if is_ours {
            let mut times = self.times();
            times.until = times.until.max(asked + self.timing.lease);
        }
        Ok(is_ours)
    }

    /// Completes when the lease could not be renewed, and says whether it may
    /// still be the job's.
    async fn keep(&self) -> bool {
        loop {
            sleep(self.timing.renew).await;
            match timeout(self.timing.renew, self.renew(None)).await {
                Ok(Ok(true)) => continue,
                Ok(Ok(false)) => {
                    tracing::warn!("job {}: somebody else has it", self.job.0);
                    return false;
                }
                Ok(Err(e)) => tracing::error!("job {}: {e:#}", self.job.0),
                Err(_) => tracing::error!("job {}: renewing took too long", self.job.0),
            }
            return true;
        }
    }

    /// Lets others have the job after `wait`.
    async fn give_back(&self, wait: Duration) {
        let update = sqlx::query(
            "UPDATE jobs SET lease = NULL, lease_until = NULL,
                 not_before = clock_timestamp() + make_interval(secs => $3)
             WHERE id = $1 AND lease = $2",
        )
        .bind(self.job)
        .bind(self.token)
        .bind(wait.as_secs_f64())
        .execute(&self.pool);
        // If this fails, the lease runs out by itself.
        match timeout(GIVE_BACK, update).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!("job {}: cannot give it back: {e}", self.job.0),
            Err(_) => tracing::warn!("job {}: giving it back took too long", self.job.0),
        }
    }

    /// How long a call may still take effect that a step made without an answer.
    /// Nobody may look at the world before that and think it settled.
    fn unsettled(&self) -> Duration {
        self.times().acted.map_or(Duration::ZERO, |acted| {
            self.timing.call.saturating_sub(acted.elapsed())
        })
    }
}

/// How long [`Running::still_ours`] may take.
const STILL_OURS: Duration = Duration::from_secs(2);

/// A job whose step is being run. Of what a step changes in it, only `data`
/// is ever saved.
pub struct Running {
    job: Job,
    system_label: String,
    /// How often this step has failed in a row.
    tries: i32,
    /// Past the point of no return.
    for_good: bool,
    /// How old the step was at that moment.
    age: (Duration, Instant),
    lease: Arc<Lease>,
}

impl Deref for Running {
    type Target = Job;

    fn deref(&self) -> &Job {
        &self.job
    }
}

impl DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Job {
        &mut self.job
    }
}

impl Running {
    /// Saves `data` within a step, and makes the lease last its full time
    /// again. Fails if this job is somebody else's by now. Not for use while
    /// the step has a transaction open.
    pub async fn save(&mut self) -> Result<(), StepError> {
        match self.lease.renew(Some(&self.job.data)).await {
            Ok(true) => return Ok(()),
            Ok(false) => tracing::warn!("job {}: somebody else has it", self.job.id.0),
            Err(e) => tracing::error!("job {}: {e:#}", self.job.id.0),
        }
        Err(StepError::Retry(INTERNAL.into()))
    }

    /// **Every call that changes something outside the database goes through
    /// this, each time, right before it is made.** It saves `data`, makes the
    /// lease last its full time again, and fails unless that is longer than
    /// such a call can take.
    ///
    /// The database is asked each time, so an older copy of this job is
    /// refused, also in a process that was suspended together with its clock.
    pub async fn act_now(&mut self) -> Result<(), StepError> {
        self.save().await?;
        let mut times = self.lease.times();
        let now = Instant::now();
        if times.until.saturating_duration_since(now) <= self.lease.timing.margin {
            return Err(StepError::Retry(INTERNAL.into()));
        }
        times.acted = Some(now);
        Ok(())
    }

    /// For a call that looks at something first: whether it may still be made,
    /// as [`Running::act_now`] says it, but at the moment when this is awaited.
    /// A database that is slow to answer, or does not, means no.
    pub fn still_ours(&self) -> impl Future<Output = bool> + Send + 'static {
        let lease = self.lease.clone();
        async move {
            let asked = timeout(STILL_OURS, lease.renew(None)).await;
            match asked.context("the database takes too long").flatten() {
                Ok(true) => {
                    lease.times().acted = Some(Instant::now());
                    true
                }
                Ok(false) => false,
                Err(e) => {
                    tracing::error!("job {}: {e:#}", lease.job.0);
                    false
                }
            }
        }
    }

    /// Says that the last call was answered, so that it has no effect later
    /// than now, or that it was certainly never made. An error is then dealt
    /// with at once. Not after a time limit or a broken connection.
    pub fn answered(&mut self) {
        self.lease.times().acted = None;
    }

    fn new(row: Row, pool: &PgPool, timing: JobTiming, asked: Instant) -> Option<Running> {
        let lease = Lease {
            pool: pool.clone(),
            job: row.id,
            token: row.lease?,
            timing,
            times: Mutex::new(Times {
                until: asked + timing.lease,
                acted: None,
            }),
        };
        let age = Duration::try_from_secs_f64(row.step_age).unwrap_or_default();
        Some(Running {
            system_label: row.system_label.clone(),
            tries: row.tries,
            for_good: row.for_good,
            age: (age, Instant::now()),
            lease: Arc::new(lease),
            job: row.job(),
        })
    }

    /// How long the job has been at this step, over all tries, without the time
    /// in which nobody had it, such as while the service was down.
    pub fn step_age(&self) -> Duration {
        self.age.0 + self.age.1.elapsed()
    }
}

/// How one try of a step ended.
enum Ended {
    Returned(Result<Next, StepError>),
    Panicked,
    /// Its time was up, and it was dropped.
    Overdue,
    /// The lease is somebody else's, and it was dropped.
    Lost,
    /// Whether the lease was renewed is not known, and it was dropped.
    Unsure,
    /// The service stops, and it was dropped.
    Stopped,
}

/// Where a job is to be saved.
struct Place {
    phase: Phase,
    step: String,
    /// Why it is there, while the job goes forward: going back keeps its reason.
    error: Option<String>,
    tries: i32,
    for_good: bool,
    then: Then,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Then {
    /// Keeps the lease.
    GoOn,
    Wait(Duration),
    End,
}

/// Runs jobs until `stopping`, and returns once their leases are given back,
/// or after `timing.stop` without that: they run out by themselves. If this is
/// dropped, its steps are too, as in a crash.
///
/// `pool` only says which database: jobs have a few connections of their own,
/// so that requests cannot keep them from renewing their leases.
pub async fn work(
    pool: PgPool,
    work: Arc<dyn Work>,
    wake: Arc<Notify>,
    timing: JobTiming,
    stopping: CancellationToken,
) {
    let own = PgPoolOptions::new()
        .max_connections(CONNECTIONS)
        .connect_lazy_with((*pool.connect_options()).clone());
    let worker = Arc::new(Worker {
        pool: own,
        work,
        timing,
        stopping,
        running: Mutex::default(),
    });
    let too_late = async {
        worker.stopping.cancelled().await;
        sleep(timing.stop).await;
    };
    tokio::select! {
        biased;
        () = worker.clone().run_all(&wake) => {}
        () = too_late => tracing::warn!("some jobs were not given back in time"),
    }
}

/// The job itself runs again when its lease has run out.
fn report(ended: Result<(), tokio::task::JoinError>) {
    if ended.is_err_and(|e| e.is_panic()) {
        tracing::error!("running a job panicked");
    }
}

struct Worker {
    pool: PgPool,
    work: Arc<dyn Work>,
    timing: JobTiming,
    stopping: CancellationToken,
    /// The jobs that run here.
    running: Mutex<HashSet<JobId>>,
}

/// Notes that a job runs here until this is dropped, with its step.
struct RunsHere {
    worker: Arc<Worker>,
    job: JobId,
}

impl RunsHere {
    fn new(worker: &Arc<Worker>, job: JobId) -> RunsHere {
        worker.running().insert(job);
        RunsHere {
            worker: worker.clone(),
            job,
        }
    }
}

impl Drop for RunsHere {
    fn drop(&mut self) {
        self.worker.running().remove(&self.job);
    }
}

impl Worker {
    fn running(&self) -> MutexGuard<'_, HashSet<JobId>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn run_all(self: Arc<Self>, wake: &Notify) {
        let mut running = JoinSet::new();
        let mut can_claim = true;
        while !self.stopping.is_cancelled() {
            let room = self.timing.at_once.saturating_sub(running.len());
            if room > 0 {
                // Not dropped at once when the service stops: that could leave
                // a lease.
                let claimed = timeout(self.timing.renew, self.claim(room)).await;
                let claimed =
                    claimed.unwrap_or_else(|_| Err(anyhow!("looking for jobs took too long")));
                match claimed {
                    Ok(jobs) => {
                        can_claim = true;
                        for job in jobs {
                            let here = RunsHere::new(&self, job.id);
                            let run = self.clone().run(job);
                            running.spawn(async move {
                                let _here = here;
                                run.await;
                            });
                        }
                    }
                    // Once, not every second.
                    Err(e) if can_claim => {
                        can_claim = false;
                        tracing::error!("{e:#}");
                    }
                    Err(_) => {}
                }
            }
            tokio::select! {
                () = self.stopping.cancelled() => {}
                Some(ended) = running.join_next() => report(ended),
                () = wake.notified() => {}
                () = sleep(self.timing.poll) => {}
            }
        }
        while let Some(ended) = running.join_next().await {
            report(ended);
        }
    }

    /// Takes up to `room` jobs that are due and that nobody has. The time that
    /// they waited to be taken does not count for their steps, but for the first
    /// `poll` of it: jobs are always taken a little late, and a step that is
    /// tried often would otherwise get several times what its limit says.
    ///
    /// Not those that run here, though their lease may have run out by a clock
    /// that is ahead of this process's: their steps have not ended, and the
    /// next renewal makes the lease good again.
    async fn claim(&self, room: usize) -> Result<Vec<Running>> {
        let here: Vec<Uuid> = self.running().iter().map(|job| job.0).collect();
        let asked = Instant::now();
        let rows: Vec<Row> = sqlx::query_as(
            "WITH due AS MATERIALIZED (
                 SELECT id FROM jobs
                 WHERE state = 'waiting' AND not_before <= now()
                     AND (lease IS NULL OR lease_until <= now()) AND id <> ALL($3)
                     -- Not while the VM is cleaned up: see `machines::leftover`.
                     AND NOT EXISTS (SELECT 1 FROM leftovers l
                         WHERE l.system_id = jobs.system_id AND l.lease_until > clock_timestamp())
                 ORDER BY not_before LIMIT $1 FOR UPDATE SKIP LOCKED
             )
             UPDATE jobs SET lease = gen_random_uuid(),
                 lease_until = clock_timestamp() + make_interval(secs => $2),
                 step_since = step_since + greatest(interval '0',
                     clock_timestamp() - greatest(not_before, lease_until)
                         - make_interval(secs => $4))
             FROM due WHERE jobs.id = due.id
             RETURNING jobs.*, extract(epoch FROM clock_timestamp() - step_since)::float8 AS step_age",
        )
        .bind(room as i64)
        .bind(self.timing.lease.as_secs_f64())
        .bind(here)
        .bind(self.timing.poll.as_secs_f64())
        .fetch_all(&self.pool)
        .await
        .context("cannot look for jobs")?;
        let running = rows.into_iter();
        Ok(running
            .filter_map(|row| Running::new(row, &self.pool, self.timing, asked))
            .collect())
    }

    /// Runs the job's steps until it ends, has to wait or is no longer ours.
    async fn run(self: Arc<Self>, mut job: Running) {
        loop {
            if self.stopping.is_cancelled() {
                return job.lease.give_back(Duration::ZERO).await;
            }
            let (place, next) = if job.step.is_empty() {
                (self.begin(&job), None)
            } else {
                let before = job.job.clone();
                let ended = self.try_step(&mut job).await;
                // Whatever the step did to its copy, only `data` may change.
                let data = std::mem::replace(&mut job.job, before).data;
                let unsettled = job.lease.unsettled();
                match ended {
                    Ended::Lost => return,
                    Ended::Unsure | Ended::Stopped => {
                        return job.lease.give_back(unsettled).await;
                    }
                    Ended::Returned(Ok(next)) => {
                        (self.after_success(&job, next.to), Some((next, data)))
                    }
                    Ended::Returned(Err(error)) => (self.after_failure(&job, error), None),
                    Ended::Panicked => {
                        let error = StepError::Retry(INTERNAL.into());
                        (self.after_failure(&job, error), None)
                    }
                    Ended::Overdue => {
                        let (id, step) = (job.id.0, &job.step);
                        tracing::warn!("job {id}: a try of {step} took too long");
                        let error = match self.is_over(&job) {
                            true => StepError::Fail(too_long(step, job.error.as_deref())),
                            false => StepError::Retry(too_long(step, None)),
                        };
                        (self.after_failure(&job, error), None)
                    }
                }
            };
            match self.save(&job, place, next).await {
                Saved::Ours(next) => job = *next,
                Saved::Released => return,
                Saved::Lost => {
                    tracing::warn!("job {}: somebody else has it", job.id.0);
                    return;
                }
            }
        }
    }

    async fn try_step(&self, job: &mut Running) -> Ended {
        let Some(limit) = self.limit(job) else {
            return Ended::Panicked;
        };
        let longest = self.timing.longest_try;
        let time = limit.map_or(longest, |limit| {
            let left = limit.saturating_sub(job.step_age());
            left.max(self.timing.last_try).min(longest)
        });
        let lease = job.lease.clone();
        let (id, name) = (job.id.0, job.step.clone());
        let step = AssertUnwindSafe(async { self.work.run(job).await }).catch_unwind();
        tokio::select! {
            biased;
            returned = step => match returned {
                Ok(returned) => Ended::Returned(returned),
                Err(_) => {
                    tracing::error!("job {id}: step {name} panicked");
                    Ended::Panicked
                }
            },
            () = self.stopping.cancelled() => Ended::Stopped,
            may_be_ours = lease.keep() => match may_be_ours {
                true => Ended::Unsure,
                false => Ended::Lost,
            },
            () = sleep(time) => Ended::Overdue,
        }
    }

    /// `None` if that panicked.
    fn first(&self, job: &Running, phase: Phase) -> Option<&'static str> {
        let first = catch_unwind(AssertUnwindSafe(|| self.work.first(job.kind, phase)));
        first
            .inspect_err(|_| tracing::error!("job {}: its first step panicked", job.id.0))
            .ok()
    }

    /// `None` if that panicked.
    fn limit(&self, job: &Running) -> Option<Option<Duration>> {
        let limit = catch_unwind(AssertUnwindSafe(|| self.work.limit(job)));
        limit
            .inspect_err(|_| {
                let (id, step) = (job.id.0, &job.step);
                tracing::error!("job {id}: the limit of step {step} panicked");
            })
            .ok()
    }

    /// Where a job is that has no step yet, in its phase.
    fn begin(&self, job: &Running) -> Place {
        match self.first(job, job.phase) {
            Some(step) => Place {
                phase: job.phase,
                step: step.into(),
                error: None,
                tries: 0,
                for_good: job.for_good,
                then: Then::GoOn,
            },
            None => self.try_again(job, INTERNAL.into()),
        }
    }

    fn after_success(&self, job: &Running, to: To) -> Place {
        let place = |step: &str, then| Place {
            phase: job.phase,
            step: step.into(),
            error: None,
            tries: 0,
            for_good: job.for_good,
            then,
        };
        let wait = match to {
            To::Done => return place(&job.step, Then::End),
            To::StepForGood(step) => {
                return Place {
                    for_good: true,
                    ..place(step, Then::GoOn)
                }
            }
            To::Step(step) if step != job.step => return place(step, Then::GoOn),
            // The same step again: its limit still holds.
            To::Step(_) => Duration::ZERO,
            To::Again(wait) => wait,
        };
        match self.is_over(job) {
            true => self.go_back(job, too_long(&job.step, None)),
            false => place(&job.step, Then::Wait(wait)),
        }
    }

    fn after_failure(&self, job: &Running, error: StepError) -> Place {
        let can_go_back = job.phase == Phase::Forward && !job.for_good;
        match error {
            StepError::Fail(reason) if can_go_back => self.go_back(job, reason),
            StepError::Retry(reason) if self.is_over(job) => {
                self.go_back(job, too_long(&job.step, Some(&reason)))
            }
            // Giving up here would leave something behind for ever.
            StepError::Fail(reason) => {
                let (id, step) = (job.id.0, &job.step);
                tracing::error!("job {id}: {step} must not fail, trying again: {reason}");
                self.try_again(job, reason)
            }
            StepError::Retry(reason) => self.try_again(job, reason),
        }
    }

    fn try_again(&self, job: &Running, reason: String) -> Place {
        let wait = self.timing.retry_after(job.tries);
        Place {
            phase: job.phase,
            step: job.step.clone(),
            error: Some(reason),
            tries: job.tries.saturating_add(1),
            for_good: job.for_good,
            then: Then::Wait(wait.max(job.lease.unsettled())),
        }
    }

    fn go_back(&self, job: &Running, reason: String) -> Place {
        tracing::warn!("job {}: going back from {}: {reason}", job.id.0, job.step);
        let unsettled = job.lease.unsettled();
        Place {
            phase: Phase::Back,
            // Without a step, that is asked again.
            step: self.first(job, Phase::Back).unwrap_or_default().into(),
            error: Some(reason),
            tries: 0,
            for_good: false,
            then: match unsettled.is_zero() {
                true => Then::GoOn,
                false => Then::Wait(unsettled),
            },
        }
    }

    /// Whether the job must go back instead of trying the step again.
    fn is_over(&self, job: &Running) -> bool {
        let can_go_back = job.phase == Phase::Forward && !job.for_good;
        let limit = || self.limit(job).flatten();
        can_go_back && limit().is_some_and(|limit| job.step_age() >= limit)
    }

    /// Commits where the job is now, together with what the step did and its
    /// data, and then runs `after`.
    async fn save(&self, job: &Running, place: Place, next: Option<(Next, Value)>) -> Saved {
        let (tx, after, data) = match next {
            Some((next, data)) => (next.tx, next.after, Some(data)),
            None => (None, None, None),
        };
        let mark = Uuid::new_v4();
        let asked = Instant::now();
        let commit = self.commit(job, place, data, tx, mark);
        let (saved, is_done) = match self.in_time(commit).await {
            Ok(saved) => {
                let is_done = !matches!(saved, Saved::Lost);
                (saved, is_done)
            }
            Err(e) => {
                tracing::error!("job {}: {e:#}", job.id.0);
                self.settle(job, mark, asked).await
            }
        };
        if let (Some(after), true) = (after, is_done) {
            if catch_unwind(AssertUnwindSafe(after)).is_err() {
                tracing::error!("job {}: what follows {} panicked", job.id.0, job.step);
            }
        }
        saved
    }

    async fn in_time<T>(&self, what: impl Future<Output = Result<T>>) -> Result<T> {
        let done = timeout(self.timing.lease, what).await;
        done.context("saving a job took too long")?
    }

    /// Finds out whether the commit marked with `mark` took place after all,
    /// and says so. If not, the step has failed. Goes on asking for as long as
    /// a lease lasts.
    async fn settle(&self, job: &Running, mark: Uuid, asked: Instant) -> (Saved, bool) {
        let ask = async {
            loop {
                match self.ask(job, mark, asked).await {
                    Ok(answer) => return answer,
                    Err(e) => tracing::error!("job {}: {e:#}", job.id.0),
                }
                sleep(self.timing.retry_first).await;
            }
        };
        // The lease runs out by itself.
        let unknown = (Saved::Released, false);
        self.in_time(async { Ok(ask.await) })
            .await
            .unwrap_or(unknown)
    }

    async fn ask(&self, job: &Running, mark: Uuid, asked: Instant) -> Result<(Saved, bool)> {
        // First this, which waits for a commit that is still under way and
        // changes nothing if it took place: the job no longer has this lease.
        let error = StepError::Retry(INTERNAL.into());
        let place = self.after_failure(job, error);
        let failed = self.commit(job, place, None, None, Uuid::new_v4()).await?;
        if !matches!(failed, Saved::Lost) {
            return Ok((failed, false));
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT *, extract(epoch FROM clock_timestamp() - step_since)::float8 AS step_age
             FROM jobs WHERE id = $1 AND saved = $2",
        )
        .bind(job.id)
        .bind(mark)
        .fetch_optional(&self.pool)
        .await
        .context("cannot look up a job")?;
        Ok(match row {
            Some(row) => (self.saved(row, asked), true),
            None => (Saved::Lost, false),
        })
    }

    async fn commit(
        &self,
        job: &Running,
        place: Place,
        data: Option<Value>,
        tx: Option<Transaction<'static, Postgres>>,
        mark: Uuid,
    ) -> Result<Saved> {
        let mut tx = match tx {
            Some(tx) => tx,
            None => self.pool.begin().await.context("cannot save a job")?,
        };
        let (state, wait) = match (place.then, place.phase) {
            (Then::GoOn, _) => ("waiting", Duration::ZERO),
            (Then::Wait(wait), _) => ("waiting", wait),
            (Then::End, Phase::Forward) => ("done", Duration::ZERO),
            (Then::End, Phase::Back) => ("failed", Duration::ZERO),
        };
        let lease = (place.then == Then::GoOn).then(Uuid::new_v4);
        let asked = Instant::now();
        let row: Option<Row> = sqlx::query_as(
            "UPDATE jobs SET phase = $3, step = $4,
                 step_since = CASE WHEN phase = $3 AND step = $4
                     THEN step_since ELSE clock_timestamp() END,
                 data = coalesce($5, data),
                 error = CASE WHEN phase = 'back' THEN error ELSE $6 END,
                 tries = $7, state = $8,
                 not_before = clock_timestamp() + make_interval(secs => $9),
                 lease = $10,
                 lease_until = CASE WHEN $10 IS NULL
                     THEN NULL ELSE clock_timestamp() + make_interval(secs => $11) END,
                 finished_at = CASE WHEN $8 = 'waiting' THEN NULL ELSE clock_timestamp() END,
                 for_good = $12, saved = $13
             WHERE id = $1 AND lease = $2
             RETURNING *, extract(epoch FROM clock_timestamp() - step_since)::float8 AS step_age",
        )
        .bind(job.id)
        .bind(job.lease.token)
        .bind(place.phase)
        .bind(place.step)
        .bind(data)
        .bind(place.error)
        .bind(place.tries)
        .bind(state)
        .bind(wait.as_secs_f64())
        .bind(lease)
        .bind(self.timing.lease.as_secs_f64())
        .bind(place.for_good)
        .bind(mark)
        .fetch_optional(&mut *tx)
        .await
        .context("cannot save a job")?;
        let Some(row) = row else {
            // Dropping `tx` takes back what the step did.
            return Ok(Saved::Lost);
        };
        if place.then == Then::End {
            let error = row.error.as_deref();
            // The data that the last step has left, which `job` does not have yet.
            let entry = finished(job, &row.data, &job.system_label, error);
            activity::record(&mut tx, entry).await?;
        }
        tx.commit().await.context("cannot save a job")?;
        Ok(self.saved(row, asked))
    }

    fn saved(&self, row: Row, asked: Instant) -> Saved {
        match Running::new(row, &self.pool, self.timing, asked) {
            Some(running) => Saved::Ours(Box::new(running)),
            None => Saved::Released,
        }
    }
}

/// What a write of a job came to.
enum Saved {
    /// With its next lease.
    Ours(Box<Running>),
    /// It waits or has ended.
    Released,
    /// The lease was no longer the job's: nothing was changed.
    Lost,
}

fn too_long(step: &str, last: Option<&str>) -> String {
    match last {
        Some(last) => format!("{last} (the step \"{step}\" took too long)"),
        None => format!("the step \"{step}\" took too long"),
    }
}

/// The activity entry at the end of a job.
fn finished(job: &Job, data: &Value, label: &str, error: Option<&str>) -> Entry {
    let (result, mut detail) = match job.phase {
        Phase::Forward => (Outcome::Ok, json!({})),
        Phase::Back => (Outcome::Failed, json!({ "error": error })),
    };
    if job.kind.is_for_snapshot() {
        // Which one. What its owner calls it is not in the job.
        detail["snapshot"] = data["snapshot"].clone();
    }
    if data[updates::PUT_OFF] == true {
        // Not who works there, nor on what.
        detail["put_off"] = true.into();
    }
    Entry {
        actor: job.actor.clone(),
        action: job.kind.finished(),
        target: Some(Target {
            kind: "system",
            id: Some(job.system.0),
            label: label.into(),
        }),
        result,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_double_up_to_a_minute() {
        let timing = JobTiming::default();
        let waits = [0, 1, 2, 3, 4, 5, 6, 40, i32::MAX].map(|n| timing.retry_after(n).as_secs());
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60, 60]);
    }

    #[test]
    fn a_call_ends_before_the_lease_that_allowed_it() {
        let timing = JobTiming::default();
        assert!(timing.call < timing.margin);
        // One renewal can fail before steps have to stop acting.
        assert!(timing.lease - timing.renew > timing.margin);
    }

    /// With the 10 seconds that requests have and one for the last WebSockets,
    /// this is within the 15 seconds before the service is killed.
    #[test]
    fn stopping_and_single_tries_are_bounded() {
        let timing = JobTiming::default();
        assert_eq!(timing.stop, Duration::from_secs(3));
        assert_eq!(timing.longest_try, Duration::from_secs(1800));
    }
}
