//! That whoever makes a change may still make it at the moment it is made, and
//! that a request cannot be held open.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body::Frame;
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use triple_c_web::auth::{authorize_change, session, Access};
use triple_c_web::error::ApiError;
use triple_c_web::routes::router;
use uuid::Uuid;

mod common;

use common::sign_in::count;
use common::{add_user, process_id, send, wait_for_blocked, Client, Reply, COOKIE, ORIGIN};

/// A body that says when it is first asked for, and arrives when it is sent.
struct Held {
    asked: Option<oneshot::Sender<()>>,
    rest: Option<oneshot::Receiver<Bytes>>,
}

impl http_body::Body for Held {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if let Some(asked) = self.asked.take() {
            let _ = asked.send(());
        }
        let Some(rest) = self.rest.as_mut() else {
            return Poll::Ready(None);
        };
        let bytes = std::task::ready!(Pin::new(rest).poll(cx));
        self.rest = None;
        Poll::Ready(bytes.ok().map(|bytes| Ok(Frame::data(bytes))))
    }
}

/// A request whose head has been accepted and whose body has not been sent.
struct Pending {
    body: oneshot::Sender<Bytes>,
    reply: JoinHandle<Reply>,
}

impl Pending {
    async fn start(router: &Router, client: &Client, method: Method, path: String) -> Pending {
        let (asked, was_asked) = oneshot::channel();
        let (body, rest) = oneshot::channel();
        let held = Held {
            asked: Some(asked),
            rest: Some(rest),
        };
        let token = client.token.as_deref().unwrap();
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, format!("{COOKIE}={token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::new(held))
            .unwrap();
        let router = router.clone();
        let reply = tokio::spawn(async move { send(&router, request).await });
        // An error means that the body was dropped unread.
        let _ = was_asked.await;
        Pending { body, reply }
    }

    async fn finish(self, body: &'static str) -> Reply {
        // Nobody may be waiting for it any more.
        let _ = self.body.send(Bytes::from_static(body.as_bytes()));
        self.reply.await.unwrap()
    }
}

/// What can happen to an admin between their request and its body.
const LOSSES: [(&str, StatusCode); 5] = [
    (
        "UPDATE users SET blocked = true WHERE id = $1",
        StatusCode::UNAUTHORIZED,
    ),
    (
        "UPDATE users SET is_admin = false WHERE id = $1",
        StatusCode::FORBIDDEN,
    ),
    (
        "DELETE FROM sessions WHERE user_id = $1",
        StatusCode::UNAUTHORIZED,
    ),
    (
        "UPDATE sessions SET last_seen_at = now() - interval '13 hours' WHERE user_id = $1",
        StatusCode::UNAUTHORIZED,
    ),
    (
        "UPDATE sessions SET created_at = now() - interval '8 days' WHERE user_id = $1",
        StatusCode::UNAUTHORIZED,
    ),
];

/// Every state-changing admin route, on `admin` themselves, on `user` or on
/// `team`.
fn changes(admin: Uuid, user: Uuid, team: Uuid) -> [(Method, String, &'static str); 8] {
    let blocked = |id| format!("/api/users/{id}/blocked");
    let end = |id| format!("/api/users/{id}/end-sessions");
    [
        (Method::PUT, blocked(user), r#"{"blocked": true}"#),
        // Whoever was blocked must not get to take it back, or to add to it.
        (Method::PUT, blocked(admin), r#"{"blocked": false}"#),
        (Method::PUT, blocked(admin), r#"{"blocked": true}"#),
        (Method::POST, end(user), ""),
        (Method::POST, end(admin), ""),
        (
            Method::POST,
            "/api/teams".into(),
            r#"{"name": "New", "oidc_group": "new"}"#,
        ),
        (
            Method::PUT,
            format!("/api/teams/{team}"),
            r#"{"name": "New", "oidc_group": "new"}"#,
        ),
        (Method::DELETE, format!("/api/teams/{team}"), ""),
    ]
}

#[tokio::test]
async fn a_change_needs_authority_when_it_is_made() {
    for (lose, status) in LOSSES {
        for index in 0..8 {
            let pool = common::test_db().await;
            let router = router(common::state(pool.clone()));
            let admin = add_user(&pool, "root", true, &["admins"]).await;
            let user = add_user(&pool, "ann", false, &["staff"]).await;
            let by_admin = Client::signed_in(&router, &pool, admin).await;
            Client::signed_in(&router, &pool, user).await;
            let team = Uuid::new_v4();
            sqlx::query("INSERT INTO teams (id, name, oidc_group) VALUES ($1, 'Dev', 'dev')")
                .bind(team)
                .execute(&pool)
                .await
                .unwrap();
            let (method, path, body) = changes(admin, user, team)[index].clone();
            let what = format!("{lose}: {method} {path} {body}");

            let pending = Pending::start(&router, &by_admin, method, path).await;
            sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
                .bind(admin)
                .execute(&pool)
                .await
                .unwrap();
            let flags = flags(&pool).await;
            let sessions = count(&pool, "sessions").await;
            let reply = pending.finish(body).await;

            // Blocking yourself is refused as that only if you may act at all.
            assert_eq!(reply.status, status, "{what}: {}", reply.text());
            assert_eq!(self::flags(&pool).await, flags, "{what}");
            assert_eq!(count(&pool, "sessions").await, sessions, "{what}");
            assert_eq!(count(&pool, "activity").await, 0, "{what}");
            let teams: Vec<String> = sqlx::query_scalar("SELECT name FROM teams")
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(teams, ["Dev"], "{what}");

            common::drop_test_db(pool).await;
        }
    }
}

/// Every user's ID and whether they are blocked.
async fn flags(pool: &PgPool) -> Vec<(Uuid, bool)> {
    sqlx::query_as("SELECT id, blocked FROM users ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn two_admins_cannot_block_each_other() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let first = add_user(&pool, "first", true, &[]).await;
    let second = add_user(&pool, "second", true, &[]).await;
    let block = |client: Client, id: Uuid| {
        tokio::spawn(async move {
            let path = format!("/api/users/{id}/blocked");
            let body = Some(json!({ "blocked": true }));
            client.send(Method::PUT, &path, body).await.status
        })
    };
    let by_first = Client::signed_in(&router, &pool, first).await;
    let by_second = Client::signed_in(&router, &pool, second).await;
    // Holds the first one back just before its commit, so that the second is
    // surely under way at the same time.
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE activity IN EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;

    let one = block(by_first, second);
    wait_for_blocked(&pool, holder, 1).await;
    let two = block(by_second, first);
    wait_for_blocked(&pool, holder, 2).await;
    hold.commit().await.unwrap();

    assert_eq!(one.await.unwrap(), StatusCode::NO_CONTENT);
    assert_eq!(two.await.unwrap(), StatusCode::UNAUTHORIZED);
    assert_eq!(count(&pool, "activity").await, 1);
    let blocked: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE blocked")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(blocked, [second]);

    // And left to themselves, in whichever order.
    for _ in 0..10 {
        sqlx::query("UPDATE users SET blocked = false")
            .execute(&pool)
            .await
            .unwrap();
        let by_first = Client::signed_in(&router, &pool, first).await;
        let by_second = Client::signed_in(&router, &pool, second).await;
        let (one, two) = tokio::join!(block(by_first, second), block(by_second, first));
        let mut statuses = [one.unwrap(), two.unwrap()];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::UNAUTHORIZED]);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn authority_is_read_afresh() {
    let pool = common::test_db().await;
    let id = add_user(&pool, "ann", false, &["staff"]).await;
    let token = session::create(&pool, id, Utc::now()).await.unwrap();
    let before = session::lookup(&pool, &token, Utc::now())
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE users SET is_admin = true, groups = '{ops}', email = 'new@example.com'")
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();

    let now = authorize_change(&mut tx, &before, Access::Admin, None)
        .await
        .unwrap();

    assert!(now.is_admin);
    assert_eq!(now.groups, ["ops"]);
    assert_eq!(now.label, "new@example.com");
    // A target that names nobody is for the caller to find out about.
    let missing = Some(Uuid::new_v4());
    let found = authorize_change(&mut tx, &now, Access::SignedIn, missing).await;
    assert!(found.is_ok());
    sqlx::query("UPDATE users SET is_admin = false")
        .execute(&mut *tx)
        .await
        .unwrap();
    let found = authorize_change(&mut tx, &now, Access::SignedIn, None).await;
    assert!(!found.unwrap().is_admin);
    let found = authorize_change(&mut tx, &now, Access::Admin, None).await;
    assert!(matches!(found, Err(ApiError::Forbidden)));
    drop(tx);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_body_that_does_not_arrive_is_given_up_on() {
    let pool = common::test_db().await;
    let mut state = common::state(pool.clone());
    state.body_timeout = Duration::from_millis(100);
    let router = router(state);
    let admin = add_user(&pool, "root", true, &[]).await;
    let user = add_user(&pool, "ann", false, &[]).await;
    let by_admin = Client::signed_in(&router, &pool, admin).await;

    for (method, path) in [
        (Method::PUT, format!("/api/users/{user}/blocked")),
        // Also where the body is not used.
        (Method::POST, format!("/api/users/{user}/end-sessions")),
        (Method::GET, "/healthz".into()),
    ] {
        let pending = Pending::start(&router, &by_admin, method, path.clone()).await;
        let reply = tokio::time::timeout(Duration::from_secs(5), pending.reply)
            .await
            .expect("the request was not given up on")
            .unwrap();
        // Kept until now, so that the body stays open.
        drop(pending.body);

        assert_eq!(reply.status, StatusCode::REQUEST_TIMEOUT, "{path}");
        let expected = json!({ "error": "the request took too long" });
        assert_eq!(reply.json(), expected, "{path}");
    }
    assert_eq!(count(&pool, "activity").await, 0);

    common::drop_test_db(pool).await;
}
