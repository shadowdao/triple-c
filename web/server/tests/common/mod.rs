//! Shared by the integration tests.

// Each test binary compiles its own copy and uses only some of it.
#![allow(dead_code)]

use std::process::Command;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::http::request::Builder;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use chrono::{TimeDelta, Utc};
use serde_json::Value;
use sqlx::{Connection, PgConnection, PgPool};
use tower::ServiceExt;
use triple_c_web::auth::{session, token, Areas};
use triple_c_web::config::Config;
use triple_c_web::AppState;
use uuid::Uuid;

pub mod aws;
pub mod aws_signature;
pub mod browser;
pub mod by_hand;
pub mod calls;
pub mod cases;
pub mod cloud;
pub mod container;
pub mod copying;
pub mod creation;
pub mod docker;
pub mod ec2;
pub mod elevenlabs;
pub mod enrol;
pub mod files;
pub mod gate;
pub mod https;
pub mod jobs;
pub mod journal;
pub mod kit;
pub mod line;
pub mod log;
pub mod machine;
pub mod managed;
pub mod mover;
pub mod moves;
pub mod notes;
pub mod page;
pub mod polly;
pub mod ports;
pub mod provider;
pub mod proxmox;
pub mod push;
pub mod rebuild;
pub mod restore;
pub mod restore_calls;
pub mod service;
pub mod sign_in;
pub mod slow_line;
pub mod snapshots;
pub mod ssh_keys;
pub mod stt;
pub mod terminals;
pub mod tts;
pub mod updates;
pub mod uploads;

const URL_VARIABLE: &str = "TCW_TEST_DATABASE_URL";

/// For a program that would go on for ever: it is killed with the test that starts
/// it, also when the whole run is.
/// Linux goes by the thread that starts it, not by the program: only to be called
/// on the test's own thread, not in `tokio::spawn` or `spawn_blocking`, whose thread
/// can end before the test does.
pub fn ends_with_the_test(command: &mut Command) -> &mut Command {
    #[cfg(target_os = "linux")]
    unsafe {
        use rustix::process::{set_parent_process_death_signal, Signal};
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| Ok(set_parent_process_death_signal(Some(Signal::KILL))?));
    }
    command
}

/// The service's own origin in tests.
pub const ORIGIN: &str = "https://tcw.example.com";
pub const COOKIE: &str = "__Host-tcw";
pub const CLIENT_ID: &str = "triple-c";
pub const CLIENT_SECRET: &str = "s3cret/client+value";

pub fn database_url() -> String {
    std::env::var(URL_VARIABLE)
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| {
            panic!("{URL_VARIABLE} is not set: database tests need a PostgreSQL server")
        })
}

/// A migrated pool on a schema of its own, so tests can run in parallel. Pass
/// it to [`drop_test_db`] at the end; a failed test leaves its schema behind
/// to be looked at.
pub async fn test_db() -> PgPool {
    let base = database_url();
    let schema = format!("tcw_test_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&base)
        .await
        .expect("cannot connect to the test database");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&mut admin)
        .await
        .expect("cannot create the test schema");
    admin.close().await.expect("cannot close the connection");

    let mut url = url::Url::parse(&base).expect("the test database URL is not a URL");
    url.query_pairs_mut()
        .append_pair("options[search_path]", &schema)
        // Whose connections these are, for `wait_for_blocked`.
        .append_pair("application_name", &schema);
    triple_c_web::db::connect(url.as_str())
        .await
        .expect("cannot migrate the test schema")
}

/// Removes the schema [`test_db`] made and closes its pool.
pub async fn drop_test_db(pool: PgPool) {
    let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
        .fetch_one(&pool)
        .await
        .expect("cannot read the schema name");
    assert!(schema.starts_with("tcw_test_"), "not a test schema");
    // What the service still reads may stand in the way (40P01, a deadlock); it
    // is over a moment later.
    for tries_left in (0..10).rev() {
        let drop = sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")));
        match drop.execute(&pool).await {
            Ok(_) => break,
            Err(sqlx::Error::Database(error))
                if tries_left > 0 && error.code().as_deref() == Some("40P01") => {}
            Err(error) => panic!("cannot drop the test schema: {error:?}"),
        }
    }
    pool.close().await;
}

