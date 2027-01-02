//! That whoever makes a change may still make it at the moment it is made, and
//! that a request cannot be held open.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, Method, StatusCode};
use axum::Router;
use chrono::{TimeDelta, Utc};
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

use common::creation::Site;
use common::enrol::{add_system, authenticate, enrol, with_credential};
use common::rebuild::in_use;
use common::sign_in::count;
use common::terminals::Setup;
use common::{
    add_user, process_id, send, wait_for_blocked, Client, Reply, ALL_AREAS, NO_SECRETS, NO_SET_UP,
};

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
        let request = client
            .request(method, &path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::new(held))
            .unwrap();
        let router = router.clone();
        let reply = tokio::spawn(async move { send(&router, request).await });
        // An error means that the body was dropped unread.
        let _ = was_asked.await;
        Pending { body, reply }
    }

    async fn finish(self, body: impl Into<Bytes>) -> Reply {
        // Nobody may be waiting for it any more.
        let _ = self.body.send(body.into());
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
        "UPDATE sessions SET created_at = now() - interval '25 hours' WHERE user_id = $1",
        StatusCode::UNAUTHORIZED,
    ),
];

/// What can happen to a token of an admin's in that time.
const LOSSES_OF_A_TOKEN: [(&str, StatusCode); 6] = [
    (
        "UPDATE users SET blocked = true WHERE id = $1",
        StatusCode::UNAUTHORIZED,
    ),
    (
        "UPDATE users SET is_admin = false WHERE id = $1",
        StatusCode::UNAUTHORIZED,
    ),
    (
        "DELETE FROM api_tokens WHERE made_by = $1",
        StatusCode::UNAUTHORIZED,
    ),
    (
        "UPDATE api_tokens SET ends_at = now() WHERE made_by = $1",
        StatusCode::UNAUTHORIZED,
    ),
    // A month without a sign-in is over.
    (
        "UPDATE users SET last_sign_in = now() - interval '30 days' WHERE id = $1",
        StatusCode::UNAUTHORIZED,
    ),
    // Nothing does that, but the change asks again all the same.
    (
        "UPDATE api_tokens SET areas = replace(areas::text, 'true', 'false')::jsonb
         WHERE made_by = $1",
        StatusCode::FORBIDDEN,
    ),
];

const NEW_GLOBAL: &str = r#"{"scope": "global", "name": "New",
    "value": {"env": {"variable": "A", "value": "a"}}}"#;

/// Every change only an admin may make, on `admin` themselves, on `user` and
/// what they may have, on `team`, on the global `secret`, on `platform` or on its `size`.
fn changes(
    admin: Uuid,
    user: Uuid,
    team: Uuid,
    (secret, backend): (Uuid, Uuid),
    (platform, size): (Uuid, Uuid),
) -> [(Method, String, &'static str); 37] {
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
        (Method::POST, "/api/secrets".into(), NEW_GLOBAL),
        (
            Method::PUT,
            format!("/api/secrets/{secret}"),
            r#"{"name": "New"}"#,
        ),
        (Method::DELETE, format!("/api/secrets/{secret}"), ""),
        (Method::POST, "/api/backends".into(), NEW_BACKEND),
        (
            Method::PUT,
            format!("/api/backends/{backend}"),
            r#"{"kind": "ollama", "name": "New", "address": "http://127.0.0.1:1", "model": "m",
                "small_model": null}"#,
        ),
        (Method::DELETE, format!("/api/backends/{backend}"), ""),
        (Method::POST, "/api/platforms".into(), PLATFORM),
        (Method::PUT, format!("/api/platforms/{platform}"), PLATFORM),
        (Method::DELETE, format!("/api/platforms/{platform}"), ""),
        (Method::POST, format!("/api/platforms/{platform}/check"), ""),
        (
            Method::POST,
            format!("/api/platforms/{platform}/sizes"),
            r#"{"name": "New", "cores": 1, "memory_mib": 2048, "data_gib": 1}"#,
        ),
        (Method::DELETE, format!("/api/sizes/{size}"), ""),
        (Method::PUT, "/api/limits".into(), LIMITS),
        (Method::PUT, format!("/api/users/{user}/limits"), LIMITS),
        (Method::DELETE, format!("/api/users/{user}/limits"), ""),
        (
            Method::PUT,
            "/api/limits/groups?group=old".into(),
            GROUP_LIMITS,
        ),
        (Method::DELETE, "/api/limits/groups?group=old".into(), ""),
        (
            Method::PUT,
            "/api/backend-rules?group=old".into(),
            BACKEND_RULE,
        ),
        (Method::DELETE, "/api/backend-rules?group=old".into(), ""),
        // The rest is for no token.
        (
            Method::PUT,
            format!("/api/platforms/{platform}/known-warnings"),
            r#"{"text": "x", "known": true}"#,
        ),
        (
            Method::POST,
            "/api/tokens".into(),
            r#"{"name": "a", "areas": [{"area": "teams", "change": true}], "days": 1}"#,
        ),
        (
            Method::DELETE,
            format!("/api/tokens/{}", Uuid::new_v4()),
            "",
        ),
        (Method::PUT, "/api/settings".into(), SETTINGS),
        (
            Method::PUT,
            "/api/admin/voice/everybody".into(),
            r#"{"dictation": true}"#,
        ),
        (
            Method::PUT,
            "/api/admin/voice/groups?group=old".into(),
            r#"{"dictation": true}"#,
        ),
        (
            Method::DELETE,
            "/api/admin/voice/groups?group=old".into(),
            "",
        ),
        (
            Method::PUT,
            "/api/admin/editor/everybody".into(),
            r#"{"allowed": false}"#,
        ),
        (
            Method::PUT,
            "/api/admin/editor/groups?group=old".into(),
            r#"{"allowed": false}"#,
        ),
        (
            Method::DELETE,
            "/api/admin/editor/groups?group=old".into(),
            "",
        ),
    ]
}

