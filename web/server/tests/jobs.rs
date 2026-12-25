//! Jobs, with steps that do what a test says.

use std::collections::HashMap;
use std::future::pending;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;
use triple_c_web::activity;
use triple_c_web::error::ApiError;
use triple_c_web::jobs::{self, Job, JobKind, JobTiming, Next, Phase, Running, To, Work};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::enrol::add_system;
use common::jobs::{
    actor, age, ended, expire_leases, fail, limited, queue, quick, retry, script, to, Tried,
    Worker, HOUR,
};
use common::machine::soon;
use common::{add_user, process_id, wait_for_blocked};

/// Goes through `a`, `b` and `c`.
fn onwards(job: &Job) -> Tried {
    to(match job.step.as_str() {
        "a" => To::Step("b"),
        "b" => To::Step("c"),
        _ => To::Done,
    })
}

/// Notes the step in the job's data.
fn note(job: &mut Running) {
    let step = json!(job.step);
    job.data.as_array_mut().unwrap().push(step);
}

/// Tells when the step that has it is dropped.
struct OnDrop(UnboundedSender<&'static str>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        let _ = self.0.send("dropped");
    }
}

async fn next<T>(from: &mut UnboundedReceiver<T>) -> T {
    soon(from.recv()).await.expect("nobody is left to tell")
}

