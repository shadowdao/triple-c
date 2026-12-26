//! How many sign-ins the service takes on, from everybody together.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use triple_c_web::routes::{router, table, SignInLimit};

mod common;

use common::provider::{Fault, Provider};
use common::sign_in::{count, state, Browser};
use common::{add_user, send, Client, Reply};

/// A database that cannot be reached: whatever asks it answers 500.
fn no_database() -> PgPool {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://unused@127.0.0.1:1/unused")
        .unwrap()
}

fn assert_busy(reply: &Reply, case: &str) {
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{case}");
    assert_eq!(reply.headers[header::RETRY_AFTER], "1", "{case}");
    let kind = &reply.headers[header::CONTENT_TYPE];
    assert_eq!(kind, "text/html; charset=utf-8", "{case}");
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store", "{case}");
    let policy = header::CONTENT_SECURITY_POLICY;
    assert!(reply.headers.contains_key(policy), "{case}");
}

#[test]
fn the_table_says_which_routes_are_limited() {
    let limited: Vec<_> = table()
        .into_iter()
        .filter(|route| route.sign_in_limit)
        .map(|route| (route.method, route.path))
        .collect();
    let expected = [
        (Method::GET, "/auth/sign-in"),
        (Method::GET, "/auth/callback"),
    ];
    assert_eq!(limited, expected);
    let under_auth = table()
        .into_iter()
        .filter(|route| route.path.starts_with("/auth/"));
    assert_eq!(under_auth.count(), expected.len());
}

#[tokio::test]
async fn a_refused_request_costs_nothing() {
    let provider = Provider::authentik().await;
    let mut state = state(&no_database(), &provider, &[]);
    state.sign_in_limit = Arc::new(SignInLimit::new(0, 2, 16));
    let client = Client::anonymous(&router(state));

    // Both routes share the limit, and get as far as the database.
    for path in ["/auth/sign-in", "/auth/callback?state=x"] {
        let reply = client.get(path).await;
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
    }
    assert_eq!(provider.discoveries(), 1);
    for method in [Method::GET, Method::HEAD] {
        for path in ["/auth/sign-in", "/auth/callback?state=x"] {
            let reply = client.send(method.clone(), path, None).await;
            assert_busy(&reply, &format!("{method} {path}"));
        }
    }
    let page = client.get("/auth/sign-in").await;
    assert!(page.text().contains("Too many sign-ins are under way"));
    assert!(page.text().contains("<h1>Sign-in failed</h1>"));
    // Nothing else is limited.
    for path in ["/", "/app.js", "/healthz"] {
        assert_eq!(client.get(path).await.status, StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn the_service_allows_a_burst_of_60_and_20_a_second() {
    let client = Client::anonymous(&router(common::state(no_database())));
    let start = Instant::now();
    let mut allowed = 0;
    for _ in 0..200 {
        // Without a state there is nothing to look up.
        match client.get("/auth/callback").await.status {
            StatusCode::BAD_REQUEST => allowed += 1,
            status => assert_eq!(status, StatusCode::TOO_MANY_REQUESTS),
        }
    }
    let refilled = (start.elapsed().as_secs_f64() * 20.0) as usize;
    assert!((60..=61 + refilled).contains(&allowed), "{allowed}");
}

#[tokio::test]
async fn only_so_many_are_in_progress_at_once() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut state = state(&pool, &provider, &[]);
    state.sign_in_limit = Arc::new(SignInLimit::new(1000, 1000, 1));
    let router = router(state);
    provider.behaviour().fault = Some(("openid-configuration", Fault::Hang));
    let mut first = Browser::new(&router);
    let first = tokio::spawn(async move { first.get("/auth/sign-in").await });
    let asked = async {
        while provider.discoveries() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), asked)
        .await
        .expect("the provider was not asked");

    let mut second = Browser::new(&router);
    assert_busy(&second.get("/auth/sign-in").await, "a second one");

    // The first one's browser goes away, which makes room.
    first.abort();
    assert!(first.await.is_err_and(|error| error.is_cancelled()));
    provider.behaviour().fault = None;
    let reply = second.sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_slow_body_takes_up_no_place() {
    let mut state = common::state(no_database());
    state.sign_in_limit = Arc::new(SignInLimit::new(1000, 1000, 1));
    state.body_timeout = Duration::from_millis(500);
    let router = router(state);
    let slow = Request::get("/auth/callback")
        .body(Body::new(Never))
        .unwrap();
    let slow = {
        let router = router.clone();
        tokio::spawn(async move { send(&router, slow).await.status })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;

    let reply = Client::anonymous(&router).get("/auth/callback").await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(!slow.is_finished());
    assert_eq!(slow.await.unwrap(), StatusCode::REQUEST_TIMEOUT);
}

/// Any page can have pictures, and there are only so many sign-ins for everybody.
#[tokio::test]
async fn images_do_not_use_up_the_sign_ins() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut state = state(&pool, &provider, &[]);
    state.sign_in_limit = Arc::new(SignInLimit::new(0, 3, 16));
    let router = router(state);
    let ask = async |path: &str, kinds: &[&str]| {
        let mut request = Request::get(path);
        for kind in kinds {
            request = request.header("sec-fetch-dest", *kind);
        }
        send(&router, request.body(Body::empty()).unwrap()).await
    };

    for kinds in [
        &["image"][..],
        &["iframe"],
        &["empty"],
        &["script"],
        &[""],
        &["Document"],
        &["document", "image"],
        &["image", "document"],
    ] {
        // The way back uses the same places.
        for path in ["/auth/sign-in", "/auth/callback?state=x"] {
            let reply = ask(path, kinds).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path} {kinds:?}");
            assert!(!reply.headers.contains_key(header::SET_COOKIE));
        }
    }
    assert_eq!(provider.discoveries(), 0);
    assert_eq!(count(&pool, "sign_in_attempts").await, 0);

    for kinds in [&["document"][..], &[]] {
        let reply = ask("/auth/sign-in", kinds).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{kinds:?}");
    }
    let back = ask("/auth/callback?state=x", &["document"]).await;
    assert_eq!(back.status, StatusCode::BAD_REQUEST);
    // Only those three were counted.
    assert_busy(&ask("/auth/sign-in", &["document"]).await, "the fourth");

    common::drop_test_db(pool).await;
}

/// A body that never arrives.
struct Never;

impl http_body::Body for Never {
    type Data = axum::body::Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Pending
    }
}

#[tokio::test]
async fn a_refused_callback_can_be_reloaded_and_sign_out_always_works() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut state = state(&pool, &provider, &[]);
    state.sign_in_limit = Arc::new(SignInLimit::new(0, 1, 16));
    let full = router(state.clone());
    state.sign_in_limit = Arc::default();
    let mut browser = Browser::new(&full);
    let callback = browser.start(&provider, "/auth/sign-in").await;
    assert_busy(&browser.get(&callback).await, "the callback");
    assert_eq!(count(&pool, "sign_in_attempts").await, 1);

    let user = add_user(&pool, "ann", false, &[]).await;
    let client = Client::signed_in(&full, &pool, user).await;
    let reply = client.send(Method::POST, "/api/sign-out", None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);

    // As after a few seconds.
    browser.router = router(state);
    let reply = browser.get(&callback).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

    common::drop_test_db(pool).await;
}