const BACKEND_RULE: &str = r#"{"name": "New", "backends": [], "own_backends": true,
    "own_keys": true, "claude_login": true}"#;
const SETTINGS: &str = r#"{"max_permission_mode": "plan", "settings": {"permission_mode": null,
    "instructions": null, "tui": null, "effort": null, "auto_scroll": null, "focus_view": null,
    "thinking_summaries": null, "recap": null, "prompt_caching_1h": null, "git_name": null,
    "git_email": null, "time_zone": null, "agent_messages": null,
    "notification_names": null, "spell_check": null, "shared_memory": null, "web_ports": null,
    "files": null}}"#;
const LIMITS: &str = r#"{"max_systems": 9, "max_cores": 9, "max_memory_mib": 9,
    "max_data_gib": 9, "sizes": null}"#;
const GROUP_LIMITS: &str = r#"{"max_systems": 9, "max_cores": 9, "max_memory_mib": 9,
    "max_data_gib": 9, "sizes": null, "name": null}"#;

/// How many systems each may have, with a limit of their own or without.
async fn limits(pool: &PgPool) -> Vec<(Option<Uuid>, i32)> {
    sqlx::query_as("SELECT user_id, max_systems FROM limits ORDER BY user_id")
        .fetch_all(pool)
        .await
        .unwrap()
}

const NEW_BACKEND: &str = r#"{"scope": "global", "kind": "ollama", "name": "New",
    "address": "http://127.0.0.1:1", "model": "m"}"#;

/// Where nothing listens.
const PLATFORM: &str = r#"{"name": "New", "url": "https://127.0.0.1:1",
    "token": "tcw@pve!web=feedc0de-0000-4000-8000-fa4efa4efa4e", "node": "pve", "pool": "tcw",
    "storage": "local", "bridge": "vmbr0", "template_vmid": 9000, "vmid_first": 8200,
    "vmid_last": 8209, "network": {"addressing": "dhcp"}, "image": "image",
    "max_running_cores": 1, "max_running_memory_mib": 1, "max_data_gib": null}"#;

/// A platform and its size, both named `old`.
async fn add_platform(pool: &PgPool) -> (Uuid, Uuid) {
    let (platform, size) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO platforms
             (id, name, url, sealed, node, pool, storage, bridge, template_vmid, vmid_first,
              vmid_last, network, image, max_running_cores, max_running_memory_mib, enabled)
         VALUES ($1, 'old', 'https://127.0.0.1:1/', '\\x01', 'pve', 'tcw', 'local', 'vmbr0', 9000,
                 8200, 8209, '{\"addressing\": \"dhcp\"}', 'image', 1, 1, true)",
    )
    .bind(platform)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO sizes VALUES ($1, $2, 'old', 1, 2048, 1)")
        .bind(size)
        .bind(platform)
        .execute(pool)
        .await
        .unwrap();
    (platform, size)
}