/// The SQL of the README that takes back migration 21.
pub fn before_snapshots() -> String {
    from_the_readme("before-snapshots")
}

/// The one that takes back migration 22.
pub fn before_bedrock() -> String {
    from_the_readme("before-bedrock")
}

/// The one that takes back migration 30.
pub fn before_emergencies() -> String {
    from_the_readme("before-emergencies")
}

/// The one that takes back migration 34.
pub fn before_aws_systems() -> String {
    from_the_readme("before-aws-systems")
}

/// The one that takes back migration 23.
pub fn before_updates() -> String {
    from_the_readme("before-updates")
}

fn from_the_readme(name: &str) -> String {
    let readme = concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md");
    let readme = std::fs::read_to_string(readme).unwrap();
    let begin = &format!("save this as `{name}.sql`:\n\n```sql\n");
    let (_, sql) = readme
        .split_once(begin)
        .expect("the README has no such SQL");
    sql.split_once("```").unwrap().0.into()
}

/// `settings` on top of the usual ones; an empty value removes one.
pub fn config_with(settings: &[(&str, &str)]) -> Result<Config, String> {
    Config::from_vars(|name| {
        if let Some((_, value)) = settings.iter().find(|(key, _)| *key == name) {
            return Some(value.to_string());
        }
        let value = match name {
            "TCW_PUBLIC_URL" => ORIGIN,
            "TCW_DATABASE_URL" => "postgres://unused",
            "TCW_OIDC_ISSUER" => "https://id.example.com",
            "TCW_OIDC_CLIENT_ID" => CLIENT_ID,
            "TCW_OIDC_CLIENT_SECRET" => CLIENT_SECRET,
            "TCW_MASTER_KEY" => "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            "TCW_ADMIN_GROUP" => "admins",
            _ => return None,
        };
        Some(value.into())
    })
}

/// The service with the settings of [`config_with`].
pub fn state_with(pool: PgPool, settings: &[(&str, &str)]) -> AppState {
    let config = config_with(settings).expect("the test configuration is valid");
    let mut state = AppState::new(pool, config).expect("cannot set up the service");
    // No test sends anything to the push service of a browser's maker.
    state.push = push::to_nobody();
    // Nor to AWS.
    state.sts = aws::to_nobody().into();
    state
}

pub fn state_at(pool: PgPool, public_url: &str) -> AppState {
    state_with(pool, &[("TCW_PUBLIC_URL", public_url)])
}

pub fn state(pool: PgPool) -> AppState {
    state_with(pool, &[])
}

/// A new service on the same database.
pub fn router_on(pool: &PgPool) -> Router {
    triple_c_web::routes::router(state(pool.clone()))
}

/// Adds a user whose subject is `name` and whose email is `name@example.com`.
pub async fn add_user(pool: &PgPool, name: &str, is_admin: bool, groups: &[&str]) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO users (id, issuer, subject, email, is_admin, groups)
         VALUES ($1, 'https://id.example.com', $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(name)
    .bind(format!("{name}@example.com"))
    .bind(is_admin)
    .bind(groups)
    .execute(pool)
    .await
    .expect("cannot add a user");
    id
}

/// Waits until `count` connections wait, directly or not, for the connection
/// with process id `holder`. Notes that a machine is there do not count: they
/// come at any time, on a slow machine also in the middle of a test. Nor do the
/// connections of other tests: some locks are the same for all of a database.
pub async fn wait_for_blocked(pool: &PgPool, holder: i32, count: i64) {
    let waiting = async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "WITH RECURSIVE held(pid) AS (
                     SELECT $1::int
                     UNION
                     SELECT a.pid FROM pg_stat_activity a, held
                     WHERE held.pid = ANY(pg_blocking_pids(a.pid))
                         AND a.query NOT LIKE 'UPDATE credentials SET last_seen_at = %'
                 )
                 SELECT count(*) FROM held JOIN pg_stat_activity a USING (pid)
                 WHERE pid != $1
                     AND starts_with(a.application_name, current_setting('application_name'))",
            )
            .bind(holder)
            .fetch_one(pool)
            .await
            .unwrap();
            if blocked == count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(machine::HANGS, waiting)
        .await
        .expect("the sign-ins did not get stuck as expected");
}

