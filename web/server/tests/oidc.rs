//! Signing in through the provider, from the first click to the session.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::activity;
use triple_c_web::routes::router;
use uuid::Uuid;

mod common;

use common::provider::{Fault, Key, Provider, ADMINS_ID, STAFF_ID};
use common::{send, Reply, COOKIE};

const SIGN_IN_COOKIE: &str = "__Host-tcw-sign-in";
const OVERAGE: &str = "your provider sent too many groups to list; ask your admin to limit the \
                       groups sent to this application or use app roles";

/// The service, set up for `provider`. `staff` may sign in and `admins` are
/// admins, unless `settings` say otherwise.
fn service(pool: &PgPool, provider: &Provider, settings: &[(&str, &str)]) -> Router {
    let mut all = settings.to_vec();
    all.push(("TCW_OIDC_ISSUER", provider.issuer()));
    all.push(("TCW_ALLOWED_GROUP", "staff"));
    router(common::state_with(pool.clone(), &all))
}

/// A browser with its cookies.
struct Browser {
    router: Router,
    cookies: BTreeMap<String, String>,
}

impl Browser {
    fn new(router: &Router) -> Browser {
        Browser {
            router: router.clone(),
            cookies: BTreeMap::new(),
        }
    }

    async fn get(&mut self, path: &str) -> Reply {
        let mut request = Request::get(path);
        for (name, value) in &self.cookies {
            request = request.header(header::COOKIE, format!("{name}={value}"));
        }
        let reply = send(&self.router, request.body(Body::empty()).unwrap()).await;
        for cookie in reply.headers.get_all(header::SET_COOKIE) {
            let (pair, _) = cookie.to_str().unwrap().split_once(';').unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            self.cookies.insert(name.into(), value.into());
        }
        reply
    }

    /// Starts a sign-in and signs in at the provider. Returns the callback.
    async fn start(&mut self, provider: &Provider, path: &str) -> String {
        let reply = self.get(path).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
        provider.sign_in(location(&reply))
    }

    async fn sign_in(&mut self, provider: &Provider) -> Reply {
        let callback = self.start(provider, "/auth/sign-in").await;
        self.get(&callback).await
    }

    /// `/api/me`, for a browser that is signed in.
    async fn me(&mut self) -> Value {
        let reply = self.get("/api/me").await;
        assert_eq!(reply.status, StatusCode::OK);
        reply.json()
    }
}

fn location(reply: &Reply) -> &str {
    reply.headers[header::LOCATION].to_str().unwrap()
}

async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The activity log, oldest first.
async fn entries(pool: &PgPool) -> Vec<activity::Row> {
    let mut rows = activity::list(pool, None, 200).await.unwrap();
    rows.reverse();
    rows
}

