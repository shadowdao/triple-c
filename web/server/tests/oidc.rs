//! The conversation with the provider: tokens, callbacks, faults and secrets.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{header, StatusCode};
use axum::Router;
use chrono::{TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::time::timeout;
use triple_c_web::auth::oidc;
use triple_c_web::routes::{prune_sign_ins, router};

mod common;

use common::provider::{Fault, Key, Provider};
use common::sign_in::{count, entries, location, refused, service, state, Browser};
use common::COOKIE;

const SIGN_IN_COOKIE: &str = "__Host-tcw-sign-in";

#[tokio::test]
async fn signs_in_and_returns_to_path() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    let callback = browser
        .start(
            &provider,
            "/auth/sign-in?return_to=%2Fsystems%3Fsort%3Dname",
        )
        .await;
    let reply = browser.get(&callback).await;

    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(location(&reply), "/systems?sort=name");
    assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
    let me = browser.me().await;
    assert_eq!(me["label"], "ann@example.com");
    assert_eq!(me["is_admin"], false);
    assert_eq!(me["groups"], json!(["staff", "family"]));
    let entries = entries(&pool).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (&*entries[0].action, &*entries[0].result),
        ("sign_in", "ok")
    );
    assert_eq!(entries[0].actor_id.unwrap().to_string(), me["id"]);
    assert_eq!(entries[0].actor_label, "ann@example.com");
    assert_eq!(count(&pool, "sign_in_attempts").await, 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn rejects_bad_tokens() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let good = provider.behaviour().clone();
    let slashless = provider.issuer().trim_end_matches('/').to_owned();
    let expired = Utc::now().timestamp() - 1;

    for (claim, value, reason) in [
        ("iss", json!("https://evil.test/"), "another issuer"),
        ("iss", json!(slashless), "another issuer"),
        ("aud", json!("another-app"), "another application"),
        ("aud", json!(["triple-c", "another"]), "another application"),
        ("aud", Value::Null, "another application"),
        ("nonce", json!("another-nonce"), "another sign-in"),
        ("nonce", Value::Null, "another sign-in"),
        ("exp", json!(expired), "expired"),
        // Not readable at all.
        ("exp", Value::Null, "cannot be read"),
        ("sub", Value::Null, "cannot be read"),
        ("email", json!(7), "cannot be read"),
        // PostgreSQL cannot store it.
        ("sub", json!("a\0b"), "NUL"),
        ("email", json!("a\0b"), "NUL"),
        ("name", json!("a\0b"), "NUL"),
        ("groups", json!(["staff", "a\0b"]), "NUL"),
    ] {
        provider.claim(claim, value.clone());
        let status = StatusCode::BAD_REQUEST;
        let (page, why) = refused(&pool, &router, &provider, status).await;
        assert!(why.contains(reason), "{claim} {value}: {why}");
        assert!(page.contains("could not be completed"), "{page}");
        *provider.behaviour() = good.clone();
    }
    for (alg, signs_with, reason) in [
        // The published key's ID does not make another key right.
        ("RS256", (Key::Other, "key-1"), "signature is wrong"),
        ("RS256", (Key::Other, "key-2"), "unknown key"),
        ("HS256", (Key::Main, "key-1"), "not accepted"),
        ("none", (Key::Main, "key-1"), "not accepted"),
    ] {
        provider.behaviour().alg = alg;
        provider.behaviour().signs_with = signs_with;
        let status = StatusCode::BAD_REQUEST;
        let (_, why) = refused(&pool, &router, &provider, status).await;
        assert!(why.contains(reason), "{alg}: {why}");
        *provider.behaviour() = good.clone();
    }
    assert_eq!(count(&pool, "users").await, 0);

    // The same provider is believed again once it behaves.
    let reply = Browser::new(&router).sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn new_signing_keys_are_fetched_after_one_refusal() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    Browser::new(&router).sign_in(&provider).await;

    let new = (Key::Other, "key-2");
    provider.behaviour().signs_with = new;
    provider.behaviour().publishes = new;

    refused(&pool, &router, &provider, StatusCode::BAD_REQUEST).await;
    let reply = Browser::new(&router).sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn callback_state_works_once() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    let callback = browser.start(&provider, "/auth/sign-in").await;
    // A state nobody made, and none, change nothing.
    for path in [
        "/auth/callback",
        "/auth/callback?code=x",
        "/auth/callback?code=x&state=y",
    ] {
        let reply = browser.get(path).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
    }
    assert_eq!(count(&pool, "activity").await, 0);
    assert_eq!(browser.get(&callback).await.status, StatusCode::SEE_OTHER);
    assert_eq!(browser.get(&callback).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&pool, "sessions").await, 1);
    // The replay left no entry: only the sign-in has one.
    assert_eq!(count(&pool, "activity").await, 1);

    // Used up by a failure too: the code would have been good.
    let callback = browser.start(&provider, "/auth/sign-in").await;
    let (_, state) = callback.split_once("&").unwrap();
    let failed = browser.get(&format!("/auth/callback?{state}")).await;
    assert_eq!(failed.status, StatusCode::BAD_REQUEST);
    assert_eq!(browser.get(&callback).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&pool, "sessions").await, 1);
    assert_eq!(count(&pool, "activity").await, 1);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn callback_from_another_browser_is_refused() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut attacker = Browser::new(&router);
    // One browser without the cookie, and one with a cookie of its own.
    let mut empty = Browser::new(&router);
    let mut other = Browser::new(&router);
    other.start(&provider, "/auth/sign-in").await;

    for victim in [&mut empty, &mut other] {
        let callback = attacker.start(&provider, "/auth/sign-in").await;
        let reply = victim.get(&callback).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(!victim.cookies.contains_key(COOKIE));
        assert!(reply.text().contains("another browser"), "{}", reply.text());
    }
    assert_eq!(count(&pool, "sessions").await, 0);
    assert_eq!(count(&pool, "activity").await, 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_rejected_code_leaves_no_entry() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    let callback = browser.start(&provider, "/auth/sign-in").await;
    let (_, state) = callback.split_once('&').unwrap();
    let reply = browser
        .get(&format!("/auth/callback?code=made-up&{state}"))
        .await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(reply.text().contains("could not be completed"));
    assert_eq!(count(&pool, "activity").await, 0);

    common::drop_test_db(pool).await;
}

