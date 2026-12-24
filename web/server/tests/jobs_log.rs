//! What jobs write to the server's log. In a test binary of its own, which has
//! the whole process's log to itself.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::json;
use tracing::Level;
use triple_c_web::jobs::{self, Job, JobKind, Phase, Running, To, Work};
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::jobs::{actor, ended, fail, quick, script, to, Tried, Worker};
use common::log::Log;

/// Panics at its first `first` and its first `limit`.
#[derive(Default)]
struct Unwell {
    first: AtomicUsize,
    limit: AtomicUsize,
}

impl Work for Unwell {
    fn first(&self, _: JobKind, _: Phase) -> &'static str {
        assert_ne!(self.first.fetch_add(1, Ordering::SeqCst), 0);
        "a"
    }

    fn limit(&self, _: &Job) -> Option<Duration> {
        assert_ne!(self.limit.fetch_add(1, Ordering::SeqCst), 0);
        None
    }

    fn run<'a>(&'a self, _: &'a mut Running) -> BoxFuture<'a, Tried> {
        async { to(To::Done) }.boxed()
    }
}

#[tokio::test]
async fn what_an_admin_has_to_know_is_an_error_in_the_log() {
    let log = Log::capture(Level::ERROR);
    let pool = common::test_db().await;
    let failing = {
        let tries = AtomicUsize::new(0);
        script(move |_| {
            let n = tries.fetch_add(1, Ordering::SeqCst);
            async move {
                match n {
                    0 => fail("the first reason"),
                    1 => fail("the disk is still there"),
                    _ => to(To::Done),
                }
            }
            .boxed()
        })
    };
    let past_return = {
        let tries = AtomicUsize::new(0);
        script(move |_| {
            let n = tries.fetch_add(1, Ordering::SeqCst);
            async move {
                match n {
                    0 => to(To::StepForGood("clean")),
                    1 => fail("the old disk is still there"),
                    _ => to(To::Done),
                }
            }
            .boxed()
        })
    };
    let unwell: Arc<dyn Work> = Arc::new(Unwell::default());
    for (work, expected) in [
        (failing, &["the disk is still there"][..]),
        (past_return, &["the old disk is still there"]),
        (unwell, &["first step panicked", "limit of step a panicked"]),
    ] {
        let system = SystemId(Uuid::new_v4());
        let mut tx = pool.begin().await.unwrap();
        let id = jobs::enqueue(&mut tx, system, JobKind::Create, json!([]), actor())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let worker = Worker::start(&pool, work, quick());
        ended(&pool, system).await;
        worker.stop().await;

        let log = log.take();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), expected.len(), "{log}");
        for (line, text) in lines.iter().zip(expected) {
            assert!(line.contains(text), "{line}");
            assert!(line.contains(&id.0.to_string()), "{line}");
        }
    }
    common::drop_test_db(pool).await;
}