/// The names of all platforms and sizes, and whether any was checked.
async fn platforms(pool: &PgPool) -> Vec<(String, bool)> {
    sqlx::query_as(
        "SELECT name, checked_at IS NOT NULL FROM platforms
         UNION ALL SELECT name, false FROM sizes",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_change_needs_authority_when_it_is_made() {
    changes_need_authority(&LOSSES, false).await;
}

#[tokio::test]
async fn a_change_with_a_token_needs_authority_when_it_is_made() {
    changes_need_authority(&LOSSES_OF_A_TOKEN, true).await;
}

async fn changes_need_authority(losses: &[(&str, StatusCode)], with_token: bool) {
    for (n, &(lose, status)) in losses.iter().enumerate() {
        // Every change asks the same function: that each does shows with one loss.
        let indexes = match (with_token, n) {
            (true, 0) => 0..27,
            (true, _) => 5..6,
            (false, _) => 0..37,
        };
        for index in indexes {
            let pool = common::test_db().await;
            let router = router(common::state(pool.clone()));
            let admin = add_user(&pool, "root", true, &["admins"]).await;
            let user = add_user(&pool, "ann", false, &["staff"]).await;
            let by_admin = match with_token {
                true => Client::program(&router, &pool, admin, &ALL_AREAS).await.1,
                false => Client::signed_in(&router, &pool, admin).await,
            };
            Client::signed_in(&router, &pool, user).await;
            let team = Uuid::new_v4();
            sqlx::query("INSERT INTO teams (id, name, oidc_group) VALUES ($1, 'Dev', 'dev')")
                .bind(team)
                .execute(&pool)
                .await
                .unwrap();
            let secret = add_secret(&pool, None, None).await;
            let backend = add_backend(&pool, None, None).await;
            let platform = add_platform(&pool).await;
            sqlx::query("INSERT INTO limits VALUES ($1, 1, 1, 1, 1, NULL)")
                .bind(user)
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO group_limits VALUES ('old', NULL, 1, 1, 1, 1, NULL)")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO backend_rules (oidc_group, own_backends, own_keys, claude_login)
                 VALUES ('old', false, false, false)",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO editor_rules VALUES ('old', true)")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO voice_rules VALUES ('old', false)")
                .execute(&pool)
                .await
                .unwrap();
            let (method, path, body) =
                changes(admin, user, team, (secret, backend), platform)[index].clone();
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
            assert_eq!(secrets(&pool).await, ["old"], "{what}");
            assert_eq!(backends(&pool).await, ["old"], "{what}");
            let old = ("old".to_owned(), false);
            assert_eq!(platforms(&pool).await, [old.clone(), old], "{what}");
            assert_eq!(limits(&pool).await, [(Some(user), 1), (None, 3)], "{what}");
            let settings: i32 = sqlx::query_scalar("SELECT max(version) FROM settings")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(settings, 1, "{what}");
            let of_groups: Vec<i32> = sqlx::query_scalar("SELECT max_systems FROM group_limits")
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(of_groups, [1], "{what}");
            let rules: Vec<bool> = sqlx::query_scalar("SELECT own_keys FROM backend_rules")
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(rules, [false], "{what}");
            let dictation: Vec<bool> = sqlx::query_scalar("SELECT dictation FROM voice_rules")
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(dictation, [false; 2], "{what}");
            let editor: Vec<bool> = sqlx::query_scalar("SELECT allowed FROM editor_rules")
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(editor, [true; 2], "{what}");

            common::drop_test_db(pool).await;
        }
    }
}

/// A secret of the team, of the user, or else a global one.
async fn add_secret(pool: &PgPool, team: Option<Uuid>, user: Option<Uuid>) -> Uuid {
    let scope = match (team, user) {
        (Some(_), _) => "team",
        (_, Some(_)) => "user",
        _ => "global",
    };
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO secrets (id, scope, team_id, user_id, kind, name, sealed)
         VALUES ($1, $2, $3, $4, 'env', 'old', '\\x01')",
    )
    .bind(id)
    .bind(scope)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// A backend of the team, of the user, or else a global one, as a manager may