/// Makes every attempt `minutes` older.
async fn age_attempts(pool: &PgPool, minutes: i32) {
    sqlx::query("UPDATE sign_in_attempts SET created_at = created_at - make_interval(mins => $1)")
        .bind(minutes)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn attempt_expires_after_10_minutes() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    let callback = browser.start(&provider, "/auth/sign-in").await;
    age_attempts(&pool, 9).await;
    assert_eq!(browser.get(&callback).await.status, StatusCode::SEE_OTHER);

    let callback = browser.start(&provider, "/auth/sign-in").await;
    age_attempts(&pool, 10).await;
    assert_eq!(browser.get(&callback).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&pool, "sessions").await, 1);
    assert_eq!(count(&pool, "activity").await, 1);

    // A new attempt clears away the old ones, and only those.
    browser.start(&provider, "/auth/sign-in").await;
    age_attempts(&pool, 10).await;
    browser.start(&provider, "/auth/sign-in").await;
    browser.start(&provider, "/auth/sign-in").await;
    assert_eq!(count(&pool, "sign_in_attempts").await, 2);

    // So does the daily pruning.
    age_attempts(&pool, 9).await;
    browser.start(&provider, "/auth/sign-in").await;
    let in_a_minute = Utc::now() + TimeDelta::minutes(1);
    assert_eq!(prune_sign_ins(&pool, Utc::now()).await.unwrap(), 0);
    assert_eq!(prune_sign_ins(&pool, in_a_minute).await.unwrap(), 2);
    assert_eq!(count(&pool, "sign_in_attempts").await, 1);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn return_to_must_be_local() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    let longest = format!("/{}", "a".repeat(511));
    let too_long = format!("/{}", "a".repeat(512));

    for (return_to, expected) in [
        ("https://evil.test", "/"),
        ("//evil.test", "/"),
        ("/\\evil.test", "/"),
        ("/\t/evil.test", "/"),
        ("/\r\nSet-Cookie: a=b", "/"),
        ("/\0", "/"),
        ("javascript:alert(1)", "/"),
        ("evil.test", "/"),
        ("", "/"),
        (&longest, &longest),
        (&too_long, "/"),
        ("/systems/1?tab=files#top", "/systems/1?tab=files#top"),
    ] {
        let value: String = url::form_urlencoded::byte_serialize(return_to.as_bytes()).collect();
        let path = format!("/auth/sign-in?return_to={value}");
        let callback = browser.start(&provider, &path).await;
        let reply = browser.get(&callback).await;
        assert_eq!(location(&reply), expected, "{return_to:?}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn two_tabs_both_complete() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    let first = browser
        .start(&provider, "/auth/sign-in?return_to=/one")
        .await;
    let second = browser
        .start(&provider, "/auth/sign-in?return_to=/two")
        .await;

    assert_eq!(location(&browser.get(&second).await), "/two");
    assert_eq!(location(&browser.get(&first).await), "/one");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn simultaneous_callbacks_sign_in_once() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut browser = Browser::new(&router);

    for _ in 0..5 {
        let callback = browser.start(&provider, "/auth/sign-in").await;
        let entries = count(&pool, "activity").await;
        let mut twin = Browser {
            router: router.clone(),
            cookies: browser.cookies.clone(),
        };
        let (a, b) = tokio::join!(browser.get(&callback), twin.get(&callback));
        let mut statuses = [a.status, b.status];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::SEE_OTHER, StatusCode::BAD_REQUEST]);
        // The loser found no attempt, rather than failing at the provider.
        let loser = if a.status == StatusCode::SEE_OTHER {
            b
        } else {
            a
        };
        assert!(loser.text().contains("already used"), "{}", loser.text());
        assert_eq!(count(&pool, "activity").await, entries + 1);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn the_browser_cookie_follows_the_session_cookie() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    for (public_url, name, end) in [
        ("https://tcw.example.com", SIGN_IN_COOKIE, "; Secure"),
        ("http://localhost:8080", "tcw-sign-in", ""),
    ] {
        let router = service(&pool, &provider, &[("TCW_PUBLIC_URL", public_url)]);
        let reply = Browser::new(&router).get("/auth/sign-in").await;
        let cookie = reply.headers[header::SET_COOKIE].to_str().unwrap();
        let (pair, attributes) = cookie.split_once(';').unwrap();
        assert_eq!(pair.split_once('=').unwrap().0, name);
        let expected = format!(" Path=/; HttpOnly; SameSite=Lax; Max-Age=600{end}");
        assert_eq!(attributes, expected);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn the_session_cookie_lasts_as_long_as_the_session() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    for (hours, seconds) in [("", 86400), ("2", 7200)] {
        let router = service(&pool, &provider, &[("TCW_SESSION_MAX_HOURS", hours)]);
        let reply = Browser::new(&router).sign_in(&provider).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER);
        let cookie = reply.headers[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.starts_with(&format!("{COOKIE}=")));
        assert!(cookie.contains(&format!("; Max-Age={seconds};")), "{hours}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn provider_down_at_start_then_recovers() {
    let pool = common::test_db().await;
    let provider = Provider::authentik_closed();
    let remembered = Duration::from_secs(1);
    let mut state = state(&pool, &provider, &[]);
    state.provider = Arc::new(
        oidc::Provider::new(&state.config.oidc)
            .unwrap()
            .remembering_failures_for(remembered),
    );
    let mut browser = Browser::new(&router(state));

    assert_eq!(browser.get("/healthz").await.status, StatusCode::OK);
    let reply = browser.get("/auth/sign-in").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.text().contains("sign-in provider unreachable"));

    provider.open();
    tokio::time::sleep(remembered).await;
    let reply = browser.get("/auth/sign-in").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn many_sign_ins_ask_the_provider_once() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    // Starts ten sign-ins together, which all get `status`.
    let start_ten = async |router: &Router, status: StatusCode| {
        let mut started = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let mut browser = Browser::new(router);
            started.spawn(async move { browser.get("/auth/sign-in").await.status });
        }
        let statuses = started.join_all().await;
        assert!(statuses.iter().all(|s| *s == status), "{statuses:?}");
    };

    start_ten(&service(&pool, &provider, &[]), StatusCode::SEE_OTHER).await;
    assert_eq!(provider.discoveries(), 1);

    // A failure is remembered too, by default for 5 seconds.
    let router = service(&pool, &provider, &[]);
    provider.behaviour().fault = Some(("openid-configuration", Fault::Error));
    start_ten(&router, StatusCode::SERVICE_UNAVAILABLE).await;
    provider.behaviour().fault = None;
    start_ten(&router, StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(provider.discoveries(), 2);
    tokio::time::sleep(Duration::from_secs(5)).await;
    start_ten(&router, StatusCode::SEE_OTHER).await;
    assert_eq!(provider.discoveries(), 3);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_misbehaving_provider_is_unreachable() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    for endpoint in ["openid-configuration", "keys"] {
        // A redirect is not followed: it could lead anywhere.
        for fault in [Fault::Error, Fault::TooLong, Fault::Redirect] {
            provider.behaviour().fault = Some((endpoint, fault));
            let router = service(&pool, &provider, &[]);
            let reply = Browser::new(&router).get("/auth/sign-in").await;
            assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{endpoint}");
        }
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_outage_during_a_sign_in_is_not_a_refusal() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    provider.claim("groups", Value::Null);
    let good = provider.behaviour().clone();
    // Recorded only once the provider has returned a token.
    let check = async |what: &str| {
        let before = count(&pool, "activity").await;
        // A new service: it remembers the provider's endpoints.
        let mut browser = Browser::new(&service(&pool, &provider, &[]));
        let reply = browser.sign_in(&provider).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{what}");
        assert!(reply.text().contains("sign-in provider unreachable"));
        let entries = entries(&pool).await;
        let expected = i64::from(what == "userinfo");
        assert_eq!(entries.len() as i64, before + expected, "{what}");
        if what == "userinfo" {
            assert_eq!(entries.last().unwrap().result, "failed");
        }
        *provider.behaviour() = good.clone();
    };

    for endpoint in ["token", "userinfo"] {
        for fault in [Fault::Error, Fault::TooLong] {
            provider.behaviour().fault = Some((endpoint, fault));
            check(endpoint).await;
        }
        // Nothing listens there.
        let nowhere = json!({ format!("{endpoint}_endpoint"): "http://127.0.0.1:1/" });
        provider.behaviour().metadata = nowhere;
        check(endpoint).await;
    }

    // A redirect is an answer, though not one to follow.
    provider.behaviour().fault = Some(("token", Fault::Redirect));
    let router = service(&pool, &provider, &[]);
    let before = count(&pool, "activity").await;
    let reply = Browser::new(&router).sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&pool, "activity").await, before);
    assert_eq!(count(&pool, "sessions").await, 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_silent_provider_is_given_up_on() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    provider.claim("groups", Value::Null);
    let impatient = || {
        let mut state = state(&pool, &provider, &[]);
        let timeout = Duration::from_millis(300);
        state.provider =
            Arc::new(oidc::Provider::with_timeout(&state.config.oidc, timeout).unwrap());
        Browser::new(&router(state))
    };
    let patience = Duration::from_secs(5);

    for endpoint in ["openid-configuration", "keys"] {
        provider.behaviour().fault = Some((endpoint, Fault::Hang));
        let mut browser = impatient();
        let reply = timeout(patience, browser.get("/auth/sign-in"))
            .await
            .unwrap();
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{endpoint}");
    }
    for endpoint in ["token", "userinfo"] {
        provider.behaviour().fault = Some((endpoint, Fault::Hang));
        let mut browser = impatient();
        let reply = timeout(patience, browser.sign_in(&provider)).await.unwrap();
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{endpoint}");
    }
    // Only the userinfo outage came after a token.
    let entries = entries(&pool).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].result, "failed");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_failure_midway_leaves_nothing() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    // The activity entry is the last thing written.
    sqlx::query("ALTER TABLE activity ADD CHECK (action <> 'sign_in')")
        .execute(&pool)
        .await
        .unwrap();

    let reply = browser.sign_in(&provider).await;

    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!browser.cookies.contains_key(COOKIE));
    for table in ["users", "sessions", "activity"] {
        assert_eq!(count(&pool, table).await, 0, "{table}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_provider_without_client_secret_post_gets_basic() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    provider.behaviour().auth_methods = json!(["client_secret_basic"]);
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    let reply = browser.sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_error_from_the_provider_is_not_reflected() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    for error in ["access_denied", "%3Cscript%3Ealert(1)%3C%2Fscript%3E"] {
        let callback = browser.start(&provider, "/auth/sign-in").await;
        let (_, state) = callback.split_once("&").unwrap();
        let path = format!("/auth/callback?error={error}&error_description=%3Cb%3Ehi&{state}");
        let reply = browser.get(&path).await;

        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            reply.headers[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        assert!(reply.headers.contains_key(header::CONTENT_SECURITY_POLICY));
        let page = reply.text();
        for text in [
            "<script",
            "alert",
            "access_denied",
            "<b>",
            "hi&",
            "<style",
            "style=",
        ] {
            assert!(!page.contains(text), "{page}");
        }
        // The attempt is used up.
        assert_eq!(browser.get(&callback).await.status, StatusCode::BAD_REQUEST);
    }
    // Only in the server log: this needs no identity, so anyone can do it.
    assert_eq!(count(&pool, "activity").await, 0);

    common::drop_test_db(pool).await;
}

/// Collects the log.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn secrets_stay_out_of_pages_and_logs() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish();
    // For the whole process: a subscriber of one thread can miss events that
    // other tests cause first. Their secrets differ from this test's.
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let good = provider.behaviour().clone();
    let mut shown = String::new();
    let mut browser = Browser::new(&router);

    browser.sign_in(&provider).await;
    for (claim, value) in [
        ("nonce", json!("another")),
        ("groups", json!(7)),
        ("groups", json!([])),
        ("email", json!(7)),
    ] {
        provider.claim(claim, value);
        shown += browser.sign_in(&provider).await.text();
        *provider.behaviour() = good.clone();
    }
    for alg in ["HS256", "none"] {
        provider.behaviour().alg = alg;
        shown += browser.sign_in(&provider).await.text();
        *provider.behaviour() = good.clone();
    }
    for endpoint in ["token", "userinfo"] {
        provider.claim("groups", Value::Null);
        provider.behaviour().fault = Some((endpoint, Fault::TooLong));
        shown += browser.sign_in(&provider).await.text();
        *provider.behaviour() = good.clone();
    }
    // The provider quotes the request in its error.
    let callback = browser.start(&provider, "/auth/sign-in").await;
    sqlx::query("UPDATE sign_in_attempts SET pkce_verifier = $1")
        .bind("a".repeat(43))
        .execute(&pool)
        .await
        .unwrap();
    shown += browser.get(&callback).await.text();

    // Again with the secret in the header.
    provider.behaviour().auth_methods = json!(["client_secret_basic"]);
    browser.router = service(&pool, &provider, &[]);
    browser.sign_in(&provider).await;
    provider.behaviour().fault = Some(("token", Fault::TooLong));
    shown += browser.sign_in(&provider).await.text();

    let refused = entries(&pool).await;
    assert_eq!(refused.len(), 9);
    shown += &format!("{refused:?}");
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("invalid_grant"), "the log was not captured");
    shown += &log;
    let mut secrets = provider.secrets();
    secrets.extend(browser.cookies.into_values());
    assert!(secrets.len() > 30);
    for secret in secrets {
        assert!(!shown.contains(&secret), "{secret} was shown");
    }

    common::drop_test_db(pool).await;
}