/// A new sign-in in a new browser, which must be refused: a page with
/// `status`, no session, and one `refused` entry. Returns the page's text and
/// the reason in the log.
async fn refused(
    pool: &PgPool,
    router: &Router,
    provider: &Provider,
    status: StatusCode,
) -> (String, String) {
    let (before, sessions) = (entries(pool).await.len(), count(pool, "sessions").await);
    let mut browser = Browser::new(router);
    let reply = browser.sign_in(provider).await;
    assert_eq!(reply.status, status, "{}", reply.text());
    assert!(!browser.cookies.contains_key(COOKIE));
    assert_eq!(count(pool, "sessions").await, sessions);
    let entries = entries(pool).await;
    assert_eq!(entries.len(), before + 1);
    let entry = entries.last().unwrap();
    assert_eq!((&*entry.action, &*entry.result), ("sign_in", "refused"));
    let reason = entry.detail["reason"].as_str().unwrap().to_owned();
    (reply.text().to_owned(), reason)
}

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
async fn second_sign_in_updates_email_and_groups_not_identity() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let first = browser.me().await;

    provider.claim("email", json!("ann.new@example.com"));
    provider.claim("groups", json!(["staff"]));
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let second = browser.me().await;

    assert_eq!(second["id"], first["id"]);
    assert_eq!(second["email"], "ann.new@example.com");
    assert_eq!(second["groups"], json!(["staff"]));
    assert_eq!(count(&pool, "users").await, 1);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn same_email_different_subject_is_a_different_user() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    let mut first = Browser::new(&router);
    first.sign_in(&provider).await;

    provider.claim("sub", json!("somebody-else"));
    let mut second = Browser::new(&router);
    second.sign_in(&provider).await;

    let (first, second) = (first.me().await, second.me().await);
    assert_eq!(first["email"], second["email"]);
    assert_ne!(first["id"], second["id"]);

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
        ("none", (Key::Main, "key-1"), ""),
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

    // Used up by a failure too: the code would have been good.
    let callback = browser.start(&provider, "/auth/sign-in").await;
    let (_, state) = callback.split_once("&").unwrap();
    let failed = browser.get(&format!("/auth/callback?{state}")).await;
    assert_eq!(failed.status, StatusCode::BAD_REQUEST);
    assert_eq!(browser.get(&callback).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&pool, "sessions").await, 1);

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
        let entries = entries(&pool).await;
        let entry = entries.last().unwrap();
        assert_eq!(entry.result, "refused");
        assert_eq!(entry.detail["reason"], "another browser started it");
    }
    assert_eq!(count(&pool, "sessions").await, 0);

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

    // A new attempt clears away the old ones, and only those.
    browser.start(&provider, "/auth/sign-in").await;
    age_attempts(&pool, 10).await;
    browser.start(&provider, "/auth/sign-in").await;
    browser.start(&provider, "/auth/sign-in").await;
    assert_eq!(count(&pool, "sign_in_attempts").await, 2);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn return_to_must_be_local() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    let long = format!("/{}", "a".repeat(5000));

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
        (&long, "/"),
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
async fn groups_as_a_single_string() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    provider.claim("groups", json!("staff"));

    browser.sign_in(&provider).await;

    assert_eq!(browser.me().await["groups"], json!(["staff"]));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn groups_only_in_userinfo() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    // Authentik with "Include claims in id_token" off.
    for claim in ["groups", "email", "name", "preferred_username"] {
        provider.claim(claim, Value::Null);
    }
    provider.behaviour().userinfo = json!({
        "groups": ["staff"],
        "email": "ann@example.com",
        "name": "Ann Example",
    });
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let me = browser.me().await;
    assert_eq!(me["groups"], json!(["staff"]));
    assert_eq!(me["label"], "ann@example.com");

    // About somebody else.
    provider.behaviour().userinfo = json!({ "sub": "somebody-else", "groups": ["staff"] });
    let status = StatusCode::BAD_REQUEST;
    let (_, why) = refused(&pool, &router, &provider, status).await;
    assert!(why.contains("userinfo"), "{why}");

    // No groups anywhere is no groups.
    provider.behaviour().userinfo = json!({});
    let (_, why) = refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;
    assert!(why.contains("TCW_ALLOWED_GROUP"), "{why}");

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn malformed_groups_are_not_no_groups() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let subject = provider.behaviour().claims["sub"].clone();
    // Everyone is allowed, so "no groups" would get in.
    let open = [("TCW_ALLOWED_GROUP", ""), ("TCW_ALLOW_ALL_USERS", "true")];
    let router = service(&pool, &provider, &open);
    let mut for_admin = open.to_vec();
    for_admin.push(("TCW_ADMIN_SUBJECT", subject.as_str().unwrap()));
    let for_admin = service(&pool, &provider, &for_admin);

    for (claim, value) in [
        ("groups", json!(7)),
        ("groups", json!({ "staff": true })),
        ("groups", json!(["staff", 7])),
        ("groups", json!([["staff"]])),
        ("_claim_names", json!("groups")),
    ] {
        provider.claim(claim, value.clone());
        let status = StatusCode::BAD_REQUEST;
        let (_, why) = refused(&pool, &router, &provider, status).await;
        assert!(why.contains("not a list"), "{value}: {why}");

        // In userinfo likewise.
        provider.behaviour().claims["groups"] = Value::Null;
        provider.behaviour().claims["_claim_names"] = Value::Null;
        provider.behaviour().userinfo = json!({ claim: value });
        refused(&pool, &router, &provider, status).await;

        let mut admin = Browser::new(&for_admin);
        admin.sign_in(&provider).await;
        assert_eq!(admin.me().await["is_admin"], true);
        provider.behaviour().userinfo = json!({});
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn authentik_preset_signs_in() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    assert!(provider.issuer().ends_with('/'));
    provider.claim("groups", json!(["family", "admins"]));
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    browser.sign_in(&provider).await;

    assert_eq!(browser.me().await["is_admin"], true);
    let issuer: String = sqlx::query_scalar("SELECT issuer FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(issuer, provider.issuer());

    common::drop_test_db(pool).await;
}

/// Entra's groups are object IDs.
const ENTRA: [(&str, &str); 2] = [
    ("TCW_ALLOWED_GROUP", STAFF_ID),
    ("TCW_ADMIN_GROUP", ADMINS_ID),
];

#[tokio::test]
async fn entra_preset_signs_in_with_group_ids() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    assert!(!provider.issuer().ends_with('/'));
    let router = service(&pool, &provider, &ENTRA);
    let mut browser = Browser::new(&router);

    browser.sign_in(&provider).await;
    let me = browser.me().await;
    assert_eq!(me["is_admin"], false);
    assert_eq!(me["groups"], json!([STAFF_ID]));
    assert_eq!(me["email"], Value::Null);

    // An app registration that is not set to send groups.
    provider.claim("groups", Value::Null);
    refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn entra_app_roles_through_the_roles_claim() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    let settings = [
        ("TCW_OIDC_GROUPS_CLAIM", "roles"),
        ("TCW_ALLOWED_GROUP", "User"),
        ("TCW_ADMIN_GROUP", "Admin"),
    ];
    let router = service(&pool, &provider, &settings);
    provider.claim("roles", json!(["User", "Admin"]));
    // Too many groups do not matter to someone with roles.
    provider.claim("groups", Value::Null);
    provider.claim("_claim_names", json!({ "groups": "src1" }));

    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    let me = browser.me().await;
    assert_eq!(me["is_admin"], true);
    assert_eq!(me["groups"], json!(["User", "Admin"]));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn entra_group_overage_is_refused_with_its_own_message() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    let subject = provider.behaviour().claims["sub"].clone();
    let mut with_subject = ENTRA.to_vec();
    with_subject.push(("TCW_ADMIN_SUBJECT", subject.as_str().unwrap()));
    let allow_all = [
        ("TCW_ALLOWED_GROUP", ""),
        ("TCW_ALLOW_ALL_USERS", "true"),
        ("TCW_ADMIN_GROUP", ADMINS_ID),
    ];
    // Groups sent in the `roles` claim (`emit_as_roles`).
    let as_roles = [ENTRA[0], ENTRA[1], ("TCW_OIDC_GROUPS_CLAIM", "roles")];
    let endpoint = "https://graph.microsoft.com/v1.0/users/x/getMemberObjects";
    provider.claim("groups", Value::Null);

    for (name, value) in [
        ("_claim_names", json!({ "groups": "src1" })),
        ("hasgroups", json!(true)),
    ] {
        provider.claim(name, value);
        provider.claim(
            "_claim_sources",
            json!({ "src1": { "endpoint": endpoint } }),
        );
        // Whether or not the person is in the admin group, which cannot be
        // known.
        for settings in [&ENTRA[..], &allow_all, &as_roles] {
            let router = service(&pool, &provider, settings);
            let status = StatusCode::FORBIDDEN;
            let (page, why) = refused(&pool, &router, &provider, status).await;
            assert!(page.contains(OVERAGE), "{page}");
            assert!(why.contains("too many groups"), "{why}");
        }

        let mut admin = Browser::new(&service(&pool, &provider, &with_subject));
        admin.sign_in(&provider).await;
        let me = admin.me().await;
        assert_eq!(me["is_admin"], true);
        assert_eq!(me["groups"], json!([]));
        provider.claim(name, Value::Null);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn missing_email_falls_back_for_the_label() {
    let pool = common::test_db().await;
    let provider = Provider::entra().await;
    let router = service(&pool, &provider, &ENTRA);
    let subject = provider.behaviour().claims["sub"].clone();

    for (missing, label) in [
        ("email", json!("Ann Example")),
        ("name", json!("ann@example.com")),
        ("preferred_username", subject),
    ] {
        provider.claim(missing, Value::Null);
        let mut browser = Browser::new(&router);
        browser.sign_in(&provider).await;
        assert_eq!(browser.me().await["label"], label, "without {missing}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn provider_down_at_start_then_recovers() {
    let pool = common::test_db().await;
    let provider = Provider::authentik_closed();
    let mut browser = Browser::new(&service(&pool, &provider, &[]));

    assert_eq!(browser.get("/healthz").await.status, StatusCode::OK);
    let reply = browser.get("/auth/sign-in").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.text().contains("sign-in provider unreachable"));

    provider.open();
    let reply = browser.get("/auth/sign-in").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);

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

    // In the middle of a sign-in it is a failure, not a refusal.
    provider.behaviour().fault = Some(("token", Fault::TooLong));
    let mut browser = Browser::new(&service(&pool, &provider, &[]));
    let reply = browser.sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(entries(&pool).await.last().unwrap().result, "failed");
    for fault in [Fault::Error, Fault::Redirect] {
        provider.behaviour().fault = Some(("token", fault));
        let reply = browser.sign_in(&provider).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(count(&pool, "sessions").await, 0);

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
async fn losing_the_admin_group_takes_effect_at_next_sign_in() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    provider.claim("groups", json!(["staff", "admins"]));
    let mut browser = Browser::new(&router);
    browser.sign_in(&provider).await;
    assert_eq!(browser.me().await["is_admin"], true);

    provider.claim("groups", json!(["staff"]));
    assert_eq!(browser.me().await["is_admin"], true);
    browser.sign_in(&provider).await;
    assert_eq!(browser.me().await["is_admin"], false);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_outsider_is_refused_without_naming_the_group() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[("TCW_ADMIN_GROUP", "chiefs")]);
    provider.claim("groups", json!(["family"]));

    let (page, why) = refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;

    assert!(!page.contains("staff") && !page.contains("chiefs"));
    assert!(!page.contains("TCW_"), "{page}");
    assert_eq!(why, "not in TCW_ALLOWED_GROUP");
    let entry = entries(&pool).await.pop().unwrap();
    assert_eq!(entry.actor_label, "ann@example.com");
    assert_eq!(entry.detail["subject"], provider.behaviour().claims["sub"]);
    assert_eq!(count(&pool, "users").await, 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_blocked_user_is_told_so() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let router = service(&pool, &provider, &[]);
    Browser::new(&router).sign_in(&provider).await;
    let id: Uuid = sqlx::query_scalar("UPDATE users SET blocked = true RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();

    let (page, why) = refused(&pool, &router, &provider, StatusCode::FORBIDDEN).await;

    assert!(page.contains("blocked"), "{page}");
    assert_eq!(why, "the user is blocked");
    let entry = entries(&pool).await.pop().unwrap();
    assert_eq!(entry.actor_id, Some(id));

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
        for text in ["<script", "alert", "access_denied", "<b>", "hi&", "style"] {
            assert!(!page.contains(text), "{page}");
        }
        assert_eq!(entries(&pool).await.last().unwrap().result, "refused");
        // The attempt is used up.
        assert_eq!(browser.get(&callback).await.status, StatusCode::BAD_REQUEST);
    }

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

    let refused = entries(&pool).await;
    assert_eq!(refused.len(), 10);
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