/// have it.
async fn add_backend(pool: &PgPool, team: Option<Uuid>, user: Option<Uuid>) -> Uuid {
    let scope = match (team, user) {
        (Some(_), _) => "team",
        (_, Some(_)) => "user",
        _ => "global",
    };
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO backends (id, scope, team_id, user_id, kind, name, address, model, sealed)
         VALUES ($1, $2, $3, $4, 'ollama_cloud', 'old', 'https://ollama.com', 'm', '\\x01')",
    )
    .bind(id)
    .bind(scope)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// The names of all backends.
async fn backends(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM backends ORDER BY name")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The names of all secrets.
async fn secrets(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM secrets ORDER BY name")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The same for those who are no admins: a team's manager, and an owner.
#[tokio::test]
async fn a_change_to_a_secret_needs_authority_when_it_is_made() {
    let gone = "UPDATE users SET groups = '{}'";
    let demoted = "UPDATE users SET groups = '{dev}'";
    let regrouped = "UPDATE teams SET manager_group = 'others'";
    let blocked = "UPDATE users SET blocked = true";
    let signed_out = "DELETE FROM sessions";
    let of_team = [
        (gone, StatusCode::NOT_FOUND),
        (demoted, StatusCode::FORBIDDEN),
        (regrouped, StatusCode::NOT_FOUND),
        (blocked, StatusCode::UNAUTHORIZED),
        (signed_out, StatusCode::UNAUTHORIZED),
    ];
    let cases = of_team.map(|(lose, status)| (true, lose, status));
    let of_user = [blocked, signed_out].map(|lose| (false, lose, StatusCode::UNAUTHORIZED));

    for (is_team, lose, status) in cases.into_iter().chain(of_user) {
        for method in [Method::POST, Method::PUT, Method::DELETE] {
            let pool = common::test_db().await;
            let router = router(common::state(pool.clone()));
            let lea = add_user(&pool, "lea", false, &["leads"]).await;
            let team = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO teams (id, name, oidc_group, manager_group)
                 VALUES ($1, 'Dev', 'dev', 'leads')",
            )
            .bind(team)
            .execute(&pool)
            .await
            .unwrap();
            let (team_of, user_of) = match is_team {
                true => (Some(team), None),
                false => (None, Some(lea)),
            };
            let id = add_secret(&pool, team_of, user_of).await;
            let backend = add_backend(&pool, team_of, user_of).await;
            let value = json!({ "env": { "variable": "A_TOKEN", "value": "a" } });
            let (path, body) = match (&method, is_team) {
                (&Method::POST, true) => (
                    "/api/secrets".into(),
                    json!({ "scope": "team", "team_id": team, "name": "New", "value": value }),
                ),
                (&Method::POST, false) => (
                    "/api/secrets".into(),
                    json!({ "scope": "user", "name": "New", "value": value }),
                ),
                (&Method::DELETE, _) => (format!("/api/secrets/{id}"), json!({})),
                _ => (format!("/api/secrets/{id}"), json!({ "name": "New" })),
            };
            let what = format!("{lose}: {method} {path}");
            let client = Client::signed_in(&router, &pool, lea).await;

            let pending = Pending::start(&router, &client, method.clone(), path).await;
            sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
                .execute(&pool)
                .await
                .unwrap();
            let reply = pending.finish(body.to_string()).await;

            assert_eq!(reply.status, status, "{what}: {}", reply.text());
            assert_eq!(secrets(&pool).await, ["old"], "{what}");
            assert_eq!(count(&pool, "activity").await, 0, "{what}");

            // The same for a backend.
            let again = "UPDATE users SET groups = '{leads}', blocked = false";
            sqlx::query(again).execute(&pool).await.unwrap();
            let again = "UPDATE teams SET manager_group = 'leads'";
            sqlx::query(again).execute(&pool).await.unwrap();
            let (path, body) = match method {
                Method::POST => (
                    "/api/backends".into(),
                    json!({
                        "scope": if is_team { "team" } else { "user" }, "team_id": team_of,
                        "kind": "ollama_cloud", "name": "New", "model": "m", "key": "a",
                    }),
                ),
                Method::DELETE => (format!("/api/backends/{backend}"), json!({})),
                _ => (
                    format!("/api/backends/{backend}"),
                    json!({
                        "kind": "ollama_cloud", "name": "New", "model": "m", "small_model": null,
                    }),
                ),
            };
            let client = Client::signed_in(&router, &pool, lea).await;
            let pending = Pending::start(&router, &client, method, path).await;
            sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
                .execute(&pool)
                .await
                .unwrap();
            let reply = pending.finish(body.to_string()).await;
            assert_eq!(reply.status, status, "{what}: {}", reply.text());
            assert_eq!(backends(&pool).await, ["old"], "{what}");
            assert_eq!(count(&pool, "activity").await, 0, "{what}");

            common::drop_test_db(pool).await;
        }
    }
}

#[tokio::test]
async fn creating_a_system_needs_authority_when_it_is_done() {
    for lose in [
        "UPDATE users SET blocked = true WHERE subject = 'ann'",
        "DELETE FROM sessions",
        "UPDATE sessions SET last_seen_at = now() - interval '13 hours'",
    ] {
        let site = Site::new().await;
        let ann = site.setup.ann().await;
        let entries = count(site.pool(), "activity").await;

        let path = "/api/systems".to_owned();
        let pending = Pending::start(&site.setup.router, &ann, Method::POST, path).await;
        sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
            .execute(site.pool())
            .await
            .unwrap();
        let body = json!({ "name": "box", "size_id": site.size });
        let reply = pending.finish(body.to_string()).await;

        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{lose}");
        for (table, rows) in [("activity", entries), ("systems", 0), ("jobs", 0)] {
            assert_eq!(count(site.pool(), table).await, rows, "{lose}: {table}");
        }
        site.finish().await;
    }
}

/// Also what an admin does with somebody else's system.
#[tokio::test]
async fn starting_stopping_and_deleting_need_authority_when_they_are_done() {
    let site = Site::new().await;
    let system = site.created("box").await;
    let row = site.row(system).await;
    // One can be changed and switched off only if there is one.
    sqlx::query(
        "INSERT INTO update_windows (id, days, starts, minutes, zone)
         VALUES (gen_random_uuid(), 127, '03:00', 120, 'UTC')",
    )
    .execute(site.pool())
    .await
    .unwrap();
    // One that has its ID, as the paths have only one.
    sqlx::raw_sql(
        "INSERT INTO emergencies (id, reason, for_all, created_label, starts_at)
         SELECT id, 'why', false, 'boss', now() + interval '1 hour' FROM systems;
         INSERT INTO emergency_systems (emergency_id, system_id) SELECT id, id FROM systems",
    )
    .execute(site.pool())
    .await
    .unwrap();
    for (method, path, is_admin) in [
        (Method::POST, "systems/{id}/start", false),
        (Method::POST, "systems/{id}/stop", false),
        (Method::DELETE, "systems/{id}", false),
        (Method::POST, "admin/systems/{id}/stop", true),
        (Method::DELETE, "admin/systems/{id}", true),
        (Method::POST, "admin/systems/{id}/forget", true),
        (Method::POST, "systems/{id}/snapshots", false),
        (Method::DELETE, "systems/{id}/snapshots/{id}", false),
        (Method::POST, "systems/{id}/snapshots/{id}/restore", false),
        (Method::DELETE, "admin/systems/{id}/snapshots/{id}", true),
        (Method::POST, "systems/{id}/update", false),
        (Method::POST, "admin/systems/{id}/update", true),
        (Method::PUT, "update-window", false),
        (Method::DELETE, "update-window", false),
        (Method::PUT, "admin/update-windows/everybody", true),
        (Method::DELETE, "admin/update-windows/everybody", true),
        (Method::POST, "admin/platforms/{id}/updates-go-on", true),
        (Method::POST, "admin/emergencies", true),
        (Method::POST, "admin/emergencies/{id}/end", true),
        (
            Method::POST,
            "admin/emergencies/{id}/systems/{id}/let-in",
            true,
        ),
    ] {
        let mut losses = vec![
            ("UPDATE users SET blocked = true", StatusCode::UNAUTHORIZED),
            ("DELETE FROM sessions", StatusCode::UNAUTHORIZED),
        ];
        if is_admin {
            losses.push(("UPDATE users SET is_admin = false", StatusCode::FORBIDDEN));
        }
        for (lose, expected) in losses {
            let again = "UPDATE users SET blocked = false, is_admin = (subject = 'boss')";
            sqlx::query(again).execute(site.pool()).await.unwrap();
            let boss = "INSERT INTO users (id, issuer, subject, is_admin)
                        VALUES (gen_random_uuid(), 'https://id.example.com', 'boss', true)
                        ON CONFLICT DO NOTHING";
            sqlx::query(boss).execute(site.pool()).await.unwrap();
            let user = match is_admin {
                true => sqlx::query_scalar("SELECT id FROM users WHERE subject = 'boss'")
                    .fetch_one(site.pool())
                    .await
                    .unwrap(),
                false => site.setup.ann,
            };
            let client = site.setup.client(user).await;
            let (jobs, entries) = (
                count(site.pool(), "jobs").await,
                count(site.pool(), "activity").await,
            );
            let url = format!("/api/{}", path.replace("{id}", &system.0.to_string()));
            let pending = Pending::start(&site.setup.router, &client, method.clone(), url).await;
            sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
                .execute(site.pool())
                .await
                .unwrap();
            let window =
                json!({ "days": [1], "starts": "04:00", "minutes": 60, "zone": "Asia/Tokyo" });
            let has_name = method == Method::DELETE && !path.contains("update-window")
                || path.ends_with("/forget");
            let body = match has_name && !path.contains("snapshots") || path.ends_with("/restore") {
                true => json!({ "name": "box" }).to_string(),
                false if path.ends_with("/snapshots") => "{}".into(),
                false if path == "admin/systems/{id}/update" => {
                    json!({ "even_if_in_use": true }).to_string()
                }
                false if path == "admin/emergencies" => {
                    json!({ "reason": "New", "systems": null, "notice_minutes": 15 }).to_string()
                }
                false if method == Method::PUT => match is_admin {
                    true => json!({ "window": window, "enforced": true }).to_string(),
                    false => window.to_string(),
                },
                false => String::new(),
            };
            let reply = pending.finish(body).await;
            assert_eq!(reply.status, expected, "{path}: {lose}");
            assert_eq!(count(site.pool(), "jobs").await, jobs, "{path}: {lose}");
            assert_eq!(count(site.pool(), "activity").await, entries, "{path}");
            assert_eq!(site.good_credentials(system).await, 1, "{path}: {lose}");
        }
    }
    assert_eq!(site.row(system).await.wanted, row.wanted);
    let windows: Vec<(String, bool)> =
        sqlx::query_as("SELECT starts::text, enforced FROM update_windows")
            .fetch_all(site.pool())
            .await
            .unwrap();
    assert_eq!(windows, [("03:00:00".to_owned(), false)]);
    let emergencies: Vec<(bool, bool)> = sqlx::query_as(
        "SELECT ended_at IS NULL, let_in_at IS NULL
         FROM emergencies e JOIN emergency_systems ON emergency_id = e.id",
    )
    .fetch_all(site.pool())
    .await
    .unwrap();
    assert_eq!(emergencies, [(true, true)]);
    site.finish().await;
}

#[tokio::test]
async fn disconnecting_a_system_needs_authority_when_it_is_done() {
    for lose in [
        "UPDATE users SET blocked = true",
        "DELETE FROM sessions",
        "UPDATE sessions SET last_seen_at = now() - interval '13 hours'",
    ] {
        let pool = common::test_db().await;
        let router = router(common::state(pool.clone()));
        let ann = add_user(&pool, "ann", false, &[]).await;
        let system = add_system(&pool, ann, "box").await;
        let (credential, ..) = enrol(&pool, system).await;
        let client = Client::signed_in(&router, &pool, ann).await;
        let entries = count(&pool, "activity").await;

        let path = format!("/api/systems/{}/disconnect", system.0);
        let pending = Pending::start(&router, &client, Method::POST, path).await;
        sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
            .execute(&pool)
            .await
            .unwrap();
        let reply = pending.finish("").await;

        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{lose}");
        assert_eq!(count(&pool, "activity").await, entries, "{lose}");
        sqlx::query("UPDATE users SET blocked = false")
            .execute(&pool)
            .await
            .unwrap();
        let found = authenticate(&pool, &with_credential(&credential)).await;
        assert!(found.is_some(), "{lose}");

        common::drop_test_db(pool).await;
    }
}

#[tokio::test]
async fn rebuilding_a_system_needs_authority_when_it_is_done() {
    for (lose, status) in [
        ("UPDATE users SET blocked = true", StatusCode::UNAUTHORIZED),
        ("DELETE FROM sessions", StatusCode::UNAUTHORIZED),
        (
            "UPDATE systems SET owner_id = (SELECT id FROM users WHERE subject = 'bob')",
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (site, system) = in_use(|_| {}).await;
        add_user(site.pool(), "bob", false, &[]).await;
        let ann = site.setup.ann().await;
        let row = site.row(system).await;
        let entries = count(site.pool(), "activity").await;

        let path = format!("/api/systems/{}/rebuild", system.0);
        let pending = Pending::start(&site.setup.router, &ann, Method::POST, path).await;
        sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
            .execute(site.pool())
            .await
            .unwrap();
        let reply = pending.finish("").await;

        assert_eq!(reply.status, status, "{lose}");
        assert_eq!(count(site.pool(), "activity").await, entries, "{lose}");
        // The creation's.
        assert_eq!(count(site.pool(), "jobs").await, 1, "{lose}");
        assert_eq!(site.row(system).await, row, "{lose}");
        site.finish().await;
    }
}

#[tokio::test]
async fn a_change_to_what_a_system_gets_needs_authority_when_it_is_made() {
    for (lose, status) in [
        ("UPDATE users SET blocked = true", StatusCode::UNAUTHORIZED),
        ("DELETE FROM sessions", StatusCode::UNAUTHORIZED),
        (
            "UPDATE systems SET owner_id = (SELECT id FROM users WHERE subject = 'bob')",
            StatusCode::NOT_FOUND,
        ),
        // The secret is not theirs to use any more.
        (
            "UPDATE users SET last_sign_in = now() - interval '8 days'",
            StatusCode::NOT_FOUND,
        ),
    ] {
        for (method, what) in [
            (Method::PUT, "secrets"),
            (Method::PUT, "backend"),
            (Method::PUT, "setup"),
            (Method::POST, "setup/run"),
        ] {
            if what.starts_with("setup") && lose.contains("last_sign_in") {
                continue;
            }
            let pool = common::test_db().await;
            let router = router(common::state(pool.clone()));
            let ann = add_user(&pool, "ann", false, &[]).await;
            add_user(&pool, "bob", false, &[]).await;
            let system = add_system(&pool, ann, "box").await;
            let secret = add_secret(&pool, None, None).await;
            let backend = add_backend(&pool, None, None).await;
            let client = Client::signed_in(&router, &pool, ann).await;

            let path = format!("/api/systems/{}/{what}", system.0);
            let pending = Pending::start(&router, &client, method, path).await;
            sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
                .execute(&pool)
                .await
                .unwrap();
            let body = match what {
                "secrets" => json!({ "secret_ids": [secret], "version": NO_SECRETS }),
                "backend" => json!({ "backend_id": backend }),
                "setup/run" => json!({ "version": NO_SET_UP }),
                _ => json!({ "repos": [], "script": "make", "version": NO_SET_UP }),
            };
            let reply = pending.finish(body.to_string()).await;

            assert_eq!(reply.status, status, "{lose}: {what}");
            for table in ["activity", "system_secrets", "jobs"] {
                assert_eq!(count(&pool, table).await, 0, "{lose}: {what}");
            }
            let script: Option<String> = sqlx::query_scalar("SELECT setup_script FROM systems")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(script, None, "{lose}: {what}");
            let chosen: Option<Uuid> = sqlx::query_scalar("SELECT backend_id FROM systems")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(chosen, None, "{lose}: {what}");
            common::drop_test_db(pool).await;
        }
    }
}

/// Its code is good for one time, and must not be spent for somebody who may
/// not use the system any more.
#[tokio::test(flavor = "multi_thread")]
async fn finishing_a_sign_in_needs_authority_when_it_is_done() {
    for (lose, status) in [
        ("UPDATE users SET blocked = true", StatusCode::UNAUTHORIZED),
        ("DELETE FROM sessions", StatusCode::UNAUTHORIZED),
        (
            "UPDATE systems SET owner_id = (SELECT id FROM users WHERE subject = 'bob')",
            StatusCode::NOT_FOUND,
        ),
    ] {
        let setup = Setup::new().await;
        add_user(&setup.pool, "bob", false, &[]).await;
        let answer = "HTTP/1.1 200 OK\r\n\r\nSigned in";
        setup.fake.listen(false, 8250, answer);
        let path = format!("/api/systems/{}/sign-in", setup.system.0);
        let body = json!({ "address": "http://localhost:8250/callback?code=fake" });
        let client = setup.ann().await;
        let entries = count(&setup.pool, "activity").await;

        // Held up at the machine, which is asked for its ports first.
        let (asked, go_on) = setup.fake.hold();
        let reply = tokio::spawn(async move { client.send(Method::POST, &path, Some(body)).await });
        asked.await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
            .execute(&setup.pool)
            .await
            .unwrap();
        go_on.send(()).unwrap();
        let reply = reply.await.unwrap();

        assert_eq!(reply.status, status, "{lose}: {}", reply.text());
        assert!(setup.fake.tmux().called.is_empty(), "{lose}");
        assert_eq!(count(&setup.pool, "activity").await, entries, "{lose}");
        setup.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_to_a_terminal_needs_authority_when_it_is_made() {
    for (lose, status) in [
        ("UPDATE users SET blocked = true", StatusCode::UNAUTHORIZED),
        ("DELETE FROM sessions", StatusCode::UNAUTHORIZED),
        (
            "UPDATE systems SET owner_id = (SELECT id FROM users WHERE subject = 'bob')",
            StatusCode::NOT_FOUND,
        ),
    ] {
        for method in [Method::POST, Method::DELETE] {
            let setup = Setup::new().await;
            add_user(&setup.pool, "bob", false, &[]).await;
            let terminal = setup.terminal().await;
            let (path, body) = match method {
                Method::POST => (setup.path(), r#"{"kind": "bash", "name": "new"}"#),
                _ => (format!("{}/{terminal}", setup.path()), ""),
            };
            let what = format!("{lose}: {method}");
            let client = setup.ann().await;

            // Held up at the machine, which is asked before anything is done.
            let (asked, go_on) = setup.fake.hold();
            let router = setup.router.clone();
            let body = body.to_owned();
            let reply = tokio::spawn(async move {
                let pending = Pending::start(&router, &client, method, path).await;
                pending.finish(body).await
            });
            asked.await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
                .execute(&setup.pool)
                .await
                .unwrap();
            go_on.send(()).unwrap();
            let reply = reply.await.unwrap();

            assert_eq!(reply.status, status, "{what}: {}", reply.text());
            assert_eq!(setup.fake.tmux().sessions.len(), 1, "{what}");
            assert_eq!(setup.activity().await.len(), 1, "{what}");
            setup.finish().await;
        }
    }
}

/// What is said to Claude is done with all that Claude may do.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_and_a_picture_need_authority_when_they_are_passed_on() {
    for (lose, status) in [
        ("UPDATE users SET blocked = true", StatusCode::UNAUTHORIZED),
        ("DELETE FROM sessions", StatusCode::UNAUTHORIZED),
        (
            "UPDATE systems SET owner_id = (SELECT id FROM users WHERE subject = 'bob')",
            StatusCode::NOT_FOUND,
        ),
    ] {
        for (what, body) in [
            ("message", &br#"{"text": "hello", "send": true}"#[..]),
            ("pictures", b"\x89PNG\r\n\x1a\nfake"),
        ] {
            let setup = Setup::new().await;
            add_user(&setup.pool, "bob", false, &[]).await;
            let terminal = Uuid::new_v4();
            setup.fake.add(terminal);
            let key = terminal.to_string();
            setup.fake.tmux().sessions.get_mut(&key).unwrap().kind = "claude".into();
            let path = format!("{}/{terminal}/{what}", setup.path());
            let client = setup.ann().await;

            // Held up at the machine, which is asked for the terminal first.
            let (asked, go_on) = setup.fake.hold();
            let router = setup.router.clone();
            let reply = tokio::spawn(async move {
                let pending = Pending::start(&router, &client, Method::POST, path).await;
                pending.finish(body).await
            });
            asked.await.unwrap();
            let before = setup.fake.tmux().commands.len();
            sqlx::query(sqlx::AssertSqlSafe(lose.to_owned()))
                .execute(&setup.pool)
                .await
                .unwrap();
            go_on.send(()).unwrap();
            let reply = reply.await.unwrap();

            assert_eq!(reply.status, status, "{lose}: {what}: {}", reply.text());
            // At most the question itself, and nothing after it.
            let commands = setup.fake.tmux().commands.split_off(before);
            let is_change = |command: &[String]| {
                let command = command.join(" ");
                command.contains("paste-buffer") || command.contains("triple-c-pictures")
            };
            assert!(
                !commands.iter().any(|(_, one)| is_change(one)),
                "{lose}: {what}"
            );
            assert!(setup.fake.tmux().files.is_empty(), "{lose}: {what}");
            setup.finish().await;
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
    let before = session::lookup(&pool, &token, TimeDelta::hours(24), Utc::now())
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
        let reply = tokio::time::timeout(Duration::from_secs(20), pending.reply)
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
