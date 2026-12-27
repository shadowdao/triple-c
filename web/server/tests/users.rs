//! What an admin does with users, and reading the activity log.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::activity;
use triple_c_web::routes::router;
use uuid::Uuid;

mod common;

use common::provider::Provider;
use common::sign_in::{count, entries, refused, service, Browser};
use common::{add_user, process_id, send, wait_for_blocked, Client, Reply, COOKIE, ORIGIN};

/// The service with an admin signed in, and another user.
struct Setup {
    pool: PgPool,
    router: Router,
    admin: Client,
    admin_id: Uuid,
    user_id: Uuid,
}

async fn setup() -> Setup {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let admin_id = add_user(&pool, "root", true, &["admins"]).await;
    let user_id = add_user(&pool, "ann", false, &["staff"]).await;
    let admin = Client::signed_in(&router, &pool, admin_id).await;
    Setup {
        pool,
        router,
        admin,
        admin_id,
        user_id,
    }
}

impl Setup {
    async fn user(&self) -> Client {
        Client::signed_in(&self.router, &self.pool, self.user_id).await
    }

    async fn end_sessions(&self, id: impl std::fmt::Display) -> Reply {
        let path = format!("/api/users/{id}/end-sessions");
        self.admin.send(Method::POST, &path, None).await
    }

    async fn set_blocked(&self, id: impl std::fmt::Display, blocked: Value) -> Reply {
        let path = format!("/api/users/{id}/blocked");
        let body = json!({ "blocked": blocked });
        self.admin.send(Method::PUT, &path, Some(body)).await
    }
}

#[tokio::test]
async fn ending_sessions_signs_the_user_out_now() {
    let setup = setup().await;
    let (first, second) = (setup.user().await, setup.user().await);
    assert_eq!(first.get("/api/me").await.status, StatusCode::OK);

    let reply = setup.end_sessions(setup.user_id).await;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json(), json!({ "ended": 2 }));
    for client in [first, second] {
        let status = client.get("/api/me").await.status;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(setup.admin.get("/api/me").await.status, StatusCode::OK);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn an_admin_may_end_their_own_sessions() {
    let setup = setup().await;

    let reply = setup.end_sessions(setup.admin_id).await;

    assert_eq!(reply.json(), json!({ "ended": 1 }));
    let status = setup.admin.get("/api/me").await.status;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn blocking_ends_sessions_and_prevents_sign_in() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let id = browser.me().await["id"].as_str().unwrap().to_owned();
    let admin = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, admin).await;
    let block = async |blocked: bool| {
        let path = format!("/api/users/{id}/blocked");
        let body = json!({ "blocked": blocked });
        let reply = admin.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    };

    block(true).await;

    // Only the admin's is left, before any sign-in could take the other.
    assert_eq!(count(&pool, "sessions").await, 1);
    assert_eq!(
        browser.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );
    let (page, _) = refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;
    assert!(page.contains("blocked"), "{page}");

    // The old session does not come back, though it has not expired.
    block(false).await;
    assert_eq!(
        browser.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );
    browser.sign_in(&provider).await;
    browser.me().await;

    common::drop_test_db(pool).await;
}

/// A returning user is signing in, held just before the commit, when an admin
/// calls `action` on them. Whatever that does must reach the new session.
async fn during_a_sign_in(method: Method, action: &str, body: Option<Value>) {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let id: Uuid = browser.me().await["id"].as_str().unwrap().parse().unwrap();
    let admin = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, admin).await;
    let callback = browser.start(&provider, "/auth/sign-in").await;
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE activity IN EXCLUSIVE MODE")
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;

    let sign_in = tokio::spawn(async move { browser.get(&callback).await });
    wait_for_blocked(&pool, holder, 1).await;
    let path = format!("/api/users/{id}/{action}");
    let act = tokio::spawn(async move { admin.send(method, &path, body).await });
    wait_for_blocked(&pool, holder, 2).await;
    hold.commit().await.unwrap();

    assert_eq!(sign_in.await.unwrap().status, StatusCode::SEE_OTHER);
    assert!(act.await.unwrap().status.is_success());
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE user_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn blocking_during_a_sign_in_leaves_no_session() {
    let body = Some(json!({ "blocked": true }));
    during_a_sign_in(Method::PUT, "blocked", body).await;
}

#[tokio::test]
async fn ending_sessions_during_a_sign_in_leaves_none() {
    during_a_sign_in(Method::POST, "end-sessions", None).await;
}

