//! Jobs under a clock that tests can move. What is due and whose lease has run
//! out is decided by the database's clock, which tokio's paused one does not
//! move: a test changes the job's times instead.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio::sync::Notify;
use tokio::task::{AbortHandle, JoinHandle};
use tokio_util::sync::CancellationToken;
use triple_c_web::activity::Actor;
use triple_c_web::jobs::{
    self, Job, JobKind, JobTiming, Next, Phase, Running, StepError, To, Work,
};
use triple_c_web::systems::SystemId;

pub const HOUR: Duration = Duration::from_secs(3600);

pub type Tried = Result<Next, StepError>;
pub type Step = dyn for<'a> Fn(&'a mut Running) -> BoxFuture<'a, Tried> + Send + Sync;

/// Begins with step `a`, and goes back from `undo`.
pub struct Script {
    pub limit: Option<Duration>,
    pub step: Box<Step>,
}

impl Work for Script {
    fn first(&self, _: JobKind, phase: Phase) -> &'static str {
        match phase {
            Phase::Forward => "a",
            Phase::Back => "undo",
        }
    }

    fn limit(&self, _: &Job) -> Option<Duration> {
        self.limit
    }

    fn run<'a>(&'a self, job: &'a mut Running) -> BoxFuture<'a, Tried> {
        (self.step)(job)
    }
}

pub fn limited<F>(limit: Option<Duration>, step: F) -> Arc<dyn Work>
where
    F: for<'a> Fn(&'a mut Running) -> BoxFuture<'a, Tried> + Send + Sync + 'static,
{
    let step = Box::new(step);
    Arc::new(Script { limit, step })
}

pub fn script<F>(step: F) -> Arc<dyn Work>
where
    F: for<'a> Fn(&'a mut Running) -> BoxFuture<'a, Tried> + Send + Sync + 'static,
{
    limited(None, step)
}

pub fn to(to: To) -> Tried {
    Ok(to.into())
}

pub fn retry(why: &str) -> Tried {
    Err(StepError::Retry(why.into()))
}

pub fn fail(why: &str) -> Tried {
    Err(StepError::Fail(why.into()))
}

/// Looks and tries again at once, and keeps a lease for an hour, so that one
/// runs out only when [`expire_leases`] says so.
pub fn quick() -> JobTiming {
    JobTiming {
        lease: HOUR,
        renew: HOUR,
        margin: Duration::from_secs(30),
        call: Duration::ZERO,
        poll: Duration::from_millis(10),
        retry_first: Duration::from_millis(1),
        retry_most: Duration::from_millis(1),
        last_try: HOUR,
        longest_try: HOUR,
        stop: Duration::from_secs(3),
        at_once: 8,
    }
}

pub fn actor() -> Actor {
    Actor {
        id: None,
        label: "ann@example.com".into(),
        address: Some("192.0.2.7".parse().unwrap()),
        token_of: None,
    }
}

/// One copy of the service, as far as jobs are concerned.
pub struct Worker {
    pool: PgPool,
    name: String,
    stopping: CancellationToken,
    task: JoinHandle<()>,
    _end: EndWithIt,
}

/// Ends the worker of a test that has failed. It would go on in the background, and its
/// connections to the database would be missing for the other tests of the binary: they
/// would fail too, and hide which one it was.
struct EndWithIt(AbortHandle);

impl Drop for EndWithIt {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Worker {
    pub fn start(pool: &PgPool, work: Arc<dyn Work>, timing: JobTiming) -> Worker {
        let stopping = CancellationToken::new();
        let wake = Arc::new(Notify::new());
        // The worker makes connections of its own, with these options. They are
        // still known as this test's: see `wait_for_blocked`.
        let options = (*pool.connect_options()).clone();
        let test = options.get_application_name().unwrap_or_default();
        // PostgreSQL keeps no more than 63 bytes.
        let number = uuid::Uuid::new_v4().as_fields().0;
        let name = format!("{test}-{number:08x}");
        let options = options.application_name(&name);
        let named = PgPoolOptions::new().connect_lazy_with(options);
        let run = jobs::work(named, work, wake, timing, stopping.clone());
        let task = tokio::spawn(run);
        Worker {
            pool: pool.clone(),
            name,
            stopping,
            _end: EndWithIt(task.abort_handle()),
            task,
        }
    }

    /// As when the process is killed: nothing is given back. A query that is on
    /// its way is still done, such as one that takes a job: after this there is
    /// none.
    pub async fn kill(self) {
        self.task.abort();
        assert!(self.task.await.unwrap_err().is_cancelled());
        super::machine::soon(async {
            let theirs = "SELECT count(*) FROM pg_stat_activity WHERE application_name = $1";
            while sqlx::query_scalar::<_, i64>(theirs)
                .bind(&self.name)
                .fetch_one(&self.pool)
                .await
                .unwrap()
                > 0
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
    }

    /// As when the service is stopped.
    pub async fn stop(self) {
        self.stopping.cancel();
        super::machine::soon(self.task).await.unwrap();
    }
}

/// Lets time pass for every lease until it has run out.
pub async fn expire_leases(pool: &PgPool) {
    sqlx::query(
        "UPDATE jobs SET lease_until = clock_timestamp() - interval '1 second'
         WHERE lease IS NOT NULL",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// Lets `time` pass for the system's unfinished job, but not for its lease, as
/// if it was spent on tries and the waits between them. A job that is due then
/// is due now: the time that it waits for a free place does not count. A step
/// that runs already does not notice.
pub async fn age(pool: &PgPool, system: SystemId, time: Duration) {
    sqlx::query(
        "UPDATE jobs SET step_since = step_since - make_interval(secs => $2),
             not_before = greatest(not_before - make_interval(secs => $2),
                                   least(not_before, clock_timestamp()))
         WHERE system_id = $1 AND state = 'waiting'",
    )
    .bind(system)
    .bind(time.as_secs_f64())
    .execute(pool)
    .await
    .unwrap();
}

/// Lets `time` pass while the job is due and nobody takes it.
pub async fn queue(pool: &PgPool, system: SystemId, time: Duration) {
    sqlx::query(
        "UPDATE jobs SET step_since = step_since - make_interval(secs => $2),
             not_before = not_before - make_interval(secs => $2),
             lease_until = lease_until - make_interval(secs => $2)
         WHERE system_id = $1 AND state = 'waiting'",
    )
    .bind(system)
    .bind(time.as_secs_f64())
    .execute(pool)
    .await
    .unwrap();
}

/// Waits until the system's last job has ended, and gives its state and error.
pub async fn ended(pool: &PgPool, system: SystemId) -> (String, Option<String>) {
    let waiting = async {
        loop {
            let last: Option<(String, Option<String>)> = sqlx::query_as(
                "SELECT state, error FROM jobs WHERE system_id = $1
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(system)
            .fetch_optional(pool)
            .await
            .unwrap();
            match last {
                Some(last) if last.0 != "waiting" => return last,
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    };
    if let Ok(last) = tokio::time::timeout(super::machine::HANGS, waiting).await {
        return last;
    }
    panic!("it hangs: {:?}", last_of(pool, Some(system)).await);
}

/// All that is known of the last job, of this system or of any, for a test that hangs.
pub async fn last_of(pool: &PgPool, system: Option<SystemId>) -> Option<String> {
    sqlx::query_scalar(
        "SELECT (to_jsonb(j) || jsonb_build_object('now', now()))::text FROM jobs j
         WHERE system_id = $1 OR $1 IS NULL ORDER BY created_at DESC LIMIT 1",
    )
    .bind(system)
    .fetch_optional(pool)
    .await
    .unwrap()
}
