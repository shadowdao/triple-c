//! Signing in as a browser does.

use std::collections::BTreeMap;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;
use triple_c_web::activity;
use triple_c_web::routes::router;
use triple_c_web::AppState;

use super::provider::Provider;
use super::{send, Reply, COOKIE};

/// The service, set up for `provider`. `staff` may sign in and `admins` are
/// admins, unless `settings` say otherwise.
pub fn state(pool: &PgPool, provider: &Provider, settings: &[(&str, &str)]) -> AppState {
    let mut all = settings.to_vec();
    all.push(("TCW_OIDC_ISSUER", provider.issuer()));
    all.push(("TCW_ALLOWED_GROUP", "staff"));
    super::state_with(pool.clone(), &all)
}

pub fn service(pool: &PgPool, provider: &Provider, settings: &[(&str, &str)]) -> Router {
    router(state(pool, provider, settings))
}

/// A browser with its cookies.
pub struct Browser {
    pub router: Router,
    pub cookies: BTreeMap<String, String>,
}

impl Browser {
    pub fn new(router: &Router) -> Browser {
        Browser {
            router: router.clone(),
            cookies: BTreeMap::new(),
        }
    }

    pub async fn get(&mut self, path: &str) -> Reply {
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
    pub async fn start(&mut self, provider: &Provider, path: &str) -> String {
        let reply = self.get(path).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
        provider.sign_in(location(&reply))
    }

    pub async fn sign_in(&mut self, provider: &Provider) -> Reply {
        let callback = self.start(provider, "/auth/sign-in").await;
        self.get(&callback).await
    }

    /// `/api/me`, for a browser that is signed in.
    pub async fn me(&mut self) -> Value {
        let reply = self.get("/api/me").await;
        assert_eq!(reply.status, StatusCode::OK);
        reply.json()
    }
}

pub fn location(reply: &Reply) -> &str {
    reply.headers[header::LOCATION].to_str().unwrap()
}

pub async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The activity log, oldest first.
pub async fn entries(pool: &PgPool) -> Vec<activity::Row> {
    let mut rows = activity::list(pool, None, 200).await.unwrap();
    rows.reverse();
    rows
}

/// A new sign-in in a new browser, which must be refused: a page with
/// `status`, no new session, and one `refused` entry. Returns the page's text and
/// the reason in the log.
pub async fn refused(
    pool: &PgPool,
    router: &Router,
    provider: &Provider,
    status: StatusCode,
) -> (String, String) {
    let (before, start) = (entries(pool).await.len(), Utc::now());
    let mut browser = Browser::new(router);
    let reply = browser.sign_in(provider).await;
    assert_eq!(reply.status, status, "{}", reply.text());
    assert!(!browser.cookies.contains_key(COOKIE));
    let new: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE created_at >= $1")
        .bind(start)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(new, 0);
    let entries = entries(pool).await;
    assert_eq!(entries.len(), before + 1);
    let entry = entries.last().unwrap();
    assert_eq!((&*entry.action, &*entry.result), ("sign_in", "refused"));
    let reason = entry.detail["reason"].as_str().unwrap().to_owned();
    (reply.text().to_owned(), reason)
}