#[tokio::test]
async fn admin_cannot_block_themselves() {
    let setup = setup().await;

    let reply = setup.set_blocked(setup.admin_id, json!(true)).await;

    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(
        reply.json(),
        json!({ "error": "you cannot block yourself" })
    );
    assert_eq!(setup.admin.get("/api/me").await.status, StatusCode::OK);
    assert_eq!(count(&setup.pool, "activity").await, 0);
    // Which changes nothing, so it is not refused.
    let reply = setup.set_blocked(setup.admin_id, json!(false)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn each_action_is_logged_with_actor_and_target() {
    let setup = setup().await;
    setup.user().await;

    setup.end_sessions(setup.user_id).await;
    for blocked in [true, true, false, false] {
        let reply = setup.set_blocked(setup.user_id, json!(blocked)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }

    let entries = entries(&setup.pool).await;
    let actions: Vec<_> = entries.iter().map(|entry| &*entry.action).collect();
    // Setting the value it already has is not an action.
    assert_eq!(actions, ["end_sessions", "block", "unblock"]);
    for entry in &entries {
        assert_eq!(entry.actor_id, Some(setup.admin_id));
        assert_eq!(entry.actor_label, "root@example.com");
        assert_eq!(entry.target_kind.as_deref(), Some("user"));
        assert_eq!(entry.target_id, Some(setup.user_id));
        assert_eq!(entry.target_label.as_deref(), Some("ann@example.com"));
        assert_eq!(entry.result, "ok");
    }
    assert_eq!(entries[0].detail, json!({ "ended": 1 }));

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn a_change_that_cannot_be_recorded_is_not_made() {
    let setup = setup().await;
    let user = setup.user().await;
    sqlx::query("ALTER TABLE activity ADD CHECK (false)")
        .execute(&setup.pool)
        .await
        .unwrap();

    for reply in [
        setup.end_sessions(setup.user_id).await,
        setup.set_blocked(setup.user_id, json!(true)).await,
    ] {
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    assert_eq!(user.get("/api/me").await.status, StatusCode::OK);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn an_id_that_names_no_user_is_not_found() {
    let setup = setup().await;

    for id in [&*Uuid::new_v4().to_string(), "7", "not-an-id", "%FF"] {
        for reply in [
            setup.end_sessions(id).await,
            setup.set_blocked(id, json!(true)).await,
        ] {
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{id}");
            assert_eq!(reply.json(), json!({ "error": "not found" }), "{id}");
        }
    }
    assert_eq!(count(&setup.pool, "activity").await, 0);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn user_list_shows_no_secrets() {
    let setup = setup().await;
    setup.user().await;
    sqlx::query(
        "INSERT INTO secrets (id, scope, user_id, kind, name, sealed)
         VALUES ($1, 'user', $2, 'env', 's3cret-name', '\\x01')",
    )
    .bind(Uuid::new_v4())
    .bind(setup.user_id)
    .execute(&setup.pool)
    .await
    .unwrap();

    let reply = setup.admin.get("/api/users").await;

    assert_eq!(reply.status, StatusCode::OK);
    assert!(!reply.text().contains("s3cret"), "{}", reply.text());
    let users = reply.json();
    let users = users.as_array().unwrap();
    assert_eq!(users.len(), 2);
    for user in users {
        let mut keys: Vec<_> = user.as_object().unwrap().keys().collect();
        keys.sort();
        let expected = [
            "blocked",
            "email",
            "gets_shared",
            "groups",
            "id",
            "is_admin",
            "label",
            "last_sign_in",
        ];
        assert_eq!(keys, expected);
    }
    // By label.
    let ann = &users[0];
    assert_eq!(ann["id"], json!(setup.user_id));
    assert_eq!(ann["label"], "ann@example.com");
    assert_eq!(ann["email"], "ann@example.com");
    assert_eq!(ann["is_admin"], false);
    assert_eq!(ann["groups"], json!(["staff"]));
    assert_eq!(ann["blocked"], false);
    let last: &str = ann["last_sign_in"].as_str().unwrap();
    chrono::DateTime::parse_from_rfc3339(last).unwrap();
    // What is shared is for those who signed in lately, and for nobody who is blocked.
    assert_eq!(ann["gets_shared"], true);
    for change in [
        "last_sign_in = now() - interval '8 days'",
        "last_sign_in = now(), blocked = true",
    ] {
        let change = sqlx::AssertSqlSafe(format!("UPDATE users SET {change} WHERE id = $1"));
        sqlx::query(change)
            .bind(setup.user_id)
            .execute(&setup.pool)
            .await
            .unwrap();
        let users = setup.admin.get("/api/users").await.json();
        assert_eq!(users[0]["gets_shared"], false);
    }

    common::drop_test_db(setup.pool).await;
}

/// Sends a body as it is to the block route of `id`.
async fn put_raw(setup: &Setup, content_type: Option<&str>, body: String) -> Reply {
    let token = setup.admin.token.as_deref().unwrap();
    let mut request = Request::put(format!("/api/users/{}/blocked", setup.user_id))
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, format!("{COOKIE}={token}"));
    if let Some(content_type) = content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    send(&setup.router, request.body(Body::from(body)).unwrap()).await
}

#[tokio::test]
async fn a_bad_body_is_answered_in_json_without_quoting_it() {
    let setup = setup().await;
    let json = Some("application/json");
    let long = format!("{{\"blocked\": true, \"x\": \"{}\"}}", "a".repeat(3 << 20));

    for (content_type, body, status) in [
        (json, r#"{"blocked": "s3cret"}"#, StatusCode::BAD_REQUEST),
        (json, "{}", StatusCode::BAD_REQUEST),
        (
            json,
            r#"{"blocked": true, "s3cret": 1}"#,
            StatusCode::BAD_REQUEST,
        ),
        (json, "s3cret", StatusCode::BAD_REQUEST),
        (None, r#"{"blocked": true}"#, StatusCode::BAD_REQUEST),
        (json, &long, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let reply = put_raw(&setup, content_type, body.into()).await;
        let shown = &body[..body.len().min(40)];
        assert_eq!(reply.status, status, "{shown}");
        let error = reply.json();
        let error = error["error"].as_str().unwrap();
        assert!(!error.contains("s3cret"), "{error}");
    }
    assert_eq!(count(&setup.pool, "activity").await, 0);

    common::drop_test_db(setup.pool).await;
}

/// Adds `n` entries, with the actions `a1` to `an`.
async fn add_entries(pool: &PgPool, n: i32) {
    sqlx::query(
        "INSERT INTO activity (actor_label, action, result)
         SELECT 'ann', 'a' || i, 'ok' FROM generate_series(1, $1) AS i",
    )
    .bind(n)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn activity_is_listed_in_pages_newest_first() {
    let setup = setup().await;
    add_entries(&setup.pool, 250).await;
    let page = async |query: &str| {
        let reply = setup.admin.get(&format!("/api/activity{query}")).await;
        assert_eq!(reply.status, StatusCode::OK, "{query}");
        reply.json().as_array().unwrap().clone()
    };

    let first = page("").await;
    assert_eq!(first.len(), 50);
    assert_eq!(first[0]["action"], "a250");
    for (query, length) in [
        ("?limit=1", 1),
        ("?limit=200", 200),
        ("?limit=201", 200),
        ("?limit=99999999999999999999", 200),
    ] {
        assert_eq!(page(query).await.len(), length, "{query}");
    }
    let next = page(&format!("?limit=2&before={}", first[49]["id"])).await;
    assert_eq!(next[0]["action"], "a200");
    assert_eq!(next[1]["action"], "a199");

    // An entry is shown whole.
    let stored = activity::list(&setup.pool, None, 1)
        .await
        .unwrap()
        .remove(0);
    let at = first[0]["at"].as_str().unwrap();
    assert_eq!(chrono::DateTime::parse_from_rfc3339(at).unwrap(), stored.at);
    let mut entry = first[0].clone();
    entry.as_object_mut().unwrap().remove("at");
    let expected = json!({
        "id": stored.id,
        "actor_id": null,
        "actor_label": "ann",
        "actor_kind": null,
        "token_maker_id": null,
        "token_maker_label": null,
        "action": "a250",
        "target_kind": null,
        "target_id": null,
        "target_label": null,
        "result": "ok",
        "detail": {},
        "address": null,
    });
    assert_eq!(entry, expected);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn activity_refuses_a_bad_page() {
    let setup = setup().await;

    for query in [
        "limit=0",
        "limit=-1",
        "limit=ten",
        "limit=",
        "limit=%2B5",
        "before=0",
        "before=-1",
        "before=last",
        "before=",
        "before=99999999999999999999",
    ] {
        let reply = setup.admin.get(&format!("/api/activity?{query}")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{query}");
        assert!(reply.json()["error"].is_string(), "{query}");
    }

    common::drop_test_db(setup.pool).await;
}
