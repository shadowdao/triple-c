//! That an attached terminal lasts no longer than the session it was opened
//! with, and does not itself keep that session alive.

use std::future::Future;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::json;
use sqlx::{Connection, PgConnection, PgPool};
use triple_c_web::routes::TerminalTiming;
use uuid::Uuid;

mod common;

use common::machine::until;
use common::terminals::Setup;
use common::{add_user, Client};

/// Ten seconds in earnest.
const CHECK: Duration = Duration::from_millis(500);

fn quick() -> TerminalTiming {
    TerminalTiming {
        check_every: CHECK,
        ..TerminalTiming::default()
    }
}

/// Attaches Ann to a terminal that never stops printing, does `what` to her or
/// her session, and expects the terminal to close within the time between two
/// checks.
async fn closes_when<F: Future<Output = ()>>(what: impl FnOnce(PgPool, Client, Client, Uuid) -> F) {
    let setup = Setup::with(quick()).await;
    let terminal = setup.terminal().await;
    let ann = setup.ann().await;
    let root = add_user(&setup.pool, "root", true, &[]).await;
    let root = setup.client(root).await;
    let mut browser = setup.attached_as(&ann, terminal).await;
    let fake = setup.fake.clone();
    let printing = tokio::spawn(async move {
        for _ in 0..2000 {
            fake.show(terminal, "tick ");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    // It outlasts a few checks while nothing is wrong.
    let start = Instant::now();
    while start.elapsed() < 3 * CHECK {
        let next = browser.next().await;
        assert!(next.as_ref().is_some_and(|m| m.is_binary()), "{next:?}");
    }

    what(setup.pool.clone(), ann, root, setup.ann).await;

    let since = Instant::now();
    // This also sees to it that nothing comes after the close.
    let (_, said, end) = browser.rest().await;
    assert!(since.elapsed() < CHECK + Duration::from_millis(400));
    assert_eq!(said, [""; 0]);
    assert_eq!(end, Some((4401, "the session is over".into())));
    // It was detached, not ended.
    until(|| setup.fake.clients(terminal) == Some(0)).await;
    printing.abort();
    setup.finish().await;
}

/// Also closes the system's connection, which must not hide the reason.
#[tokio::test(flavor = "multi_thread")]
async fn closes_when_blocked() {
    closes_when(async |_, _, root: Client, id| {
        let path = format!("/api/users/{id}/blocked");
        let body = json!({ "blocked": true });
        let reply = root.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    })
    .await
}

/// The same if only the database knows of it.
#[tokio::test(flavor = "multi_thread")]
async fn closes_when_blocked_in_the_database() {
    closes_when(async |pool, _, _, _| run(&pool, "UPDATE users SET blocked = true").await).await
}

#[tokio::test(flavor = "multi_thread")]
async fn closes_when_signed_out() {
    closes_when(async |_, ann: Client, _, _| {
        let reply = ann.send(Method::POST, "/api/sign-out", None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn closes_when_sessions_ended() {
    closes_when(async |_, _, root: Client, id| {
        let path = format!("/api/users/{id}/end-sessions");
        let reply = root.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::OK);
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn closes_when_expired() {
    let idle = "UPDATE sessions SET last_seen_at = now() - interval '13 hours'";
    closes_when(async |pool, _, _, _| run(&pool, idle).await).await;
    let old = "UPDATE sessions SET created_at = now() - interval '25 hours'";
    closes_when(async |pool, _, _, _| run(&pool, old).await).await;
}

async fn run(pool: &PgPool, sql: &'static str) {
    sqlx::query(sql).execute(pool).await.unwrap();
}

/// Another session of the same user is no reason to go on.
#[tokio::test(flavor = "multi_thread")]
async fn only_its_own_session_counts() {
    let setup = Setup::with(quick()).await;
    let terminal = setup.terminal().await;
    let (one, two) = (setup.ann().await, setup.ann().await);
    let mut first = setup.attached_as(&one, terminal).await;
    let mut second = setup.attached_as(&two, terminal).await;

    one.send(Method::POST, "/api/sign-out", None).await;

    assert_eq!(first.closed().await, 4401);
    tokio::time::sleep(2 * CHECK).await;
    second.types("x").await;
    second.shows("x").await;
    setup.finish().await;
}

/// How long ago the only session was used.
async fn idle(pool: &PgPool) -> TimeDelta {
    let seen: DateTime<Utc> = sqlx::query_scalar("SELECT max(last_seen_at) FROM sessions")
        .fetch_one(pool)
        .await
        .unwrap();
    Utc::now() - seen
}

/// Not even what is typed does: a browser's terminal also answers by itself,
/// and attaches again by itself.
#[tokio::test(flavor = "multi_thread")]
async fn only_what_a_person_does_extends_a_session() {
    let check = Duration::from_millis(50);
    let setup = Setup::with(TerminalTiming {
        check_every: check,
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let ann = setup.ann().await;
    let hour = TimeDelta::hours(1);
    run(
        &setup.pool,
        "UPDATE sessions SET last_seen_at = now() - interval '1 hour'",
    )
    .await;

    let reply = ann.get(&setup.path()).await;
    assert_eq!(reply.status, StatusCode::OK);
    let mut browser = setup.attached_as(&ann, terminal).await;
    for _ in 0..20 {
        assert!(setup.fake.show(terminal, "tick"));
        browser.shows("tick").await;
        let resize = json!({ "type": "resize", "cols": 90, "rows": 30 });
        browser.says(resize).await;
        browser.says(json!({ "type": "using" })).await;
        browser.types("").await;
        browser.types("x").await;
        browser.shows("x").await;
        // Not what it looks like, but typed.
        browser.types(r#"{"type":"used"}"#).await;
        browser.shows(r#"{"type":"used"}"#).await;
        tokio::time::sleep(check / 2).await;
    }
    assert!(idle(&setup.pool).await >= hour);

    let used = json!({ "type": "used" });
    browser.says(used.clone()).await;
    let seen = async || idle(&setup.pool).await < TimeDelta::minutes(1);
    common::machine::soon(async {
        while !seen().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;

    // But at most once a minute.
    run(
        &setup.pool,
        "UPDATE sessions SET last_seen_at = now() - interval '50 seconds'",
    )
    .await;
    browser.says(used).await;
    tokio::time::sleep(4 * check).await;
    assert!(idle(&setup.pool).await >= TimeDelta::seconds(50));
    setup.finish().await;
}

/// Use just before the check must not bring back what was over.
#[tokio::test(flavor = "multi_thread")]
async fn use_does_not_revive_an_expired_session() {
    let setup = Setup::with(quick()).await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    run(
        &setup.pool,
        "UPDATE sessions SET last_seen_at = now() - interval '12 hours'",
    )
    .await;

    browser.says(json!({ "type": "used" })).await;

    assert_eq!(browser.closed().await, 4401);
    assert!(idle(&setup.pool).await >= TimeDelta::hours(12));
    setup.finish().await;
}

/// That cuts the system off, which must not hide the reason here either.
#[tokio::test(flavor = "multi_thread")]
async fn closes_when_blocked_while_attaching() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let ann = setup.ann().await;
    let root = add_user(&setup.pool, "root", true, &[]).await;
    let root = setup.client(root).await;
    let (asked, _go_on) = setup.fake.hold();
    let mut browser = setup
        .open(&ann, &setup.attach_path(terminal))
        .await
        .unwrap();
    common::machine::soon(asked).await.unwrap();

    let path = format!("/api/users/{}/blocked", setup.ann);
    let body = json!({ "blocked": true });
    let reply = root.send(Method::PUT, &path, Some(body)).await;

    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(browser.closed().await, 4401);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn closes_when_nobody_can_say_whether_it_may_go_on() {
    let unchecked = Duration::from_millis(1500);
    let timing = TerminalTiming {
        check_every: Duration::from_millis(200),
        unchecked,
        ..TerminalTiming::default()
    };
    // The database answers with an error, and does not answer.
    for hangs in [false, true] {
        let setup = Setup::with(timing).await;
        let terminal = setup.terminal().await;
        let mut browser = setup.attached(terminal).await;
        let mut tx = setup.pool.begin().await.unwrap();
        let start = Instant::now();
        let sql = "ALTER TABLE sessions RENAME TO elsewhere";
        sqlx::query(sql).execute(&mut *tx).await.unwrap();
        if !hangs {
            tx.commit().await.unwrap();
            tx = setup.pool.begin().await.unwrap();
        }

        let (_, _, end) = browser.rest().await;

        assert_eq!(end.unwrap().0, 4401);
        // Less the time since the last check that succeeded.
        assert!(start.elapsed() >= unchecked / 2);
        assert!(start.elapsed() < 2 * unchecked);
        tx.rollback().await.unwrap();
        // The database still works on the look that was given up, and that
        // must not meet the removal of the schema.
        common::machine::soon(async {
            let busy = "SELECT count(*) FROM pg_locks l JOIN pg_class c ON c.oid = l.relation
                WHERE c.relnamespace = current_schema()::regnamespace
                  AND l.pid <> pg_backend_pid()";
            while sqlx::query_scalar::<_, i64>(busy)
                .fetch_one(&setup.pool)
                .await
                .unwrap()
                > 0
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        setup.finish().await;
    }
}

/// Nor may it go round and round if each look fails at once.
#[tokio::test(flavor = "multi_thread")]
async fn closes_when_the_database_is_gone() {
    let unchecked = Duration::from_millis(1000);
    let setup = Setup::with(TerminalTiming {
        check_every: Duration::from_millis(200),
        unchecked,
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    let url = setup.pool.connect_options();
    let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
        .fetch_one(&setup.pool)
        .await
        .unwrap();

    setup.pool.close().await;

    let start = Instant::now();
    assert_eq!(browser.closed().await, 4401);
    assert!(start.elapsed() < unchecked + Duration::from_secs(2));
    // As the setup cannot remove its schema any more.
    setup.server.abort();
    let mut admin = PgConnection::connect_with(&url).await.unwrap();
    assert!(schema.starts_with("tcw_test_"));
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&mut admin)
        .await
        .unwrap();
}

/// A short failure changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn goes_on_after_a_check_that_failed() {
    let setup = Setup::with(TerminalTiming {
        check_every: Duration::from_millis(50),
        unchecked: Duration::from_millis(1500),
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;

    run(&setup.pool, "ALTER TABLE sessions RENAME TO elsewhere").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    run(&setup.pool, "ALTER TABLE elsewhere RENAME TO sessions").await;

    tokio::time::sleep(Duration::from_millis(1800)).await;
    browser.types("x").await;
    browser.shows("x").await;
    setup.finish().await;
}