pub async fn process_id(connection: &mut PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(connection)
        .await
        .unwrap()
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("the body is not JSON")
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.body).expect("the body is not text")
    }
}

/// What a system's secrets and its set-up have as their version while there are
/// none.
pub const NO_SECRETS: &str = "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";
pub const NO_SET_UP: &str = "bb5bb1b3a77487eecdeb0af136abad36d6d9d84ba2480015de68f2e21a70372a";

/// The version of what is at `path`, which a change has to name.
pub async fn version(client: &Client, path: &str) -> Value {
    let shown = client.get(path).await.json();
    assert!(shown["version"].is_string(), "{shown}");
    shown["version"].clone()
}

/// Sends `request` to the service as it is.
pub async fn send(router: &Router, request: Request<Body>) -> Reply {
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: to_bytes(body, 1 << 20).await.unwrap().to_vec(),
    }
}

/// A browser on the service's own page, signed in or not, or a program with an
/// API token.
pub struct Client {
    router: Router,
    /// The session cookie's value.
    pub token: Option<String>,
    /// The API token, instead of a session.
    pub api_token: Option<String>,
    /// The `Host` that is named, if any.
    pub host: Option<String>,
}

/// All areas, to change where that can be.
pub const ALL_AREAS: [(&str, bool); 8] = [
    ("teams", true),
    ("limits", true),
    ("backends", true),
    ("backend_rules", true),
    ("secrets", true),
    ("platforms", true),
    ("users", true),
    ("activity", false),
];

impl Client {
    pub fn anonymous(router: &Router) -> Client {
        Client {
            router: router.clone(),
            token: None,
            api_token: None,
            host: None,
        }
    }

    /// With a new API token called `terraform` that `maker` has made, for a day,
    /// for `areas`: each with whether it may be changed. Its ID comes too.
    pub async fn program(
        router: &Router,
        pool: &PgPool,
        maker: Uuid,
        areas: &[(&str, bool)],
    ) -> (Uuid, Client) {
        let grants = areas.iter().map(|(area, change)| {
            let grant = serde_json::json!({ "area": area, "change": change });
            serde_json::from_value(grant).unwrap()
        });
        let areas = Areas::checked(grants.collect()).unwrap();
        let mut tx = pool.begin().await.unwrap();
        let day = TimeDelta::days(1);
        let id = Uuid::new_v4();
        let made = token::create(&mut tx, id, maker, "terraform", &areas, day, Utc::now()).await;
        let (_, value) = made.unwrap().unwrap();
        tx.commit().await.unwrap();
        let client = Client {
            router: router.clone(),
            token: None,
            api_token: Some(value.expose().into()),
            host: None,
        };
        (id, client)
    }

    /// A new session of `user`, on each call.
    pub async fn signed_in(router: &Router, pool: &PgPool, user: Uuid) -> Client {
        let token = session::create(pool, user, Utc::now())
            .await
            .expect("cannot create a session");
        Client {
            router: router.clone(),
            token: Some(token.expose().into()),
            api_token: None,
            host: None,
        }
    }

    /// A request with what proves who it is from. Only a browser names its origin.
    pub fn request(&self, method: Method, path: &str) -> Builder {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(host) = &self.host {
            request = request.header(header::HOST, host);
        }
        if let Some(token) = &self.api_token {
            return request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = request.header(header::ORIGIN, ORIGIN);
        match &self.token {
            Some(token) => request.header(header::COOKIE, format!("{COOKIE}={token}")),
            None => request,
        }
    }

    pub async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Reply {
        let mut request = self.request(method, path);
        let body = match body {
            Some(json) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        send(&self.router, request.body(body).unwrap()).await
    }

    pub async fn get(&self, path: &str) -> Reply {
        self.send(Method::GET, path, None).await
    }
}