async fn add(pool: &PgPool, system: SystemId, kind: JobKind) {
    let mut tx = pool.begin().await.unwrap();
    jobs::enqueue(&mut tx, system, kind, json!([]), actor())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn add_new(pool: &PgPool, kind: JobKind) -> SystemId {
    let system = SystemId(Uuid::new_v4());
    add(pool, system, kind).await;
    system
}

async fn data(pool: &PgPool, system: SystemId) -> Value {
    sqlx::query_scalar("SELECT data FROM jobs WHERE system_id = $1")
        .bind(system)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

const LEASES: &str = "SELECT count(*) FROM jobs WHERE lease IS NOT NULL";
const TEAMS: &str = "SELECT count(*) FROM teams";

/// Waits until `sql` counts `expected`.
async fn until_count(pool: &PgPool, sql: &'static str, expected: i64) {
    soon(async {
        while count(pool, sql).await != expected {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Locks every job until the transaction ends. Reading them is still possible.
async fn locked(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM jobs FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// A change to another table, for a step to make.
async fn team(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO teams (id, name, oidc_group) VALUES ($1, 'ops', 'ops')")
        .bind(Uuid::new_v4())
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

#[tokio::test]
async fn steps_run_in_order_and_are_saved() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let (seen, mut steps) = unbounded_channel();
    let work = {
        let pool = pool.clone();
        script(move |job| {
            let (pool, seen) = (pool.clone(), seen.clone());
            async move {
                // As somebody else sees it while the step runs.
                let saved = jobs::unfinished(&pool, job.system).await.unwrap().unwrap();
                seen.send((saved.step, saved.data)).unwrap();
                note(job);
                onwards(job)
            }
            .boxed()
        })
    };
    add(&pool, system, JobKind::Rebuild).await;
    let waiting = jobs::unfinished(&pool, system).await.unwrap().unwrap();
    assert_eq!((waiting.step.as_str(), waiting.data), ("", json!([])));
    assert_eq!(
        (waiting.kind, waiting.phase),
        (JobKind::Rebuild, Phase::Forward)
    );

    let worker = Worker::start(&pool, work, quick());

    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    assert_eq!(next(&mut steps).await, ("a".into(), json!([])));
    assert_eq!(next(&mut steps).await, ("b".into(), json!(["a"])));
    assert_eq!(next(&mut steps).await, ("c".into(), json!(["a", "b"])));
    assert!(steps.try_recv().is_err());
    assert_eq!(data(&pool, system).await, json!(["a", "b", "c"]));
    assert!(jobs::unfinished(&pool, system).await.unwrap().is_none());
    let log = activity::list(&pool, None, 10).await.unwrap();
    let [entry] = &log[..] else {
        panic!("expected one entry, got {log:?}");
    };
    assert_eq!(
        (entry.action.as_str(), entry.result.as_str()),
        ("rebuild_finished", "ok")
    );
    assert_eq!(entry.actor_label, "ann@example.com");
    assert_eq!(entry.address.as_deref(), Some("192.0.2.7"));
    assert_eq!(entry.target_id, Some(system.0));
    assert_eq!(entry.target_label.as_deref(), Some("box"));

    worker.stop().await;
    common::drop_test_db(pool).await;
}

/// So that a write of a step that was dropped changes nothing if it arrives
/// after the next one has begun.
#[tokio::test]
async fn each_step_has_a_lease_of_its_own() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut leases) = unbounded_channel();
    let work = {
        let pool = pool.clone();
        script(move |job| {
            let (pool, seen) = (pool.clone(), seen.clone());
            async move {
                let lease: Uuid = sqlx::query_scalar("SELECT lease FROM jobs")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                seen.send(lease).unwrap();
                onwards(job)
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());
    ended(&pool, system).await;

    let (a, b, c) = (
        next(&mut leases).await,
        next(&mut leases).await,
        next(&mut leases).await,
    );
    assert!(a != b && b != c && c != a);
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_second_job_is_a_conflict() {
    let pool = common::test_db().await;
    let system = SystemId(Uuid::new_v4());
    let enqueue = |tx| async move {
        let mut tx: sqlx::Transaction<'static, sqlx::Postgres> = tx;
        let added = jobs::enqueue(&mut tx, system, JobKind::Stop, json!([]), actor()).await;
        (tx, added)
    };

    let (mut first, added) = enqueue(pool.begin().await.unwrap()).await;
    added.unwrap();
    let holder = process_id(&mut first).await;
    let second = tokio::spawn(enqueue(pool.begin().await.unwrap()));
    wait_for_blocked(&pool, holder, 1).await;
    first.commit().await.unwrap();

    let (mut tx, refused) = soon(second).await.unwrap();
    match refused {
        Err(ApiError::Conflict(why)) => assert_eq!(
            why,
            "something else is being done with this system; wait until it is finished"
        ),
        other => panic!("expected a conflict, got {other:?}"),
    }
    // Another system's is none, in the same transaction.
    let other = SystemId(Uuid::new_v4());
    jobs::enqueue(&mut tx, other, JobKind::Stop, json!([]), actor())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(count(&pool, "SELECT count(*) FROM jobs").await, 2);

    // And once the first is finished, there can be another.
    let worker = Worker::start(&pool, script(|job| async { onwards(job) }.boxed()), quick());
    ended(&pool, system).await;
    add(&pool, system, JobKind::Start).await;
    ended(&pool, system).await;

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_killed_worker_is_continued_by_another() {
    let pool = common::test_db().await;
    // Also after the step saved something.
    for (killed_in, has_saved) in [
        ("a", false),
        ("b", false),
        ("c", false),
        ("a", true),
        ("b", true),
        ("c", true),
    ] {
        let system = add_new(&pool, JobKind::Create).await;
        let (seen, mut steps) = unbounded_channel();
        let hangs = {
            let seen = seen.clone();
            script(move |job| {
                let seen = seen.clone();
                async move {
                    if job.step == killed_in {
                        if has_saved {
                            note(job);
                            job.save().await?;
                        }
                        seen.send(job.step.clone()).unwrap();
                        return pending().await;
                    }
                    note(job);
                    onwards(job)
                }
                .boxed()
            })
        };
        let first = Worker::start(&pool, hangs, quick());
        assert_eq!(next(&mut steps).await, killed_in);
        first.kill().await;

        let work = script(move |job| {
            let seen = seen.clone();
            async move {
                seen.send(job.step.clone()).unwrap();
                if !job.data.as_array().unwrap().contains(&json!(job.step)) {
                    note(job);
                }
                onwards(job)
            }
            .boxed()
        });
        let second = Worker::start(&pool, work, quick());
        expire_leases(&pool).await;
        assert_eq!(ended(&pool, system).await.0, "done");
        assert_eq!(next(&mut steps).await, killed_in);
        assert_eq!(data(&pool, system).await, json!(["a", "b", "c"]));
        second.stop().await;
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_job_is_left_to_whoever_has_its_lease() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let hangs = script(move |job| {
        seen.send(job.system).unwrap();
        pending().boxed()
    });
    let first = Worker::start(&pool, hangs.clone(), quick());
    assert_eq!(next(&mut steps).await, system);

    // The second worker looks, and finds only what came later.
    let second = Worker::start(&pool, hangs, quick());
    for _ in 0..3 {
        let later = add_new(&pool, JobKind::Create).await;
        assert_eq!(next(&mut steps).await, later);
    }

    first.stop().await;
    second.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_job_that_somebody_is_taking_is_skipped() {
    let pool = common::test_db().await;
    let taken = add_new(&pool, JobKind::Create).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE jobs SET lease = gen_random_uuid(),
             lease_until = clock_timestamp() + interval '1 hour'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let (seen, mut steps) = unbounded_channel();
    let work = script(move |job| {
        seen.send(job.system).unwrap();
        async { to(To::Done) }.boxed()
    });
    let worker = Worker::start(&pool, work, quick());

    // Both before that is committed and after.
    let other = add_new(&pool, JobKind::Create).await;
    assert_eq!(next(&mut steps).await, other);
    tx.commit().await.unwrap();
    let other = add_new(&pool, JobKind::Create).await;
    assert_eq!(next(&mut steps).await, other);
    assert!(jobs::unfinished(&pool, taken).await.unwrap().is_some());

    worker.stop().await;
    assert!(steps.try_recv().is_err());
    common::drop_test_db(pool).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_workers_never_run_one_job_together() {
    let pool = common::test_db().await;
    for _ in 0..100 {
        add_new(&pool, JobKind::Start).await;
    }
    type Runs = HashMap<(Uuid, String), usize>;
    let runs: Arc<Mutex<Runs>> = Arc::default();
    let work = {
        let runs = runs.clone();
        script(move |job| {
            let key = (job.system.0, job.step.clone());
            *runs.lock().unwrap().entry(key).or_default() += 1;
            async move {
                tokio::task::yield_now().await;
                onwards(job)
            }
            .boxed()
        })
    };

    let workers = [(); 4].map(|()| Worker::start(&pool, work.clone(), quick()));
    until_count(&pool, "SELECT count(*) FROM jobs WHERE state = 'done'", 100).await;

    // No lease ran out, so nothing was run twice, let alone together.
    let runs = std::mem::take(&mut *runs.lock().unwrap());
    assert_eq!(runs.len(), 300);
    assert!(runs.values().all(|times| *times == 1), "{runs:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM activity").await, 100);
    for worker in workers {
        worker.stop().await;
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_suspended_worker_changes_nothing() {
    let pool = common::test_db().await;
    // What the suspended worker's step does when it wakes up.
    for how in ["save", "step", "done", "retry", "fail", "stop"] {
        let system = add_new(&pool, JobKind::Create).await;
        let (seen, mut steps) = unbounded_channel();
        let woken = Arc::new(Notify::new());
        let ran_after = Arc::new(AtomicBool::new(false));
        let suspended = {
            let (woken, pool, ran_after) = (woken.clone(), pool.clone(), ran_after.clone());
            script(move |job| {
                let (woken, pool, seen) = (woken.clone(), pool.clone(), seen.clone());
                let ran_after = ran_after.clone();
                async move {
                    let _dropped = OnDrop(seen.clone());
                    seen.send("began").unwrap();
                    woken.notified().await;
                    job.data = json!(["wrong"]);
                    let to = match how {
                        "save" => {
                            let refused = job.act_now().await.is_err() && job.save().await.is_err();
                            seen.send(if refused { "refused" } else { "allowed" })
                                .unwrap();
                            To::Done
                        }
                        "step" => To::Step("wrong"),
                        "done" => To::Done,
                        "retry" => return retry("wrong"),
                        _ => return fail("wrong"),
                    };
                    Ok(Next {
                        to,
                        tx: Some(team(&pool).await),
                        after: Some(Box::new(move || ran_after.store(true, Ordering::SeqCst))),
                    })
                }
                .boxed()
            })
        };
        // With no room to take the job again itself.
        let timing = JobTiming {
            at_once: 1,
            ..quick()
        };
        let first = Worker::start(&pool, suspended, timing);
        assert_eq!(next(&mut steps).await, "began");

        // Meanwhile another has the job.
        let (seen, mut others) = unbounded_channel();
        let hangs = script(move |job| {
            let seen = seen.clone();
            async move {
                job.data = json!(["right"]);
                job.save().await?;
                seen.send(()).unwrap();
                pending().await
            }
            .boxed()
        });
        // Only the lease of the first is there to run out.
        expire_leases(&pool).await;
        let second = Worker::start(&pool, hangs, quick());
        next(&mut others).await;
        let row = "SELECT to_jsonb(jobs) FROM jobs WHERE system_id = $1";
        let read = || async {
            let row: Value = sqlx::query_scalar(row)
                .bind(system)
                .fetch_one(&pool)
                .await
                .unwrap();
            row
        };
        let before = read().await;
        assert_eq!(before["data"], json!(["right"]));

        if how != "stop" {
            woken.notify_one();
        }
        let first = match how {
            // While its step still runs: it has nothing left to give back.
            "stop" => {
                first.stop().await;
                None
            }
            _ => Some(first),
        };
        if how == "save" {
            assert_eq!(next(&mut steps).await, "refused");
        }
        assert_eq!(next(&mut steps).await, "dropped");
        // Its worker has nothing more to do with the job once it has stopped.
        if let Some(first) = first {
            first.stop().await;
        }
        assert_eq!(read().await, before, "{how}");
        assert_eq!(count(&pool, TEAMS).await, 0, "{how}");
        assert_eq!(count(&pool, "SELECT count(*) FROM activity").await, 0);
        assert!(!ran_after.load(Ordering::SeqCst), "{how}");

        second.kill().await;
        sqlx::query("DELETE FROM jobs")
            .execute(&pool)
            .await
            .unwrap();
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_renewal_that_fails_drops_the_step() {
    let pool = common::test_db().await;
    add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let hangs = script(move |_| {
        let seen = seen.clone();
        async move {
            let _dropped = OnDrop(seen.clone());
            seen.send("began").unwrap();
            pending().await
        }
        .boxed()
    });
    let timing = JobTiming {
        // Also how long taking the job and each renewal may take. A job that was
        // taken too late would wait for the end of its lease.
        renew: Duration::from_secs(2),
        ..quick()
    };
    let worker = Worker::start(&pool, hangs, timing);
    assert_eq!(next(&mut steps).await, "began");

    // Renewals reach the database: one makes a shortened lease long again.
    sqlx::query("UPDATE jobs SET lease_until = clock_timestamp() + interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    until_count(
        &pool,
        "SELECT count(*) FROM jobs WHERE lease_until > clock_timestamp() + interval '30 minutes'",
        1,
    )
    .await;
    assert!(steps.try_recv().is_err());

    sqlx::query("UPDATE jobs SET lease = gen_random_uuid()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(next(&mut steps).await, "dropped");
    // The other's lease is not touched.
    assert_eq!(count(&pool, LEASES).await, 1);

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn acting_makes_the_lease_last_again() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut answers) = unbounded_channel();
    let work = script(move |job| {
        let seen = seen.clone();
        async move {
            // Only while nothing waits for the database.
            tokio::time::pause();
            tokio::time::advance(HOUR - Duration::from_secs(1)).await;
            tokio::time::resume();
            seen.send(job.act_now().await.is_ok()).unwrap();
            to(To::Done)
        }
        .boxed()
    });
    let timing = JobTiming {
        renew: HOUR * 2,
        // So that the worker does not ask the database meanwhile.
        at_once: 1,
        ..quick()
    };

    let worker = Worker::start(&pool, work, timing);

    // Without a time limit: the clock that is moved would be its own.
    assert!(answers.recv().await.unwrap());
    ended(&pool, system).await;
    worker.stop().await;
    common::drop_test_db(pool).await;
}

/// The lease counts from when it was asked for. How long the answer took is
/// time that somebody else has not waited.
#[tokio::test]
async fn no_action_with_a_lease_about_to_end() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut answers) = unbounded_channel();
    let go = Arc::new(Notify::new());
    let work = {
        let go = go.clone();
        script(move |job| {
            let (seen, go) = (seen.clone(), go.clone());
            async move {
                seen.send("began").unwrap();
                go.notified().await;
                let allowed = job.act_now().await.is_ok();
                seen.send(if allowed { "allowed" } else { "refused" })
                    .unwrap();
                to(To::Done)
            }
            .boxed()
        })
    };
    let late = Duration::from_millis(200);
    let timing = JobTiming {
        margin: HOUR - late,
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);
    assert_eq!(next(&mut answers).await, "began");

    let mut tx = locked(&pool).await;
    let holder = process_id(&mut tx).await;
    go.notify_one();
    wait_for_blocked(&pool, holder, 1).await;
    // The answer is this late at least.
    tokio::time::sleep(late).await;
    tx.commit().await.unwrap();

    assert_eq!(next(&mut answers).await, "refused");
    ended(&pool, system).await;
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn what_a_step_changed_is_saved_with_it_or_not_at_all() {
    let pool = common::test_db().await;
    // The step is saved, so is its change.
    let system = add_new(&pool, JobKind::Create).await;
    let work = {
        let pool = pool.clone();
        script(move |job| {
            let pool = pool.clone();
            async move {
                note(job);
                Ok(Next {
                    tx: Some(team(&pool).await),
                    ..To::Done.into()
                })
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());
    ended(&pool, system).await;
    assert_eq!(count(&pool, TEAMS).await, 1);
    worker.stop().await;
    sqlx::query("DELETE FROM teams")
        .execute(&pool)
        .await
        .unwrap();

    // The change cannot be saved, so neither is the step: it runs again.
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut tries) = unbounded_channel();
    let ran_after = Arc::new(AtomicUsize::new(0));
    let work = {
        let (pool, ran_after) = (pool.clone(), ran_after.clone());
        script(move |job| {
            let (pool, seen, after) = (pool.clone(), seen.clone(), ran_after.clone());
            async move {
                let is_first = job.error.is_none();
                seen.send((job.data.clone(), job.error.clone())).unwrap();
                note(job);
                let mut tx = team(&pool).await;
                if is_first {
                    let broken = sqlx::query("SELECT 1 / 0").execute(&mut *tx).await;
                    assert!(broken.is_err());
                }
                Ok(Next {
                    tx: Some(tx),
                    after: Some(Box::new(move || {
                        after.fetch_add(1, Ordering::SeqCst);
                    })),
                    ..To::Done.into()
                })
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());
    ended(&pool, system).await;
    assert_eq!(next(&mut tries).await, (json!([]), None));
    let internal = Some("internal error".to_string());
    assert_eq!(next(&mut tries).await, (json!([]), internal));
    assert_eq!(ran_after.load(Ordering::SeqCst), 1);
    assert_eq!(data(&pool, system).await, json!(["a"]));
    assert_eq!(count(&pool, TEAMS).await, 1);

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn what_a_failed_step_noted_is_forgotten_unless_saved() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let work = script(|job| {
        async move {
            if job.phase == Phase::Back {
                note(job);
                return to(To::Done);
            }
            job.data = json!(["saved"]);
            job.save().await?;
            job.data = json!(["not saved"]);
            // Nor does it matter what else a step does to its copy.
            job.phase = Phase::Back;
            job.step = "wrong".into();
            job.error = Some("wrong".into());
            fail("no")
        }
        .boxed()
    });
    let worker = Worker::start(&pool, work, quick());

    let reason = Some("no".to_string());
    assert_eq!(ended(&pool, system).await, ("failed".into(), reason));
    assert_eq!(data(&pool, system).await, json!(["saved", "undo"]));

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn after_runs_only_after_the_commit() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut events) = unbounded_channel();
    let go = Arc::new(Notify::new());
    let work = {
        let (go, seen) = (go.clone(), seen.clone());
        script(move |job| {
            let (go, seen) = (go.clone(), seen.clone());
            async move {
                seen.send(job.step.clone()).unwrap();
                if job.step == "b" {
                    return to(To::Done);
                }
                go.notified().await;
                Ok(Next {
                    after: Some(Box::new(move || {
                        seen.send("after".into()).unwrap();
                        panic!("this harms nobody");
                    })),
                    ..To::Step("b").into()
                })
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());
    assert_eq!(next(&mut events).await, "a");

    // Saving the step has to wait for this.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM jobs FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let holder = process_id(&mut tx).await;
    go.notify_one();
    wait_for_blocked(&pool, holder, 1).await;
    assert!(events.try_recv().is_err());
    tx.commit().await.unwrap();

    // Before the next step, which may count on it.
    assert_eq!(next(&mut events).await, "after");
    assert_eq!(next(&mut events).await, "b");
    ended(&pool, system).await;
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn the_end_and_its_entry_are_one_commit() {
    let pool = common::test_db().await;
    sqlx::query("ALTER TABLE activity ADD CONSTRAINT refused CHECK (action <> 'stop_finished')")
        .execute(&pool)
        .await
        .unwrap();
    let system = add_new(&pool, JobKind::Stop).await;
    let worker = Worker::start(&pool, script(|_| async { to(To::Done) }.boxed()), quick());

    until_count(&pool, "SELECT count(*) FROM jobs WHERE tries > 1", 1).await;
    assert!(jobs::unfinished(&pool, system).await.unwrap().is_some());
    sqlx::query("ALTER TABLE activity DROP CONSTRAINT refused")
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    assert_eq!(count(&pool, "SELECT count(*) FROM activity").await, 1);
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_failure_goes_back_and_keeps_its_reason() {
    let pool = common::test_db().await;
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    add(&pool, system, JobKind::Delete).await;
    let (seen, mut steps) = unbounded_channel();
    let work = {
        let pool = pool.clone();
        script(move |job| {
            let (pool, seen) = (pool.clone(), seen.clone());
            async move {
                seen.send((job.step.clone(), job.phase, job.error.clone()))
                    .unwrap();
                match job.step.as_str() {
                    "a" => to(To::Step("b")),
                    "b" => fail("there is another disk"),
                    "undo" if job.data == json!([]) => {
                        note(job);
                        job.save().await?;
                        retry("Proxmox does not answer")
                    }
                    "undo" => to(To::Step("last")),
                    _ => {
                        // The entry has the system's name all the same.
                        let mut tx = pool.begin().await.unwrap();
                        sqlx::query("DELETE FROM systems")
                            .execute(&mut *tx)
                            .await
                            .unwrap();
                        Ok(Next {
                            tx: Some(tx),
                            ..To::Done.into()
                        })
                    }
                }
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());

    let reason = Some("there is another disk".to_string());
    assert_eq!(
        ended(&pool, system).await,
        ("failed".into(), reason.clone())
    );
    for (step, phase, error) in [
        ("a", Phase::Forward, &None),
        ("b", Phase::Forward, &None),
        ("undo", Phase::Back, &reason),
        ("undo", Phase::Back, &reason),
        ("last", Phase::Back, &reason),
    ] {
        assert_eq!(next(&mut steps).await, (step.into(), phase, error.clone()));
    }
    let log = activity::list(&pool, None, 10).await.unwrap();
    let [entry] = &log[..] else {
        panic!("expected one entry, got {log:?}");
    };
    assert_eq!(
        (entry.action.as_str(), entry.result.as_str()),
        ("delete_finished", "failed")
    );
    assert_eq!(entry.detail, json!({ "error": "there is another disk" }));
    assert_eq!(entry.target_label.as_deref(), Some("box"));

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_step_over_its_limit_goes_back() {
    let pool = common::test_db().await;
    let too_long = r#"the step "a" took too long"#;
    let away = "Proxmox does not answer";
    for (how, reason) in [
        // It never returns, and is dropped.
        ("hangs", too_long.to_string()),
        ("fails", format!("{away} ({too_long})")),
        ("waits", too_long.to_string()),
        ("repeats", too_long.to_string()),
    ] {
        let system = add_new(&pool, JobKind::Create).await;
        let (seen, mut steps) = unbounded_channel();
        let work = limited(Some(HOUR), move |job| {
            let seen = seen.clone();
            async move {
                seen.send(job.phase).unwrap();
                match (job.phase, how) {
                    (Phase::Back, _) => to(To::Done),
                    (_, "hangs") => pending().await,
                    (_, "fails") => retry(away),
                    (_, "waits") => to(To::Again(Duration::ZERO)),
                    _ => to(To::Step("a")),
                }
            }
            .boxed()
        });
        // Its first try, during which the step's time runs out.
        let timing = JobTiming {
            last_try: Duration::from_millis(1),
            ..quick()
        };
        let first = script(|_| pending().boxed());
        let before = Worker::start(&pool, first, timing);
        until_count(
            &pool,
            "SELECT count(*) FROM jobs WHERE step = 'a' AND state = 'waiting'",
            1,
        )
        .await;
        before.stop().await;
        age(&pool, system, HOUR).await;

        let worker = Worker::start(&pool, work, timing);

        assert_eq!(
            ended(&pool, system).await,
            ("failed".into(), Some(reason)),
            "{how}"
        );
        // Even then it is tried once more: what it waited for may be there.
        assert_eq!(next(&mut steps).await, Phase::Forward);
        assert_eq!(next(&mut steps).await, Phase::Back);
        worker.stop().await;
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_step_has_its_whole_limit() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let tries = Arc::new(AtomicUsize::new(0));
    let work = {
        let tries = tries.clone();
        limited(Some(HOUR), move |job| {
            let n = tries.fetch_add(1, Ordering::SeqCst);
            async move {
                match n {
                    0 => retry("not yet"),
                    1 => to(To::Again(Duration::ZERO)),
                    _ => onwards(job),
                }
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());

    // The failed try is no longer the job's error once the step succeeded.
    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    assert_eq!(tries.load(Ordering::SeqCst), 5);

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn going_back_never_gives_up() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut tries) = unbounded_channel();
    let may_end = Arc::new(AtomicBool::new(false));
    let work = {
        let may_end = may_end.clone();
        // Of no time at all: every try is over its limit.
        limited(Some(Duration::ZERO), move |job| {
            let (seen, may_end) = (seen.clone(), may_end.clone());
            async move {
                if job.phase == Phase::Forward {
                    return fail("first");
                }
                seen.send(job.step.clone()).unwrap();
                if job.step == "last" {
                    // Waiting is no reason to begin anew either.
                    let waited = job.data.as_array().unwrap().contains(&json!("last"));
                    note(job);
                    return to(if waited {
                        To::Done
                    } else {
                        To::Again(Duration::ZERO)
                    });
                }
                match may_end.load(Ordering::SeqCst) {
                    true => to(To::Step("last")),
                    false if job.data == json!([]) => {
                        note(job);
                        job.save().await?;
                        // Hangs once.
                        pending().await
                    }
                    false => fail("another"),
                }
            }
            .boxed()
        })
    };
    let timing = JobTiming {
        last_try: Duration::from_millis(200),
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    for _ in 0..10 {
        assert_eq!(next(&mut tries).await, "undo");
    }
    let job = jobs::unfinished(&pool, system).await.unwrap().unwrap();
    assert_eq!(job.phase, Phase::Back);
    assert_eq!(job.error.as_deref(), Some("first"));
    may_end.store(true, Ordering::SeqCst);

    let reason = Some("first".to_string());
    assert_eq!(ended(&pool, system).await, ("failed".into(), reason));
    worker.stop().await;
    let mut rest = Vec::new();
    while let Ok(step) = tries.try_recv() {
        rest.push(step);
    }
    let end = rest.iter().position(|step| step == "last").unwrap();
    assert_eq!(rest[end..], ["last", "last"]);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_panic_is_tried_again() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut errors) = unbounded_channel();
    let tries = AtomicUsize::new(0);
    let work = script(move |job| {
        let n = tries.fetch_add(1, Ordering::SeqCst);
        seen.send(job.error.clone()).unwrap();
        // Once before there is anything to await.
        assert_ne!(n, 0, "secret-1");
        async move {
            tokio::task::yield_now().await;
            assert_ne!(n, 1, "secret-2");
            to(To::Done)
        }
        .boxed()
    });
    let worker = Worker::start(&pool, work, quick());

    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    assert_eq!(next(&mut errors).await, None);
    assert_eq!(next(&mut errors).await.as_deref(), Some("internal error"));
    assert_eq!(next(&mut errors).await.as_deref(), Some("internal error"));

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn stopping_gives_leases_back() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let hangs = script(move |_| {
        let seen = seen.clone();
        async move {
            let _dropped = OnDrop(seen.clone());
            seen.send("began").unwrap();
            pending().await
        }
        .boxed()
    });
    let first = Worker::start(&pool, hangs.clone(), quick());
    assert_eq!(next(&mut steps).await, "began");

    first.stop().await;

    assert_eq!(next(&mut steps).await, "dropped");
    assert_eq!(count(&pool, LEASES).await, 0);
    // One that is stopping already takes nothing.
    let stopping = CancellationToken::new();
    stopping.cancel();
    let wake = Arc::new(Notify::new());
    soon(jobs::work(pool.clone(), hangs, wake, quick(), stopping)).await;
    assert!(steps.try_recv().is_err());
    // Another goes on at once, although no lease has run out.
    let work = script(|job| async { onwards(job) }.boxed());
    let second = Worker::start(&pool, work, quick());
    assert_eq!(ended(&pool, system).await.0, "done");

    second.stop().await;
    common::drop_test_db(pool).await;
}

/// The call that a dropped step had begun may still have its effect. Whoever
/// looks at the world before that would think it never happened.
#[tokio::test]
async fn a_call_under_way_is_waited_for() {
    let pool = common::test_db().await;
    let timing = JobTiming {
        call: HOUR,
        // Within this a step gets as far as its call, also on a busy machine.
        last_try: Duration::from_secs(1),
        ..quick()
    };
    const LATER: &str = "SELECT count(*) FROM jobs WHERE lease IS NULL AND state = 'waiting'
         AND not_before > clock_timestamp() + interval '50 minutes'";
    // The service stops, the step's time is up, and it panics.
    for (how, phase) in [
        ("stopped", Phase::Forward),
        ("overdue", Phase::Back),
        ("panicked", Phase::Forward),
    ] {
        let system = add_new(&pool, JobKind::Create).await;
        let (seen, mut steps) = unbounded_channel();
        let limit = (how == "overdue").then_some(Duration::ZERO);
        let work = limited(limit, move |job| {
            let seen = seen.clone();
            async move {
                job.act_now().await?;
                seen.send(()).unwrap();
                assert_ne!(how, "panicked");
                pending().await
            }
            .boxed()
        });
        let worker = Worker::start(&pool, work, timing);
        next(&mut steps).await;
        if how != "stopped" {
            until_count(&pool, LATER, 1).await;
        }
        worker.stop().await;
        assert_eq!(count(&pool, LATER).await, 1, "{how}");
        let job = jobs::unfinished(&pool, system).await.unwrap().unwrap();
        assert_eq!(job.phase, phase, "{how}");
        sqlx::query("DELETE FROM jobs")
            .execute(&pool)
            .await
            .unwrap();
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_job_that_waits_holds_up_nobody() {
    let pool = common::test_db().await;
    let (seen, mut steps) = unbounded_channel();
    let work = script(move |job| {
        seen.send(job.system).unwrap();
        async move {
            match job.kind {
                JobKind::Create => to(To::Again(HOUR)),
                JobKind::Rebuild => retry("Proxmox does not answer"),
                _ => to(To::Done),
            }
        }
        .boxed()
    });
    let timing = JobTiming {
        retry_first: HOUR,
        retry_most: HOUR,
        at_once: 1,
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);
    for kind in [JobKind::Create, JobKind::Rebuild] {
        let waits = add_new(&pool, kind).await;
        assert_eq!(next(&mut steps).await, waits);
    }

    let other = add_new(&pool, JobKind::Start).await;

    assert_eq!(next(&mut steps).await, other);
    assert_eq!(ended(&pool, other).await.0, "done");
    assert_eq!(count(&pool, LEASES).await, 0);
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn only_so_many_run_together() {
    let pool = common::test_db().await;
    for _ in 0..6 {
        add_new(&pool, JobKind::Start).await;
    }
    let (seen, mut steps) = unbounded_channel();
    let may_end = Arc::new(Semaphore::new(0));
    let running = Arc::new(AtomicUsize::new(0));
    let work = {
        let may_end = may_end.clone();
        script(move |_| {
            let (seen, may_end, running) = (seen.clone(), may_end.clone(), running.clone());
            async move {
                let others = running.fetch_add(1, Ordering::SeqCst);
                seen.send(others).unwrap();
                may_end.acquire().await.unwrap().forget();
                running.fetch_sub(1, Ordering::SeqCst);
                to(To::Done)
            }
            .boxed()
        })
    };
    let timing = JobTiming {
        at_once: 2,
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    next(&mut steps).await;
    next(&mut steps).await;
    // The worker looks for jobs many times meanwhile, if it does.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(steps.try_recv().is_err());
    for _ in 0..4 {
        may_end.add_permits(1);
        assert!(next(&mut steps).await < 2);
    }
    may_end.add_permits(2);
    until_count(&pool, "SELECT count(*) FROM jobs WHERE state = 'done'", 6).await;

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_new_job_wakes_the_worker() {
    let pool = common::test_db().await;
    let wake = Arc::new(Notify::new());
    let stopping = CancellationToken::new();
    let timing = JobTiming {
        poll: HOUR,
        ..quick()
    };
    let work = script(|_| async { to(To::Done) }.boxed());
    let worker = jobs::work(pool.clone(), work, wake.clone(), timing, stopping.clone());
    let worker = tokio::spawn(worker);

    for _ in 0..3 {
        let system = add_new(&pool, JobKind::Start).await;
        wake.notify_one();
        assert_eq!(ended(&pool, system).await.0, "done");
    }

    stopping.cancel();
    soon(worker).await.unwrap();
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn only_old_finished_jobs_are_removed() {
    let pool = common::test_db().await;
    let days = |days: u64| Duration::from_secs(days * 24 * 3600);
    let work = script(|_| async { to(To::Done) }.boxed());
    let worker = Worker::start(&pool, work, quick());
    let (old, new) = (
        add_new(&pool, JobKind::Stop).await,
        add_new(&pool, JobKind::Stop).await,
    );
    ended(&pool, old).await;
    ended(&pool, new).await;
    worker.stop().await;
    let waiting = add_new(&pool, JobKind::Stop).await;
    for (system, age) in [(old, 31), (new, 29), (waiting, 31)] {
        sqlx::query(
            "UPDATE jobs SET created_at = created_at - make_interval(days => $2),
                 finished_at = finished_at - make_interval(days => $2)
             WHERE system_id = $1",
        )
        .bind(system)
        .bind(age)
        .execute(&pool)
        .await
        .unwrap();
    }

    assert_eq!(jobs::prune(&pool, days(30)).await.unwrap(), 1);

    let left: Vec<SystemId> =
        sqlx::query_scalar("SELECT system_id FROM jobs ORDER BY created_at DESC")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(left, [new, waiting]);
    common::drop_test_db(pool).await;
}

/// The database's clock can leave this process's behind, as when its machine
/// was paused. Then the lease has run out, but the step still runs.
#[tokio::test]
async fn a_worker_does_not_take_a_job_it_is_running() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let go = Arc::new(Notify::new());
    let work = {
        let go = go.clone();
        script(move |job| {
            let (seen, go) = (seen.clone(), go.clone());
            async move {
                seen.send(job.system).unwrap();
                if job.kind == JobKind::Create {
                    go.notified().await;
                    job.act_now().await?;
                }
                to(To::Done)
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());
    assert_eq!(next(&mut steps).await, system);

    expire_leases(&pool).await;

    // It has room, and has looked for jobs since.
    for _ in 0..3 {
        let other = add_new(&pool, JobKind::Start).await;
        assert_eq!(next(&mut steps).await, other);
        ended(&pool, other).await;
    }
    // Nobody else took it, so the step can still act and be saved.
    go.notify_one();
    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    assert!(steps.try_recv().is_err());
    worker.stop().await;
    common::drop_test_db(pool).await;
}

/// How many wait for a call to end, as nobody can act before.
const RESTING: &str = "SELECT count(*) FROM jobs WHERE lease IS NULL AND state = 'waiting'
     AND not_before > clock_timestamp() + interval '50 minutes'";

#[tokio::test]
async fn an_error_waits_for_a_call_that_may_still_take_effect() {
    let pool = common::test_db().await;
    let timing = JobTiming {
        call: HOUR,
        ..quick()
    };
    for (how, phase) in [
        ("fail", Phase::Back),
        ("retry", Phase::Forward),
        ("over", Phase::Back),
        ("again", Phase::Back),
    ] {
        let system = add_new(&pool, JobKind::Create).await;
        let is_over = ["over", "again"].contains(&how);
        let work = limited(is_over.then_some(Duration::ZERO), move |job| {
            async move {
                assert_eq!(job.phase, Phase::Forward);
                job.act_now().await?;
                match how {
                    "fail" => fail("the connection broke"),
                    "again" => to(To::Again(Duration::ZERO)),
                    _ => retry("the connection broke"),
                }
            }
            .boxed()
        });
        let worker = Worker::start(&pool, work, timing);
        until_count(&pool, RESTING, 1).await;
        let job = jobs::unfinished(&pool, system).await.unwrap().unwrap();
        assert_eq!(job.phase, phase, "{how}");
        worker.stop().await;
        clear(&pool).await;
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_error_after_an_answer_waits_for_nothing() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let tries = AtomicUsize::new(0);
    let work = script(move |job| {
        let n = tries.fetch_add(1, Ordering::SeqCst);
        async move {
            if job.phase == Phase::Back {
                return to(To::Done);
            }
            job.act_now().await?;
            job.answered();
            match n {
                0 => retry("not now"),
                _ => fail("never"),
            }
        }
        .boxed()
    });
    let timing = JobTiming {
        call: HOUR,
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    let reason = Some("never".to_string());
    assert_eq!(ended(&pool, system).await, ("failed".into(), reason));
    worker.stop().await;
    common::drop_test_db(pool).await;
}

async fn clear(pool: &PgPool) {
    sqlx::query("DELETE FROM jobs").execute(pool).await.unwrap();
}

/// Steps that tell when they begin, and fail or go on when they are told to.
fn on_command() -> (
    Arc<dyn Work>,
    UnboundedReceiver<String>,
    UnboundedSender<Tried>,
) {
    let (seen, steps) = unbounded_channel();
    let (command, commands) = unbounded_channel();
    let commands = Arc::new(tokio::sync::Mutex::new(commands));
    let work = limited(Some(HOUR), move |job| {
        let (seen, commands) = (seen.clone(), commands.clone());
        async move {
            seen.send(job.step.clone()).unwrap();
            if job.phase == Phase::Back {
                return to(To::Done);
            }
            commands.lock().await.recv().await.unwrap()
        }
        .boxed()
    });
    (work, steps, command)
}

#[tokio::test]
async fn a_limit_is_for_all_tries_of_a_step() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (work, mut steps, command) = on_command();
    let worker = Worker::start(&pool, work, quick());
    let tell = |what: Tried| assert!(command.send(what).is_ok());

    // An hour passes during the second try, and is noticed after the third.
    assert_eq!(next(&mut steps).await, "a");
    tell(retry("one"));
    assert_eq!(next(&mut steps).await, "a");
    age(&pool, system, HOUR).await;
    tell(to(To::Again(Duration::ZERO)));
    assert_eq!(next(&mut steps).await, "a");
    tell(retry("three"));

    assert_eq!(next(&mut steps).await, "undo");
    let reason = r#"three (the step "a" took too long)"#.to_string();
    assert_eq!(ended(&pool, system).await, ("failed".into(), Some(reason)));
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn each_step_has_a_limit_of_its_own() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (work, mut steps, command) = on_command();
    let worker = Worker::start(&pool, work, quick());
    let tell = |what: Tried| assert!(command.send(what).is_ok());

    for step in ["a", "b", "c"] {
        assert_eq!(next(&mut steps).await, step);
        age(&pool, system, HOUR / 2).await;
        tell(retry("not yet"));
        assert_eq!(next(&mut steps).await, step);
        age(&pool, system, HOUR / 2).await;
        tell(match step {
            "a" => to(To::Step("b")),
            "b" => to(To::Step("c")),
            _ => to(To::Done),
        });
    }

    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_last_try_has_time_to_succeed() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (work, mut steps, command) = on_command();
    let worker = Worker::start(&pool, work, quick());
    assert_eq!(next(&mut steps).await, "a");
    age(&pool, system, HOUR * 2).await;
    command.send(to(To::Again(Duration::ZERO))).ok().unwrap();

    assert_eq!(next(&mut steps).await, "a");
    // Any time at all is more than its limit has left.
    tokio::time::sleep(Duration::from_millis(100)).await;
    command.send(to(To::Done)).ok().unwrap();

    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn waiting_for_a_place_uses_up_no_limit() {
    let pool = common::test_db().await;
    // After a crash, a job is due when its lease has run out.
    for is_killed in [false, true] {
        let system = add_new(&pool, JobKind::Create).await;
        let (work, mut steps, _command) = on_command();
        let before = Worker::start(&pool, work, quick());
        assert_eq!(next(&mut steps).await, "a");
        match is_killed {
            true => before.kill().await,
            false => before.stop().await,
        }
        expire_leases(&pool).await;
        queue(&pool, system, HOUR * 2).await;

        let (work, mut steps, command) = on_command();
        let worker = Worker::start(&pool, work, quick());
        assert_eq!(next(&mut steps).await, "a");
        command.send(retry("not yet")).ok().unwrap();
        assert_eq!(next(&mut steps).await, "a");
        command.send(to(To::Done)).ok().unwrap();

        assert_eq!(ended(&pool, system).await, ("done".into(), None));
        worker.stop().await;
    }
    common::drop_test_db(pool).await;
}

/// Each try is due long before somebody looks for it.
#[tokio::test]
async fn a_step_that_is_tried_often_has_no_more_time() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut ages) = unbounded_channel();
    let work = script(move |job| {
        seen.send((Instant::now(), job.step_age())).unwrap();
        async { to(To::Again(Duration::from_millis(20))) }.boxed()
    });
    let timing = JobTiming {
        poll: Duration::from_millis(100),
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    let (begun, first) = next(&mut ages).await;
    let mut last = (begun, first);
    for _ in 0..10 {
        last = next(&mut ages).await;
    }

    let (passed, counted) = (last.0 - begun, last.1 - first);
    assert!(passed > timing.poll * 8, "{passed:?}");
    assert!(counted > passed / 2, "{counted:?} of {passed:?}");
    assert!(counted < passed * 11 / 10, "{counted:?} of {passed:?}");
    worker.stop().await;
    sqlx::query("DELETE FROM jobs WHERE system_id = $1")
        .bind(system)
        .execute(&pool)
        .await
        .unwrap();
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_try_without_a_limit_ends_too() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Delete).await;
    let tries = AtomicUsize::new(0);
    let work = script(move |job| {
        let n = tries.fetch_add(1, Ordering::SeqCst);
        async move {
            match n {
                0 => pending().await,
                // It did not go back.
                _ => onwards(job),
            }
        }
        .boxed()
    });
    let timing = JobTiming {
        longest_try: Duration::from_millis(100),
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn after_the_point_of_no_return_nothing_goes_back() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Rebuild).await;
    let (seen, mut steps) = unbounded_channel();
    let tries = AtomicUsize::new(0);
    // Every try is over its limit.
    let work = limited(Some(Duration::ZERO), move |job| {
        let n = tries.fetch_add(1, Ordering::SeqCst);
        seen.send((job.step.clone(), job.phase)).unwrap();
        async move {
            match n {
                0 => to(To::StepForGood("clean")),
                1 => fail("there is another disk"),
                2 => retry("Proxmox does not answer"),
                3 => to(To::Again(Duration::ZERO)),
                4 => pending().await,
                // It holds for the steps after it too.
                5 => to(To::Step("last")),
                6 => fail("no"),
                _ => to(To::Done),
            }
        }
        .boxed()
    });
    let timing = JobTiming {
        last_try: Duration::from_millis(100),
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    assert_eq!(ended(&pool, system).await, ("done".into(), None));
    for step in [
        "a", "clean", "clean", "clean", "clean", "clean", "last", "last",
    ] {
        assert_eq!(next(&mut steps).await, (step.into(), Phase::Forward));
    }
    worker.stop().await;
    common::drop_test_db(pool).await;
}

/// Panics when asked for what `at` says, until `is_well`.
struct Unwell {
    at: &'static str,
    is_well: Arc<AtomicBool>,
}

impl Unwell {
    fn asked(&self, what: &str) {
        assert!(what != self.at || self.is_well.load(Ordering::SeqCst));
    }
}

impl Work for Unwell {
    fn first(&self, _: JobKind, phase: Phase) -> &'static str {
        match phase {
            Phase::Forward => {
                self.asked("first");
                "a"
            }
            Phase::Back => {
                self.asked("first back");
                "undo"
            }
        }
    }

    fn limit(&self, _: &Job) -> Option<Duration> {
        self.asked("limit");
        None
    }

    fn run<'a>(&'a self, job: &'a mut Running) -> BoxFuture<'a, Tried> {
        async move {
            match (job.phase, self.at) {
                (Phase::Forward, "first back") => fail("it is full"),
                _ => to(To::Done),
            }
        }
        .boxed()
    }
}

#[tokio::test]
async fn a_panic_outside_of_a_step_is_a_failed_try() {
    let pool = common::test_db().await;
    let full = Some("it is full".to_string());
    for (at, waits_with, end) in [
        ("first", "internal error", ("done".to_string(), None)),
        ("limit", "internal error", ("done".to_string(), None)),
        ("first back", "it is full", ("failed".to_string(), full)),
    ] {
        let system = add_new(&pool, JobKind::Create).await;
        let is_well = Arc::new(AtomicBool::new(false));
        let unwell = Unwell {
            at,
            is_well: is_well.clone(),
        };
        let worker = Worker::start(&pool, Arc::new(unwell), quick());

        // It is tried again and again, and gives its lease back in between.
        until_count(&pool, "SELECT count(*) FROM jobs WHERE tries > 2", 1).await;
        let job = jobs::unfinished(&pool, system).await.unwrap().unwrap();
        assert_eq!(job.error.as_deref(), Some(waits_with), "{at}");

        is_well.store(true, Ordering::SeqCst);
        assert_eq!(ended(&pool, system).await, end, "{at}");
        worker.stop().await;
        clear(&pool).await;
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_renewal_without_an_answer_gives_the_job_back() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let tries = AtomicUsize::new(0);
    let work = script(move |_| {
        let (seen, n) = (seen.clone(), tries.fetch_add(1, Ordering::SeqCst));
        async move {
            if n > 0 {
                return to(To::Done);
            }
            let _dropped = OnDrop(seen.clone());
            seen.send("began").unwrap();
            pending().await
        }
        .boxed()
    });
    let timing = JobTiming {
        renew: Duration::from_millis(500),
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);
    assert_eq!(next(&mut steps).await, "began");

    let tx = locked(&pool).await;
    assert_eq!(next(&mut steps).await, "dropped");
    tx.commit().await.unwrap();

    // The lease would last another hour.
    assert_eq!(ended(&pool, system).await.0, "done");
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_save_without_an_answer_does_not_keep_the_place() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let go = Arc::new(Notify::new());
    let work = {
        let go = go.clone();
        script(move |job| {
            let (seen, go) = (seen.clone(), go.clone());
            async move {
                seen.send(job.system).unwrap();
                if job.kind == JobKind::Create {
                    go.notified().await;
                }
                to(To::Done)
            }
            .boxed()
        })
    };
    let timing = JobTiming {
        lease: Duration::from_millis(500),
        at_once: 1,
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);
    assert_eq!(next(&mut steps).await, system);
    let mut tx = locked(&pool).await;
    let holder = process_id(&mut tx).await;
    go.notify_one();
    wait_for_blocked(&pool, holder, 1).await;

    let other = add_new(&pool, JobKind::Start).await;

    assert_eq!(next(&mut steps).await, other);
    drop(tx);
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn stopping_takes_no_longer_than_it_may() {
    let pool = common::test_db().await;
    let timing = JobTiming {
        stop: Duration::from_millis(100),
        ..quick()
    };
    // While it looks for jobs, saves one, and gives one back. Each would wait
    // for an hour, or for 3 seconds at least.
    for how in ["claiming", "saving", "giving back"] {
        let work = script(move |_| {
            async move {
                match how {
                    "saving" => to(To::Done),
                    _ => pending().await,
                }
            }
            .boxed()
        });
        let from = &pool;
        let lock = |sql: &'static str| async move {
            let mut tx = from.begin().await.unwrap();
            sqlx::query(sql).execute(&mut *tx).await.unwrap();
            let holder = process_id(&mut tx).await;
            (tx, holder)
        };
        let (worker, tx) = match how {
            "claiming" => {
                let (tx, holder) = lock("LOCK TABLE jobs").await;
                let worker = Worker::start(&pool, work, timing);
                wait_for_blocked(&pool, holder, 1).await;
                (worker, tx)
            }
            "saving" => {
                // The end of the job needs an entry there.
                let (tx, holder) = lock("LOCK TABLE activity").await;
                add_new(&pool, JobKind::Create).await;
                let worker = Worker::start(&pool, work, timing);
                wait_for_blocked(&pool, holder, 1).await;
                (worker, tx)
            }
            _ => {
                add_new(&pool, JobKind::Create).await;
                let worker = Worker::start(&pool, work, timing);
                until_count(&pool, "SELECT count(*) FROM jobs WHERE step = 'a'", 1).await;
                (worker, locked(&pool).await)
            }
        };

        let began = std::time::Instant::now();
        worker.stop().await;
        assert!(began.elapsed() < Duration::from_secs(2), "{how}");

        tx.rollback().await.unwrap();
        clear(&pool).await;
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn closing_ends_the_jobs_too() {
    let pool = common::test_db().await;
    let state = common::state(pool.clone());
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let work = script(move |job| {
        seen.send(job.system).unwrap();
        pending().boxed()
    });
    let worker = tokio::spawn(jobs::work(
        pool.clone(),
        work,
        state.wake_jobs.clone(),
        quick(),
        state.stopping.clone(),
    ));
    assert_eq!(next(&mut steps).await, system);

    soon(state.close(worker)).await;

    assert_eq!(count(&pool, LEASES).await, 0);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn no_step_begins_once_the_service_stops() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let (seen, mut steps) = unbounded_channel();
    let stopping = CancellationToken::new();
    let work = {
        let stopping = stopping.clone();
        script(move |job| {
            seen.send(job.step.clone()).unwrap();
            stopping.cancel();
            async move { onwards(job) }.boxed()
        })
    };
    let wake = Arc::new(Notify::new());
    soon(jobs::work(pool.clone(), work, wake, quick(), stopping)).await;

    assert_eq!(next(&mut steps).await, "a");
    assert!(steps.try_recv().is_err());
    let job = jobs::unfinished(&pool, system).await.unwrap().unwrap();
    assert_eq!(job.step, "b");
    assert_eq!(count(&pool, LEASES).await, 0);
    common::drop_test_db(pool).await;
}

/// All connections of the service's pool are taken, by requests for example.
#[tokio::test]
async fn jobs_have_connections_of_their_own() {
    let pool = common::test_db().await;
    let system = add_new(&pool, JobKind::Create).await;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let mut taken = Vec::new();
    for _ in 0..pool.options().get_max_connections() {
        taken.push(pool.acquire().await.unwrap());
    }

    let work = script(|job| async { onwards(job) }.boxed());
    let worker = Worker::start(&pool, work, quick());

    assert_eq!(ended(&admin, system).await.0, "done");
    drop(taken);
    worker.stop().await;
    admin.close().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn waits_between_tries_get_longer() {
    let pool = common::test_db().await;
    add_new(&pool, JobKind::Create).await;
    let work = script(|_| async { retry("not yet") }.boxed());
    let timing = JobTiming {
        retry_first: HOUR,
        retry_most: HOUR * 4,
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    for (tries, hours) in [(1, 1), (2, 2), (3, 4), (4, 4)] {
        soon(async {
            loop {
                let now: Option<i32> = sqlx::query_scalar(
                    "SELECT round(extract(epoch FROM not_before - clock_timestamp()) / 3600)::int
                     FROM jobs WHERE tries = $1",
                )
                .bind(tries)
                .fetch_optional(&pool)
                .await
                .unwrap();
                match now {
                    Some(now) => return assert_eq!(now, hours, "after {tries}"),
                    None => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        })
        .await;
        sqlx::query("UPDATE jobs SET not_before = clock_timestamp()")
            .execute(&pool)
            .await
            .unwrap();
    }

    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn whoever_waits_longest_is_first() {
    let pool = common::test_db().await;
    let mut systems = Vec::new();
    for hours in [2, 3, 1] {
        let system = add_new(&pool, JobKind::Create).await;
        queue(&pool, system, HOUR * hours).await;
        systems.push(system);
    }
    let (seen, mut steps) = unbounded_channel();
    let work = script(move |job| {
        seen.send(job.system).unwrap();
        async { to(To::Done) }.boxed()
    });
    let timing = JobTiming {
        at_once: 1,
        ..quick()
    };
    let worker = Worker::start(&pool, work, timing);

    for n in [1, 0, 2] {
        assert_eq!(next(&mut steps).await, systems[n]);
    }
    worker.stop().await;
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_lost_answer_to_a_commit_is_looked_up() {
    let pool = common::test_db().await;
    // The connection breaks right after the COMMIT, or right before.
    for (cut, to_next) in [
        (Cut::After, To::Step("b")),
        (Cut::After, To::Again(Duration::ZERO)),
        (Cut::After, To::Done),
        (Cut::Before, To::Step("b")),
        (Cut::Before, To::Done),
    ] {
        let proxy = Proxy::start(&pool).await;
        let system = add_new(&pool, JobKind::Create).await;
        let (seen, mut events) = unbounded_channel();
        let work = {
            let (through, armed) = (proxy.pool.clone(), proxy.armed.clone());
            let tries = AtomicUsize::new(0);
            script(move |job| {
                let (through, armed, seen) = (through.clone(), armed.clone(), seen.clone());
                let n = tries.fetch_add(1, Ordering::SeqCst);
                async move {
                    seen.send(job.step.clone()).unwrap();
                    if n > 0 && (cut == Cut::After || job.step == "b") {
                        return to(To::Done);
                    }
                    let tx = Some(team(&through).await);
                    if n == 0 {
                        *armed.lock().unwrap() = Some(cut);
                    }
                    Ok(Next {
                        to: to_next,
                        tx,
                        after: Some(Box::new(move || seen.send("after".into()).unwrap())),
                    })
                }
                .boxed()
            })
        };
        let worker = Worker::start(&proxy.pool, work, quick());

        // Not after an hour, when its lease has run out.
        assert_eq!(ended(&pool, system).await, ("done".into(), None));
        worker.stop().await;
        assert!(proxy.armed.lock().unwrap().is_none(), "nothing was cut");
        let mut all = Vec::new();
        while let Ok(event) = events.try_recv() {
            all.push(event);
        }
        let expected: &[&str] = match (cut, to_next) {
            (Cut::After, To::Step(_)) => &["a", "after", "b"],
            (Cut::After, To::Again(_)) => &["a", "after", "a"],
            (Cut::After, _) => &["a", "after"],
            (Cut::Before, To::Step(_)) => &["a", "a", "after", "b"],
            (Cut::Before, _) => &["a", "a", "after"],
        };
        assert_eq!(all, expected);
        assert_eq!(count(&pool, TEAMS).await, 1);
        for sql in ["DELETE FROM teams", "DELETE FROM jobs"] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        proxy.pool.close().await;
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_failed_commit_of_somebody_elses_job_is_no_success() {
    let pool = common::test_db().await;
    add_new(&pool, JobKind::Create).await;
    let (seen, mut events) = unbounded_channel();
    let work = {
        let pool = pool.clone();
        script(move |_| {
            let (pool, seen) = (pool.clone(), seen.clone());
            async move {
                sqlx::query("UPDATE jobs SET lease = gen_random_uuid()")
                    .execute(&pool)
                    .await
                    .unwrap();
                let mut tx = team(&pool).await;
                let broken = sqlx::query("SELECT 1 / 0").execute(&mut *tx).await;
                seen.send(if broken.is_err() { "broken" } else { "whole" })
                    .unwrap();
                Ok(Next {
                    tx: Some(tx),
                    after: Some(Box::new(move || seen.send("after").unwrap())),
                    ..To::Done.into()
                })
            }
            .boxed()
        })
    };
    let worker = Worker::start(&pool, work, quick());

    assert_eq!(next(&mut events).await, "broken");
    worker.stop().await;
    assert!(events.try_recv().is_err());
    assert_eq!(count(&pool, LEASES).await, 1);
    common::drop_test_db(pool).await;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cut {
    Before,
    After,
}

/// Stands between a pool and the database, and cuts a connection at its next
/// COMMIT when it is armed.
struct Proxy {
    pool: PgPool,
    armed: Arc<Mutex<Option<Cut>>>,
}

impl Proxy {
    async fn start(direct: &PgPool) -> Proxy {
        let options = (*direct.connect_options()).clone();
        let database = (options.get_host().to_string(), options.get_port());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let armed: Arc<Mutex<Option<Cut>>> = Arc::default();
        let cut = armed.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let server = TcpStream::connect(database.clone()).await.unwrap();
                tokio::spawn(Proxy::pass(client, server, cut.clone()));
            }
        });
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect_lazy_with(options.host("127.0.0.1").port(port));
        Proxy { pool, armed }
    }

    async fn pass(mut client: TcpStream, mut server: TcpStream, armed: Arc<Mutex<Option<Cut>>>) {
        let (mut asked, mut answered) = (vec![0; 1 << 16], vec![0; 1 << 16]);
        loop {
            tokio::select! {
                n = client.read(&mut asked) => {
                    let Ok(n @ 1..) = n else { return };
                    let is_commit = asked[..n].windows(6).any(|bytes| bytes == b"COMMIT");
                    let cut = is_commit.then(|| armed.lock().unwrap().take()).flatten();
                    if cut == Some(Cut::Before) {
                        return;
                    }
                    server.write_all(&asked[..n]).await.unwrap();
                    if cut == Some(Cut::After) {
                        // It is done once it is answered.
                        let n = server.read(&mut answered).await.unwrap();
                        assert!(answered[..n].windows(6).any(|bytes| bytes == b"COMMIT"));
                        return;
                    }
                }
                n = server.read(&mut answered) => {
                    let Ok(n @ 1..) = n else { return };
                    if client.write_all(&answered[..n]).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn jobs_of_many_systems_are_found_at_once() {
    let pool = common::test_db().await;
    let work = script(|job| {
        async move {
            match job.kind {
                JobKind::Stop if job.phase == Phase::Forward => fail("it is locked"),
                _ => to(To::Done),
            }
        }
        .boxed()
    });
    let worker = Worker::start(&pool, work, quick());
    let failed = add_new(&pool, JobKind::Stop).await;
    ended(&pool, failed).await;
    let recovered = add_new(&pool, JobKind::Stop).await;
    ended(&pool, recovered).await;
    add(&pool, recovered, JobKind::Start).await;
    ended(&pool, recovered).await;
    worker.stop().await;
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let waiting = add_new(&pool, JobKind::Create).await;
    add(&pool, failed, JobKind::Delete).await;
    let none = SystemId(Uuid::new_v4());

    let asked = [failed, recovered, none];
    let unfinished = jobs::unfinished_of(&pool, &asked).await.unwrap();
    // Not `waiting`, which was not asked for.
    assert_eq!(unfinished.len(), 1);
    assert_eq!(unfinished[&failed].kind, JobKind::Delete);
    assert_eq!(unfinished[&failed].system, failed);

    let finished = jobs::last_finished_of(&pool, &asked).await.unwrap();
    assert_eq!(finished.len(), 2);
    let last = &finished[&failed];
    assert!(last.has_failed && last.finished_at < before);
    assert_eq!(last.job.error.as_deref(), Some("it is locked"));
    let last = &finished[&recovered];
    assert!(!last.has_failed);
    assert_eq!((last.job.kind, &last.job.error), (JobKind::Start, &None));

    // Even if another job was done since.
    for system in [failed, recovered] {
        let last = jobs::last_failed(&pool, system).await.unwrap().unwrap();
        assert!(last.has_failed);
        assert_eq!(last.job.kind, JobKind::Stop);
        assert_eq!(last.job.error.as_deref(), Some("it is locked"));
    }
    for system in [waiting, none] {
        assert!(jobs::last_failed(&pool, system).await.unwrap().is_none());
    }
    common::drop_test_db(pool).await;
}

/// There is no time for one after the other: the service is killed 15 seconds
/// after it was told to stop.
#[tokio::test(start_paused = true)]
async fn jobs_end_while_the_sockets_are_closed() {
    // Never connects.
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    let state = common::state(pool);
    let _open = state.sockets.token();
    let jobs = tokio::spawn(tokio::time::sleep(JobTiming::default().stop));

    let began = tokio::time::Instant::now();
    state.close(jobs).await;

    assert_eq!(began.elapsed().as_secs(), 3);
}
