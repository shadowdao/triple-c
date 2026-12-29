//! Secrets: who sees one, who changes one, who may use one, and that nothing
//! gives a value away.

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::routes::{router, table};
use triple_c_web::secrets::{self, Scope, SecretStore, SecretValue};
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::sign_in::{count, entries};
use common::{add_user, process_id, wait_for_blocked, Client, Reply};

const MARKER: &str = "marker-5c0e";

/// The service with one team, and one user of each standing towards it.
struct Setup {
    pool: PgPool,
    state: AppState,
    router: Router,
    team: Uuid,
    admin: Uuid,
    /// Of the team, and not in it.
    manager: Uuid,
    member: Uuid,
    outsider: Uuid,
}

async fn setup() -> Setup {
    let pool = common::test_db().await;
    let state = common::state(pool.clone());
    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, name, oidc_group, manager_group)
         VALUES ($1, 'Dev', 'dev', 'leads')",
    )
    .bind(team)
    .execute(&pool)
    .await
    .unwrap();
    Setup {
        router: router(state.clone()),
        state,
        team,
        admin: add_user(&pool, "root", true, &["admins"]).await,
        manager: add_user(&pool, "lea", false, &["leads"]).await,
        member: add_user(&pool, "max", false, &["dev"]).await,
        outsider: add_user(&pool, "eve", false, &["ops", "Dev", "Leads"]).await,
        pool,
    }
}

impl Setup {
    async fn client(&self, user: Uuid) -> Client {
        Client::signed_in(&self.router, &self.pool, user).await
    }

    async fn post(&self, user: Uuid, body: Value) -> Reply {
        let client = self.client(user).await;
        client.send(Method::POST, "/api/secrets", Some(body)).await
    }

    async fn put(&self, user: Uuid, id: Uuid, body: Value) -> Reply {
        let client = self.client(user).await;
        let path = format!("/api/secrets/{id}");
        client.send(Method::PUT, &path, Some(body)).await
    }

    async fn delete(&self, user: Uuid, id: Uuid) -> Reply {
        let client = self.client(user).await;
        let path = format!("/api/secrets/{id}");
        client.send(Method::DELETE, &path, None).await
    }

    /// Creates a secret, which must work, and returns its ID.
    async fn create(&self, user: Uuid, body: Value) -> Uuid {
        let reply = self.post(user, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        reply.json()["id"].as_str().unwrap().parse().unwrap()
    }

    async fn global(&self, name: &str) -> Uuid {
        let body = json!({ "scope": "global", "name": name, "value": env(MARKER) });
        self.create(self.admin, body).await
    }

    async fn team(&self, name: &str) -> Uuid {
        self.create(self.manager, self.team_body(name)).await
    }

    fn team_body(&self, name: &str) -> Value {
        json!({ "scope": "team", "team_id": self.team, "name": name, "value": env(MARKER) })
    }

    async fn own(&self, user: Uuid, name: &str) -> Uuid {
        self.create(user, own_body(name)).await
    }

    async fn list(&self, user: Uuid) -> Value {
        let reply = self.client(user).await.get("/api/secrets").await;
        assert_eq!(reply.status, StatusCode::OK);
        reply.json()
    }

    /// The names and `can_manage` flags in `user`'s list.
    async fn listed(&self, user: Uuid) -> Vec<(String, bool)> {
        let list = self.list(user).await;
        let list = list.as_array().unwrap().iter();
        list.map(|item| {
            let name = item["name"].as_str().unwrap().to_owned();
            (name, item["can_manage"].as_bool().unwrap())
        })
        .collect()
    }

    /// The one secret with this ID in an admin's list.
    async fn shown(&self, id: Uuid) -> Value {
        let list = self.list(self.admin).await;
        let mut found = list.as_array().unwrap().iter();
        found.find(|item| item["id"] == json!(id)).unwrap().clone()
    }

    async fn usable(&self, user: Uuid, now: DateTime<Utc>) -> Vec<String> {
        let views = secrets::usable_by(&self.pool, user, now).await.unwrap();
        views.into_iter().map(|view| view.name).collect()
    }

    /// The environment value stored under `id`.
    async fn value(&self, id: Uuid) -> String {
        match self.state.secrets.get(id).await.unwrap() {
            SecretValue::Env { value, .. } => value.to_string(),
            other => panic!("{other:?}"),
        }
    }

    async fn done(self) {
        common::drop_test_db(self.pool).await;
    }
}

fn env(value: &str) -> Value {
    json!({ "env": { "variable": "APP_TOKEN", "value": value } })
}

fn own_body(name: &str) -> Value {
    json!({ "scope": "user", "name": name, "value": env(MARKER) })
}

/// A value of each kind with `secret` in it, its kind and what may be shown.
fn each_kind(secret: &str) -> [(&'static str, Value, Value); 4] {
    [
        (
            "anthropic_api_key",
            json!({ "anthropic_api_key": { "key": secret } }),
            json!({}),
        ),
        (
            "bedrock",
            json!({ "bedrock": {
                "access_key_id": secret, "secret_access_key": secret, "region": "eu-west-1",
            } }),
            json!({ "region": "eu-west-1" }),
        ),
        (
            "git",
            json!({ "git": {
                "host": "git.example.com:3000", "username": "bot", "token": secret,
            } }),
            json!({ "host": "git.example.com:3000", "username": "bot" }),
        ),
        ("env", env(secret), json!({ "variable": "APP_TOKEN" })),
    ]
}

fn message(reply: &Reply) -> String {
    reply.json()["error"].as_str().unwrap().to_owned()
}

async fn set(pool: &PgPool, assignment: &str, user: Uuid) {
    let update = format!("UPDATE users SET {assignment} WHERE id = $1");
    let done = sqlx::query(sqlx::AssertSqlSafe(update))
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(done.rows_affected(), 1);
}

/// Every row of `table` as text; bytes show as hex.
async fn rows(pool: &PgPool, table: &str) -> Vec<String> {
    let query = format!("SELECT row_to_json(t)::text FROM {table} t");
    sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn each_kind_is_stored_and_read_back() {
    let setup = setup().await;

    for (kind, value, meta) in each_kind(MARKER) {
        let body = json!({ "scope": "global", "name": kind, "value": value });
        let reply = setup.post(setup.admin, body).await;

        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let shown = reply.json();
        let expected = json!({
            "id": shown["id"], "scope": "global", "team_id": null, "kind": kind, "name": kind,
            "meta": meta, "required": false, "visible": false, "on_all_systems": false,
            "version": "1", "updated_at": shown["updated_at"], "can_manage": true,
        });
        assert_eq!(shown, expected);
        let updated_at = shown["updated_at"].as_str().unwrap();
        assert!(DateTime::parse_from_rfc3339(updated_at).is_ok());
        let id: Uuid = shown["id"].as_str().unwrap().parse().unwrap();
        let mut listed = setup.shown(id).await;
        let of_the_list = listed.as_object_mut().unwrap();
        assert_eq!(of_the_list.remove("can_use"), Some(json!(true)));
        assert_eq!(of_the_list.remove("systems"), Some(json!([])));
        assert_eq!(listed, expected);
        let stored = setup.state.secrets.get(id).await.unwrap();
        let fields = match &stored {
            SecretValue::AnthropicApiKey { key } => vec![key],
            SecretValue::Bedrock {
                access_key_id,
                secret_access_key,
                ..
            } => vec![access_key_id, secret_access_key],
            SecretValue::Git { token, .. } => vec![token],
            SecretValue::Env { value, .. } => vec![value],
            // See ssh_keys.rs beside this.
            SecretValue::SshKey(_) => unreachable!(),
        };
        assert_eq!((stored.kind(), stored.meta()), (kind, meta));
        assert!(fields.iter().all(|field| field.as_str() == MARKER));
    }

    setup.done().await;
}

#[tokio::test]
async fn no_response_contains_a_value() {
    let setup = setup().await;
    let everyone = [setup.admin, setup.manager, setup.member, setup.outsider];
    let mut replies = Vec::new();

    for (kind, value, _) in each_kind(MARKER) {
        for (user, mut body) in [
            (setup.admin, json!({ "scope": "global" })),
            (
                setup.manager,
                json!({ "scope": "team", "team_id": setup.team }),
            ),
            (setup.member, json!({ "scope": "user" })),
        ] {
            body["name"] = kind.into();
            body["value"] = value.clone();
            let created = setup.post(user, body.clone()).await;
            assert_eq!(created.status, StatusCode::CREATED);
            let id = created.json()["id"].as_str().unwrap().parse().unwrap();
            replies.push(created);
            // A duplicate, a change and changes that are refused.
            replies.push(setup.post(user, body).await);
            let change = json!({ "name": kind, "value": value });
            replies.push(setup.put(user, id, change.clone()).await);
            assert_eq!(replies.last().unwrap().status, StatusCode::NO_CONTENT);
            replies.push(setup.put(setup.outsider, id, change).await);
        }
    }
    let gets = table().into_iter().filter(|r| r.method == Method::GET);
    for route in gets {
        for user in everyone {
            replies.push(setup.client(user).await.get(route.path).await);
        }
    }

    assert_eq!(setup.listed(setup.member).await.len(), 12);
    for reply in &replies {
        // Not all of them are text.
        let text = String::from_utf8_lossy(&reply.body);
        assert!(!text.contains(MARKER), "{text}");
    }

    setup.done().await;
}

#[tokio::test]
async fn database_and_activity_log_hold_no_value() {
    let setup = setup().await;
    let mut created = 0;
    for (kind, value, _) in each_kind(MARKER) {
        for scope in ["global", "team", "user"] {
            let mut body = json!({ "scope": scope, "name": kind, "value": value });
            if scope == "team" {
                body["team_id"] = json!(setup.team);
            }
            let id = setup.create(setup.admin, body).await;
            let change = json!({ "name": format!("{kind}-2"), "value": value });
            let reply = setup.put(setup.admin, id, change).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);
            created += 1;
        }
    }

    let stored = rows(&setup.pool, "secrets").await;
    assert_eq!(stored.len(), created);
    let logged = rows(&setup.pool, "activity").await;
    assert_eq!(logged.len(), 2 * created);
    let hex: String = MARKER.bytes().map(|b| format!("{b:02x}")).collect();
    for row in stored.iter().chain(&logged) {
        assert!(!row.contains(MARKER) && !row.contains(&hex), "{row}");
    }

    setup.done().await;
}

#[tokio::test]
async fn everyone_sees_what_is_theirs_to_see() {
    let setup = setup().await;
    setup.global("global").await;
    let team = setup.team("team").await;
    setup.own(setup.member, "own").await;
    let flags = |expected: &[(&str, bool)]| -> Vec<(String, bool)> {
        expected.iter().map(|(n, m)| (n.to_string(), *m)).collect()
    };

    for (user, expected) in [
        (setup.admin, flags(&[("global", true), ("team", true)])),
        (setup.manager, flags(&[("global", false), ("team", true)])),
        (
            setup.member,
            flags(&[("global", false), ("own", true), ("team", false)]),
        ),
        (setup.outsider, flags(&[("global", false)])),
    ] {
        assert_eq!(setup.listed(user).await, expected);
    }
    let shown = setup.shown(team).await;
    assert_eq!(shown["scope"], "team");
    assert_eq!(shown["team_id"], json!(setup.team));

    setup.done().await;
}

#[tokio::test]
async fn admin_cannot_see_or_change_a_users_secret() {
    let setup = setup().await;
    let id = setup.own(setup.member, "own").await;

    assert_eq!(setup.list(setup.admin).await, json!([]));
    for body in [
        json!({ "name": "mine" }),
        json!({ "name": "own", "value": env("other") }),
        json!({ "name": "own", "required": true }),
        // Not even that its kind or scope is another.
        json!({ "name": "own", "value": { "anthropic_api_key": { "key": "k" } } }),
        json!({ "name": "own", "scope": "global" }),
    ] {
        let reply = setup.put(setup.admin, id, body.clone()).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{body}");
    }
    let reply = setup.delete(setup.admin, id).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    assert_eq!(setup.listed(setup.member).await, [("own".into(), true)]);
    assert_eq!(setup.value(id).await, MARKER);
    // The creation alone.
    assert_eq!(count(&setup.pool, "activity").await, 1);

    setup.done().await;
}

#[tokio::test]
async fn the_owner_changes_their_own_secret() {
    let setup = setup().await;
    let id = setup.own(setup.outsider, "own").await;

    let body = json!({ "name": "new", "value": env("other") });
    let reply = setup.put(setup.outsider, id, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(setup.value(id).await, "other");
    assert_eq!(setup.listed(setup.outsider).await, [("new".into(), true)]);
    let reply = setup.delete(setup.outsider, id).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(count(&setup.pool, "secrets").await, 0);
    let reply = setup.delete(setup.outsider, id).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);

    setup.done().await;
}

/// The answers to creating a secret there, changing one and deleting one.
async fn attempts(setup: &Setup, user: Uuid, id: Uuid, mut body: Value) -> [StatusCode; 3] {
    body["name"] = "another".into();
    [
        setup.post(user, body).await.status,
        setup.put(user, id, json!({ "name": "new" })).await.status,
        setup.delete(user, id).await.status,
    ]
}

#[tokio::test]
async fn member_can_see_but_not_change_team_secret() {
    let setup = setup().await;
    let id = setup.team("team").await;

    let statuses = attempts(&setup, setup.member, id, setup.team_body("")).await;

    assert_eq!(statuses, [StatusCode::FORBIDDEN; 3]);
    assert_eq!(setup.listed(setup.member).await, [("team".into(), false)]);
    assert_eq!(count(&setup.pool, "activity").await, 1);

    setup.done().await;
}

#[tokio::test]
async fn outsider_gets_404() {
    let setup = setup().await;
    let id = setup.team("team").await;

    let statuses = attempts(&setup, setup.outsider, id, setup.team_body("")).await;

    assert_eq!(statuses, [StatusCode::NOT_FOUND; 3]);
    assert_eq!(setup.list(setup.outsider).await, json!([]));
    // As for a team that is not there.
    let mut body = setup.team_body("a");
    body["team_id"] = json!(Uuid::new_v4());
    for user in [setup.outsider, setup.admin] {
        let reply = setup.post(user, body.clone()).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(count(&setup.pool, "secrets").await, 1);

    setup.done().await;
}

#[tokio::test]
async fn manager_can_change() {
    let setup = setup().await;

    for user in [setup.manager, setup.admin] {
        let id = setup.team("team").await;
        let [created, changed, deleted] = attempts(&setup, user, id, setup.team_body("")).await;
        assert_eq!(created, StatusCode::CREATED);
        assert_eq!([changed, deleted], [StatusCode::NO_CONTENT; 2]);
        sqlx::query("DELETE FROM secrets")
            .execute(&setup.pool)
            .await
            .unwrap();
    }

    setup.done().await;
}

#[tokio::test]
async fn only_admins_change_global_secrets() {
    let setup = setup().await;
    let id = setup.global("global").await;
    let body = json!({ "scope": "global", "value": env("a") });

    for user in [setup.manager, setup.member, setup.outsider] {
        let statuses = attempts(&setup, user, id, body.clone()).await;
        assert_eq!(statuses, [StatusCode::FORBIDDEN; 3]);
    }
    assert_eq!(count(&setup.pool, "activity").await, 1);
    let [created, changed, deleted] = attempts(&setup, setup.admin, id, body).await;
    assert_eq!(created, StatusCode::CREATED);
    assert_eq!([changed, deleted], [StatusCode::NO_CONTENT; 2]);

    setup.done().await;
}

#[tokio::test]
async fn only_admin_sets_required() {
    let setup = setup().await;
    let mut body = setup.team_body("one");
    body["required"] = true.into();

    let reply = setup.post(setup.manager, body.clone()).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(count(&setup.pool, "secrets").await, 0);
    let one = setup.create(setup.admin, body).await;
    let two = setup.team("two").await;
    let global = setup.global("three").await;

    // The managers of the team can neither take it away nor give it.
    for (id, name, required) in [(one, "one", false), (two, "two", true)] {
        let body = json!({ "name": name, "required": required });
        let reply = setup.put(setup.manager, id, body.clone()).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        assert_eq!(setup.shown(id).await["required"], !required);
        let reply = setup.put(setup.admin, id, body).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(setup.shown(id).await["required"], required);
    }
    let body = json!({ "name": "three", "required": true });
    let reply = setup.put(setup.admin, global, body).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(setup.shown(global).await["required"], true);

    // They can change the rest of one that is, whether or not they say so.
    for body in [
        json!({ "name": "new" }),
        json!({ "name": "newer", "required": true }),
    ] {
        let reply = setup.put(setup.manager, two, body.clone()).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        let shown = setup.shown(two).await;
        assert_eq!(shown["name"], body["name"]);
        assert_eq!(shown["required"], true);
    }

    // But not what it is for: people get it without choosing it.
    let env = |variable: &str| json!({ "env": { "variable": variable, "value": "x" } });
    let git = |host: &str, token: &str| json!({ "git": { "host": host, "username": "u", "token": token } });
    let host = "git.example.com";
    let mut body = setup.team_body("git");
    body["required"] = true.into();
    body["value"] = git(host, "x");
    let of_git = setup.create(setup.admin, body).await;
    let (admin, manager) = (setup.admin, setup.manager);
    for (by, id, value, status) in [
        (admin, two, env("ONE_TOKEN"), StatusCode::NO_CONTENT),
        (manager, two, env("ONE_TOKEN"), StatusCode::NO_CONTENT),
        (manager, two, env("TWO_TOKEN"), StatusCode::FORBIDDEN),
        (admin, two, env("TWO_TOKEN"), StatusCode::NO_CONTENT),
        (manager, of_git, git(host, "y"), StatusCode::NO_CONTENT),
        (
            manager,
            of_git,
            git("example.org", "y"),
            StatusCode::FORBIDDEN,
        ),
    ] {
        let body = json!({ "name": format!("name of {id}"), "value": value });
        let reply = setup.put(by, id, body).await;
        assert_eq!(reply.status, status, "{value}: {}", reply.text());
    }

    setup.done().await;
}

#[tokio::test]
async fn user_secret_cannot_be_required() {
    let setup = setup().await;

    for user in [setup.admin, setup.member] {
        let mut body = own_body("own");
        body["required"] = true.into();
        let refused = setup.post(user, body).await;
        let id = setup.own(user, "own").await;
        let body = json!({ "name": "own", "required": true });
        for reply in [refused, setup.put(user, id, body).await] {
            assert_eq!(reply.status, StatusCode::BAD_REQUEST);
            assert!(message(&reply).starts_with("required "));
        }
    }
    let required = rows(&setup.pool, "secrets").await;
    assert!(required.iter().all(|r| r.contains(r#""required":false"#)));

    setup.done().await;
}

#[tokio::test]
async fn every_change_raises_the_version() {
    let setup = setup().await;
    let id = setup.global("one").await;
    let before = setup.shown(id).await;

    let reply = setup.put(setup.admin, id, json!({ "name": "two" })).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let shown = setup.shown(id).await;
    assert_eq!(
        (&shown["name"], &shown["version"]),
        (&json!("two"), &json!("2"))
    );
    assert_ne!(shown["updated_at"], before["updated_at"]);
    assert_eq!(setup.value(id).await, MARKER);

    // Also the metadata follows the value, and an identical one counts.
    let value = json!({ "env": { "variable": "OTHER", "value": "second" } });
    for version in ["3", "4"] {
        let body = json!({ "name": "two", "value": value });
        let reply = setup.put(setup.admin, id, body).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(reply.body.is_empty());
        let shown = setup.shown(id).await;
        assert_eq!(shown["version"], version);
        assert_eq!(shown["meta"], json!({ "variable": "OTHER" }));
        assert_eq!(setup.value(id).await, "second");
    }
    let entries = entries(&setup.pool).await;
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[2].detail["value_changed"], true);
    assert_eq!(entries[3].detail["value_changed"], true);

    setup.done().await;
}

#[tokio::test]
async fn changing_nothing_is_not_recorded() {
    let setup = setup().await;
    let id = setup.global("one").await;
    let before = setup.shown(id).await;

    for body in [
        json!({ "name": "one" }),
        json!({ "name": "one", "required": false, "scope": "global" }),
    ] {
        let reply = setup.put(setup.admin, id, body).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }

    assert_eq!(setup.shown(id).await, before);
    assert_eq!(count(&setup.pool, "activity").await, 1);

    setup.done().await;
}

#[tokio::test]
async fn kind_cannot_change() {
    let setup = setup().await;
    let id = setup.global("one").await;

    for (kind, value, _) in each_kind("other") {
        let body = json!({ "name": "one", "value": value });
        let reply = setup.put(setup.admin, id, body).await;
        let expected = match kind {
            "env" => StatusCode::NO_CONTENT,
            _ => StatusCode::CONFLICT,
        };
        assert_eq!(reply.status, expected, "{kind}");
        if kind != "env" {
            assert_eq!(message(&reply), "a secret's kind cannot change");
            assert_eq!(setup.value(id).await, MARKER);
        }
    }

    setup.done().await;
}

#[tokio::test]
async fn scope_cannot_change() {
    let setup = setup().await;
    let global = setup.global("one").await;
    let team = setup.team("two").await;
    let own = setup.own(setup.admin, "three").await;
    let scopes = [
        json!({ "scope": "global" }),
        json!({ "scope": "team", "team_id": setup.team }),
        json!({ "scope": "user" }),
        json!({ "scope": "team", "team_id": Uuid::new_v4() }),
        json!({ "team_id": Uuid::new_v4() }),
    ];

    for (index, id) in [global, team, own].into_iter().enumerate() {
        for (other, scope) in scopes.iter().enumerate() {
            let mut body = scope.clone();
            body["name"] = "new".into();
            let reply = setup.put(setup.admin, id, body).await;
            if index == other {
                assert_eq!(reply.status, StatusCode::NO_CONTENT);
            } else {
                assert_eq!(reply.status, StatusCode::CONFLICT, "{scope}");
                assert_eq!(message(&reply), "a secret's scope cannot change");
            }
        }
    }

    setup.done().await;
}

#[tokio::test]
async fn names_are_unique_for_each_owner() {
    let setup = setup().await;
    setup.global("same").await;
    setup.team("same").await;
    setup.own(setup.member, "same").await;
    setup.own(setup.admin, "same").await;
    let global = setup.global("other").await;
    let own = setup.own(setup.member, "other").await;

    for reply in [
        setup.post(setup.manager, setup.team_body("same")).await,
        setup.post(setup.member, own_body("same")).await,
        setup
            .put(setup.admin, global, json!({ "name": "same" }))
            .await,
        setup
            .put(
                setup.member,
                own,
                json!({ "name": "same", "value": env("a") }),
            )
            .await,
    ] {
        assert_eq!(reply.status, StatusCode::CONFLICT);
        let expected = "there is already a secret with this name";
        assert_eq!(message(&reply), expected);
    }
    assert_eq!(count(&setup.pool, "secrets").await, 6);
    assert_eq!(count(&setup.pool, "activity").await, 6);
    assert_eq!(setup.value(own).await, MARKER);

    setup.done().await;
}

#[tokio::test]
async fn bad_requests_are_refused_without_quoting_them() {
    let setup = setup().await;
    let id = setup.global("one").await;
    let git = |host: &str| json!({ "git": { "host": host, "username": "u", "token": "t" } });
    let key = |key: &str| json!({ "anthropic_api_key": { "key": key } });

    for (field, name, value) in [
        ("name", "  ", env("a")),
        ("name", "s3cret\n", env("a")),
        ("name", &"é".repeat(129), env("a")),
        ("value", "a", env("")),
        ("host", "a", git("https://s3cret.example.com")),
        ("key", "a", key("s3cret value")),
    ] {
        let body = json!({ "scope": "global", "name": name, "value": value });
        let mut change = body.clone();
        change.as_object_mut().unwrap().remove("scope");
        for reply in [
            setup.post(setup.admin, body.clone()).await,
            setup.put(setup.admin, id, change).await,
        ] {
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
            let message = message(&reply);
            assert!(message.starts_with(field), "{message}");
            assert!(!message.contains("s3cret"), "{message}");
        }
    }
    // Nobody creates a secret for somebody else, and nothing is ignored.
    let extra = |field: &str, value: Value| {
        let mut body = own_body("a");
        body[field] = value;
        body
    };
    let two = json!({ "env": { "variable": "A", "value": "a" }, "git": {} });
    let unknown = json!({ "env": { "variable": "A", "value": "a", "s3cret": 1 } });
    for body in [
        extra("user_id", json!(setup.member)),
        extra("team_id", json!(setup.team)),
        extra("scope", json!("team")),
        extra("scope", json!("s3cret")),
        extra("requird", json!(true)),
        extra("value", two),
        extra("value", unknown),
        extra("value", json!({ "s3cret": {} })),
        extra("value", Value::Null),
    ] {
        let reply = setup.post(setup.admin, body.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
        assert!(!reply.text().contains("s3cret"), "{}", reply.text());
    }
    let reply = setup
        .put(setup.admin, id, json!({ "name": "a", "s3cret": 1 }))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&setup.pool, "secrets").await, 1);
    assert_eq!(count(&setup.pool, "activity").await, 1);

    setup.done().await;
}

/// Of the variables a team's manager may set.
const ENDINGS: [&str; 7] = [
    "_TOKEN",
    "_KEY",
    "_SECRET",
    "_PASSWORD",
    "_PASSPHRASE",
    "_USERNAME",
    "_USER",
];

fn variable(name: &str, value: &str) -> Value {
    json!({ "env": { "variable": name, "value": value } })
}

#[tokio::test]
async fn reserved_variables_are_refused() {
    let setup = setup().await;
    let global = setup.global("global").await;
    let own = setup.own(setup.admin, "own").await;

    for name in [
        "PATH",
        "HOME",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "LD_AUDIT",
        "TRIPLEC_TOKEN",
        "TRIPLE_C_TOKEN",
    ] {
        for name in [name.to_owned(), name.to_lowercase()] {
            let value = variable(&name, "s3cret");
            for (scope, id) in [("global", global), ("user", own)] {
                let body = json!({ "scope": scope, "name": "a", "value": value });
                let change = json!({ "name": "a", "value": value });
                for reply in [
                    setup.post(setup.admin, body).await,
                    setup.put(setup.admin, id, change).await,
                ] {
                    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name}");
                    let message = message(&reply);
                    assert!(message.split(' ').any(|word| word == name), "{message}");
                    assert!(!message.contains("s3cret"), "{message}");
                }
            }
        }
    }
    assert_eq!(count(&setup.pool, "secrets").await, 2);

    setup.done().await;
}

#[tokio::test]
async fn a_manager_sets_only_variables_known_to_be_harmless() {
    let names = [
        "NODE_OPTIONS",
        "bash_env",
        "Https_Proxy",
        // On no list.
        "SOME_NEW_TOOL_OPTS",
        "DATABASE_URL",
        // The right ending, and still not theirs.
        "AWS_SECRET_ACCESS_KEY",
        "node_auth_token",
        "_TOKEN",
    ];
    // A site for each few: nobody may change so much in a minute.
    for names in names.chunks(5) {
        let setup = setup().await;
        let id = setup.team("plain").await;
        for name in names.iter().copied() {
            let value = variable(name, "s3cret");
            let mut body = setup.team_body(name);
            body["value"] = value.clone();
            let change = json!({ "name": "plain", "value": value });

            // To a variable of this sort.
            for reply in [
                setup.post(setup.manager, body.clone()).await,
                setup.put(setup.manager, id, change.clone()).await,
            ] {
                assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}");
                let message = message(&reply);
                let start = format!("an admin must set the variable {name}: ");
                assert!(message.starts_with(&start), "{message}");
                for ending in ENDINGS {
                    assert!(message.contains(ending), "{message}");
                }
                assert!(!message.contains("s3cret"), "{message}");
            }
            // An outsider learns nothing, and a member no more than before.
            for (user, status) in [
                (setup.outsider, StatusCode::NOT_FOUND),
                (setup.member, StatusCode::FORBIDDEN),
            ] {
                for reply in [
                    setup.post(user, body.clone()).await,
                    setup.put(user, id, change.clone()).await,
                ] {
                    assert_eq!(reply.status, status, "{name}");
                    assert!(!reply.text().contains(name), "{}", reply.text());
                }
            }
            assert_eq!(setup.value(id).await, MARKER);

            let set = setup.create(setup.admin, body).await;
            // From one: neither its value nor its variable, but all the rest.
            for value in [variable(name, "other"), env("other")] {
                let change = json!({ "name": name, "value": value });
                let reply = setup.put(setup.manager, set, change).await;
                assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}");
                assert_eq!(setup.value(set).await, "s3cret");
            }
            let renamed = json!({ "name": format!("{name}-2") });
            let reply = setup.put(setup.manager, set, renamed).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);
            let change = json!({ "name": name, "value": variable(name, "other") });
            let reply = setup.put(setup.admin, set, change).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);
            assert_eq!(setup.value(set).await, "other");
            let reply = setup.delete(setup.manager, set).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);

            // Their own reach nobody else.
            let body = json!({ "scope": "user", "name": name, "value": variable(name, "a") });
            let own = setup.create(setup.manager, body).await;
            let change = json!({ "name": name, "value": variable(name, "b") });
            let reply = setup.put(setup.manager, own, change).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);
        }

        setup.done().await;
    }
}

#[tokio::test]
async fn a_manager_sets_variables_with_the_allowed_endings() {
    let setup = setup().await;

    for ending in ENDINGS {
        for name in [
            format!("MY_APP{ending}"),
            format!("x{ending}").to_lowercase(),
        ] {
            let mut body = setup.team_body(&name);
            body["value"] = variable(&name, "one");
            let id = setup.create(setup.manager, body).await;
            let change = json!({ "name": name, "value": variable(&name, "two") });
            let reply = setup.put(setup.manager, id, change).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT, "{name}");
            assert_eq!(setup.value(id).await, "two");
        }
    }

    setup.done().await;
}

#[tokio::test]
async fn usable_secrets_say_who_set_the_value() {
    let setup = setup().await;
    let team = setup.team("team").await;
    setup.own(setup.member, "own").await;
    setup.own(setup.admin, "other").await;
    let value_set_by = async || -> Vec<(String, Option<String>)> {
        let usable = secrets::usable_by(&setup.pool, setup.member, Utc::now()).await;
        let usable = usable.unwrap().into_iter();
        usable.map(|view| (view.name, view.value_set_by)).collect()
    };
    let by = |name: &str, label: &str| (name.to_owned(), Some(format!("{label}@example.com")));

    assert_eq!(value_set_by().await, [by("own", "max"), by("team", "lea")]);
    // An admin's other changes do not hide that a manager set the value.
    for change in [
        json!({ "name": "team-2" }),
        json!({ "name": "team-2", "required": true }),
    ] {
        let reply = setup.put(setup.admin, team, change).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        let expected = [by("own", "max"), by("team-2", "lea")];
        assert_eq!(value_set_by().await, expected);
    }
    let change = json!({ "name": "team", "value": env("other") });
    setup.put(setup.admin, team, change).await;
    assert_eq!(value_set_by().await, [by("own", "max"), by("team", "root")]);

    setup.done().await;
}

#[tokio::test]
async fn names_are_trimmed() {
    let setup = setup().await;
    let id = setup.global("  deploy\u{a0}").await;
    assert_eq!(setup.shown(id).await["name"], "deploy");
    let other = setup.global("other").await;

    let body = json!({ "scope": "global", "name": "deploy ", "value": env("a") });
    for reply in [
        setup.post(setup.admin, body).await,
        setup
            .put(setup.admin, other, json!({ "name": " deploy" }))
            .await,
    ] {
        assert_eq!(reply.status, StatusCode::CONFLICT);
    }
    // The same name, so nothing to record.
    let reply = setup
        .put(setup.admin, id, json!({ "name": " deploy " }))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(count(&setup.pool, "activity").await, 2);
    // The limit is on what is kept.
    setup.global(&format!(" {} ", "a".repeat(100))).await;

    setup.done().await;
}

/// The database's own time.
async fn clock(pool: &PgPool) -> DateTime<Utc> {
    sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_time_of_a_change_is_when_it_was_made() {
    let setup = setup().await;
    let id = setup.own(setup.member, "one").await;

    for (method, path) in [
        (Method::POST, "/api/secrets".to_owned()),
        (Method::PUT, format!("/api/secrets/{id}")),
    ] {
        // Its transaction starts, and then has to wait for the user's row.
        let client = setup.client(setup.member).await;
        let mut hold = setup.pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM users FOR UPDATE")
            .execute(&mut *hold)
            .await
            .unwrap();
        let holder = process_id(&mut hold).await;
        let body = match method == Method::POST {
            true => own_body("two"),
            false => json!({ "name": "three" }),
        };
        let change = tokio::spawn(async move { client.send(method, &path, Some(body)).await });
        wait_for_blocked(&setup.pool, holder, 1).await;
        let released = clock(&setup.pool).await;
        hold.commit().await.unwrap();
        assert!(change.await.unwrap().status.is_success());

        let latest: DateTime<Utc> = sqlx::query_scalar("SELECT max(updated_at) FROM secrets")
            .fetch_one(&setup.pool)
            .await
            .unwrap();
        assert!(latest > released, "{latest} {released}");
    }

    setup.done().await;
}

#[tokio::test]
async fn a_deadlock_asks_to_try_again() {
    let setup = setup().await;
    let one = setup.global("one").await;
    let two = setup.global("two").await;
    // Stops the change once it has its row.
    sqlx::raw_sql(
        "CREATE FUNCTION stop() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN PERFORM pg_advisory_xact_lock(1); RETURN NEW; END $$;
         CREATE TRIGGER stop BEFORE UPDATE ON secrets
             FOR EACH ROW WHEN (NEW.name = 'two') EXECUTE FUNCTION stop()",
    )
    .execute(&setup.pool)
    .await
    .unwrap();
    let mut gate = setup.pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(1)")
        .execute(&mut *gate)
        .await
        .unwrap();
    let keeper = process_id(&mut gate).await;

    // Never looks for a deadlock itself, so that only the change can notice.
    let mut hold = setup.pool.begin().await.unwrap();
    sqlx::query("SET LOCAL deadlock_timeout = '1h'")
        .execute(&mut *hold)
        .await
        .unwrap();
    sqlx::query("UPDATE secrets SET name = 'free' WHERE id = $1")
        .bind(two)
        .execute(&mut *hold)
        .await
        .unwrap();

    let client = setup.client(setup.admin).await;
    let change = tokio::spawn(async move {
        let path = format!("/api/secrets/{one}");
        let body = json!({ "name": "two" });
        client.send(Method::PUT, &path, Some(body)).await
    });
    wait_for_blocked(&setup.pool, keeper, 1).await;
    let held = tokio::spawn(async move {
        sqlx::query("SELECT 1 FROM secrets WHERE id = $1 FOR UPDATE")
            .bind(one)
            .execute(&mut *hold)
            .await
            .unwrap();
        hold.rollback().await.unwrap();
    });
    wait_for_blocked(&setup.pool, keeper, 2).await;

    // Now the change goes on, to hear whether the name is free: each waits for
    // the other.
    gate.commit().await.unwrap();
    held.await.unwrap();

    let reply = change.await.unwrap();
    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let expected = "another change got in the way; try again";
    assert_eq!(message(&reply), expected);
    assert_eq!(count(&setup.pool, "activity").await, 2);

    setup.done().await;
}

#[tokio::test]
async fn changes_to_shared_secrets_are_recorded_with_name_and_scope() {
    let setup = setup().await;
    let id = setup.team("one").await;
    let change = json!({ "name": "two", "value": variable("OTHER_TOKEN", "other") });
    setup.put(setup.manager, id, change).await;
    setup.delete(setup.admin, id).await;
    let global = setup.global("three").await;
    let change = json!({ "name": "three", "required": true });
    setup.put(setup.admin, global, change).await;

    let recorded = entries(&setup.pool).await;
    let recorded: Vec<_> = recorded
        .iter()
        .map(|entry| {
            assert_eq!(entry.target_kind.as_deref(), Some("secret"));
            assert_eq!(entry.result, "ok");
            (
                entry.actor_id.unwrap(),
                entry.action.as_str(),
                entry.target_id.unwrap(),
                entry.target_label.as_deref().unwrap(),
                entry.detail.clone(),
            )
        })
        .collect();
    let of_team = |name, variable| {
        json!({
            "scope": "team", "team_id": setup.team, "kind": "env",
            "name": name, "required": false, "visible": false,
            "meta": { "variable": variable },
        })
    };
    let of_all = |required| {
        json!({
            "scope": "global", "team_id": null, "kind": "env",
            "name": "three", "required": required, "visible": false,
            "meta": { "variable": "APP_TOKEN" },
        })
    };
    let changed = |old, new, value| json!({ "old": old, "new": new, "value_changed": value });
    let expected = [
        (
            setup.manager,
            "create_secret",
            id,
            "one",
            of_team("one", "APP_TOKEN"),
        ),
        (
            setup.manager,
            "update_secret",
            id,
            "two",
            changed(
                of_team("one", "APP_TOKEN"),
                of_team("two", "OTHER_TOKEN"),
                true,
            ),
        ),
        (
            setup.admin,
            "delete_secret",
            id,
            "two",
            of_team("two", "OTHER_TOKEN"),
        ),
        (setup.admin, "create_secret", global, "three", of_all(false)),
        (
            setup.admin,
            "update_secret",
            global,
            "three",
            changed(of_all(false), of_all(true), false),
        ),
    ];
    assert_eq!(recorded, expected);

    setup.done().await;
}

#[tokio::test]
async fn an_entry_about_a_users_own_secret_says_only_its_kind() {
    let setup = setup().await;
    let value =
        |host: &str| json!({ "git": { "host": host, "username": "private-bot", "token": "t" } });
    let body = json!({
        "scope": "user", "name": "private-one", "value": value("private.example.com"),
    });
    let id = setup.create(setup.member, body).await;
    for body in [
        json!({ "name": "private-two" }),
        json!({ "name": "private-two", "value": value("private-2.example.com") }),
    ] {
        let reply = setup.put(setup.member, id, body).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    setup.delete(setup.member, id).await;

    let entries = entries(&setup.pool).await;
    let actions: Vec<_> = entries.iter().map(|entry| entry.action.as_str()).collect();
    let expected = [
        "create_secret",
        "update_secret",
        "update_secret",
        "delete_secret",
    ];
    assert_eq!(actions, expected);
    for entry in entries {
        assert_eq!(entry.actor_id, Some(setup.member));
        assert_eq!(entry.target_kind.as_deref(), Some("secret"));
        assert_eq!(entry.target_id, Some(id));
        assert_eq!(entry.target_label.as_deref(), Some("a user's own secret"));
        assert_eq!(entry.detail, json!({ "kind": "git" }));
    }
    let shown = setup.client(setup.admin).await.get("/api/activity").await;
    assert!(!shown.text().contains("private"), "{}", shown.text());

    setup.done().await;
}

#[tokio::test]
async fn a_change_that_cannot_be_recorded_is_not_made() {
    let setup = setup().await;
    let id = setup.global("one").await;
    let before = setup.shown(id).await;
    sqlx::query("ALTER TABLE activity ADD CONSTRAINT full_up CHECK (id < 0) NOT VALID")
        .execute(&setup.pool)
        .await
        .unwrap();

    let change = json!({ "name": "two", "value": env("other") });
    for reply in [
        setup.post(setup.member, own_body("own")).await,
        setup.put(setup.admin, id, change).await,
        setup.delete(setup.admin, id).await,
    ] {
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    assert_eq!(count(&setup.pool, "secrets").await, 1);
    assert_eq!(setup.shown(id).await, before);
    assert_eq!(setup.value(id).await, MARKER);

    setup.done().await;
}

#[tokio::test]
async fn simultaneous_changes_each_raise_the_version() {
    let setup = setup().await;
    let id = setup.global("one").await;
    let other = add_user(&setup.pool, "other", true, &[]).await;
    // Holds both back at the secret's row.
    let mut hold = setup.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM secrets WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;

    let mut changes = Vec::new();
    for (index, user) in [setup.admin, other].into_iter().enumerate() {
        let client = setup.client(user).await;
        let body =
            json!({ "name": format!("name-{index}"), "value": env(&format!("value-{index}")) });
        let path = format!("/api/secrets/{id}");
        changes.push(tokio::spawn(async move {
            client.send(Method::PUT, &path, Some(body)).await.status
        }));
        wait_for_blocked(&setup.pool, holder, index as i64 + 1).await;
    }
    hold.commit().await.unwrap();

    for change in changes {
        assert_eq!(change.await.unwrap(), StatusCode::NO_CONTENT);
    }
    assert_eq!(setup.shown(id).await["version"], "3");
    // In turn: the later one saw what the first had made of it.
    let entries = entries(&setup.pool).await;
    let [_, first, last] = &entries[..] else {
        panic!("{entries:?}")
    };
    assert_eq!(first.detail["old"]["name"], "one");
    assert_eq!(last.detail["old"], first.detail["new"]);
    let name = last.detail["new"]["name"].as_str().unwrap();
    assert_eq!(setup.shown(id).await["name"], name);
    assert_eq!(setup.value(id).await, name.replace("name", "value"));

    setup.done().await;
}

/// Two creations that arrive together must not both take the last place.
#[tokio::test]
async fn there_is_a_most_that_each_place_can_hold() {
    let setup = setup().await;
    let second_admin = add_user(&setup.pool, "other", true, &[]).await;
    let team = Some(setup.team);
    let own = Some(setup.member);

    for (scope, team_id, user_id, by, max, message) in [
        (
            "global",
            None,
            None,
            [setup.admin, second_admin],
            500,
            "there are already 500 global secrets, the most there can be; delete one first",
        ),
        (
            "team",
            team,
            None,
            [setup.admin, setup.manager],
            500,
            "the team already has 500 secrets, the most there can be; delete one first",
        ),
        (
            "user",
            None,
            own,
            [setup.member, setup.member],
            200,
            "you already have 200 secrets of your own, the most there can be; delete one first",
        ),
    ] {
        let add = "INSERT INTO secrets (id, scope, team_id, user_id, kind, name, sealed)
             SELECT gen_random_uuid(), $1, $2, $3, 'env', n, '\\x01' FROM unnest($4::text[]) n";
        let names = |names: Vec<String>| {
            let query = sqlx::query(add).bind(scope).bind(team_id).bind(user_id);
            query.bind(names)
        };
        // One place is left.
        let filling = (1..max).map(|n| format!("filler-{n}")).collect();
        names(filling).execute(&setup.pool).await.unwrap();
        // Holds the first back at its name, after it has counted.
        let mut hold = setup.pool.begin().await.unwrap();
        names(vec!["new-0".into()])
            .execute(&mut *hold)
            .await
            .unwrap();
        let holder = process_id(&mut hold).await;
        let body = |index| {
            json!({
                "scope": scope, "team_id": team_id, "name": format!("new-{index}"),
                "value": env(MARKER),
            })
        };

        let mut creations = Vec::new();
        for (index, user) in by.into_iter().enumerate() {
            let (client, body) = (setup.client(user).await, body(index));
            creations.push(tokio::spawn(async move {
                client.send(Method::POST, "/api/secrets", Some(body)).await
            }));
            wait_for_blocked(&setup.pool, holder, index as i64 + 1).await;
        }
        hold.rollback().await.unwrap();

        let [first, second] = &mut creations[..] else {
            unreachable!()
        };
        let reply = first.await.unwrap();
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        let id: Uuid = reply.json()["id"].as_str().unwrap().parse().unwrap();
        let reply = second.await.unwrap();
        assert_eq!(reply.status, StatusCode::CONFLICT, "{scope}");
        assert_eq!(self::message(&reply), message);
        // A full place can still be changed, and has room after a deletion.
        let renamed = setup.put(by[0], id, json!({ "name": "renamed" })).await;
        assert_eq!(renamed.status, StatusCode::NO_CONTENT, "{scope}");
        let deleted = setup.delete(by[0], id).await;
        assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{scope}");
        let reply = setup.post(by[1], body(1)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    // Others have places of their own.
    setup.own(setup.outsider, "one").await;

    setup.done().await;
}

/// A deletion of the team must wait for a secret being added to it, and then
/// find it. The team is locked before the secret.
#[tokio::test]
async fn a_change_holds_the_team() {
    let setup = setup().await;
    let id = setup.team("one").await;
    let mut hold = setup.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM secrets WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let holder = process_id(&mut hold).await;
    let manager = setup.client(setup.manager).await;
    let change = tokio::spawn(async move {
        let path = format!("/api/secrets/{id}");
        let body = json!({ "name": "two" });
        manager.send(Method::PUT, &path, Some(body)).await.status
    });
    wait_for_blocked(&setup.pool, holder, 1).await;

    let taken: Result<_, sqlx::Error> =
        sqlx::query("SELECT 1 FROM teams WHERE id = $1 FOR UPDATE NOWAIT")
            .bind(setup.team)
            .execute(&setup.pool)
            .await;
    assert!(taken.is_err(), "the team is not locked");
    hold.commit().await.unwrap();
    assert_eq!(change.await.unwrap(), StatusCode::NO_CONTENT);

    setup.done().await;
}

#[tokio::test]
async fn stale_sign_in_hides_shared_but_not_own_secrets() {
    let setup = setup().await;
    setup.global("global").await;
    setup.team("team").await;
    setup.own(setup.member, "own").await;
    let signed_in: DateTime<Utc> =
        sqlx::query_scalar("SELECT last_sign_in FROM users WHERE id = $1")
            .bind(setup.member)
            .fetch_one(&setup.pool)
            .await
            .unwrap();
    let week = TimeDelta::days(7);

    for (since, sees_all) in [
        (TimeDelta::zero(), true),
        (week - TimeDelta::hours(1), true),
        (week - TimeDelta::microseconds(1), true),
        (week, false),
        (week + TimeDelta::minutes(1), false),
    ] {
        let usable = setup.usable(setup.member, signed_in + since).await;
        let expected: &[&str] = match sees_all {
            true => &["global", "own", "team"],
            false => &["own"],
        };
        assert_eq!(usable, expected, "{since}");
    }

    setup.done().await;
}

#[tokio::test]
async fn blocked_user_gets_no_shared_secrets() {
    let setup = setup().await;
    setup.global("global").await;
    setup.team("team").await;
    setup.own(setup.member, "own").await;

    set(&setup.pool, "blocked = true", setup.member).await;

    assert_eq!(setup.usable(setup.member, Utc::now()).await, ["own"]);

    setup.done().await;
}

#[tokio::test]
async fn leaving_the_group_hides_team_secrets() {
    let setup = setup().await;
    setup.global("global").await;
    setup.team("team").await;
    let client = setup.client(setup.member).await;
    let usable = setup.usable(setup.member, Utc::now()).await;
    assert_eq!(usable, ["global", "team"]);

    set(&setup.pool, "groups = '{ops,Dev}'", setup.member).await;

    let usable = setup.usable(setup.member, Utc::now()).await;
    assert_eq!(usable, ["global"]);
    // Also in the session from before.
    let list = client.get("/api/secrets").await.json();
    assert_eq!(list.as_array().unwrap().len(), 1);

    setup.done().await;
}

#[tokio::test]
async fn manager_who_is_not_a_member_cannot_use_them() {
    let setup = setup().await;
    setup.global("global").await;
    let team = setup.team("team").await;
    setup.own(setup.member, "own").await;

    // Nor can an admin.
    for user in [setup.manager, setup.admin] {
        assert_eq!(setup.usable(user, Utc::now()).await, ["global"]);
    }
    set(&setup.pool, "groups = '{leads,dev}'", setup.manager).await;
    let usable = secrets::usable_by(&setup.pool, setup.manager, Utc::now())
        .await
        .unwrap();
    let [global, of_team] = &usable[..] else {
        panic!("{usable:?}")
    };
    assert_eq!(global.scope, Scope::Global);
    assert!(!global.can_manage);
    assert_eq!((of_team.id, of_team.scope), (team, Scope::Team(setup.team)));
    assert!(of_team.can_manage);
    let nobody = setup.usable(Uuid::new_v4(), Utc::now()).await;
    assert_eq!(nobody, [""; 0]);

    setup.done().await;
}

#[tokio::test]
async fn a_value_needs_its_row() {
    let setup = setup().await;
    let id = Uuid::new_v4();
    let value = SecretValue::AnthropicApiKey {
        key: "k".to_owned().into(),
    };
    let mut tx = setup.pool.begin().await.unwrap();

    assert!(setup.state.secrets.put(&mut tx, id, &value).await.is_err());
    drop(tx);
    let error = setup.state.secrets.get(id).await.unwrap_err();
    assert!(error.to_string().contains(&id.to_string()));

    setup.done().await;
}

/// It is read and sent in parts, which must not show.
#[tokio::test]
async fn a_long_list_is_whole_and_in_order() {
    let setup = setup().await;
    assert_eq!(setup.list(setup.admin).await, json!([]));
    setup.global("name 0").await;
    // Around once and twice what is read at once. Each odd one has the name of
    // the one before, and is the team's.
    for count in [99, 100, 101, 199, 200, 201, 250] {
        sqlx::query(
            "INSERT INTO secrets (id, scope, team_id, kind, name, meta, sealed)
             SELECT gen_random_uuid(), CASE n % 2 WHEN 0 THEN 'global' ELSE 'team' END,
                 CASE n % 2 WHEN 1 THEN $1 END, s.kind, 'name ' || n / 2, s.meta, s.sealed
             FROM (SELECT * FROM secrets WHERE name = 'name 0' AND scope = 'global') s,
                 generate_series((SELECT count(*) FROM secrets), $2 - 1) n",
        )
        .bind(setup.team)
        .bind(count)
        .execute(&setup.pool)
        .await
        .unwrap();
        let expected: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM secrets ORDER BY name, id")
            .fetch_all(&setup.pool)
            .await
            .unwrap();
        let list = setup.list(setup.admin).await;
        let list = list.as_array().unwrap().iter();
        let list: Vec<Uuid> = list
            .map(|item| item["id"].as_str().unwrap().parse().unwrap())
            .collect();
        assert_eq!(list.len() as i64, count);
        assert_eq!(list, expected);
    }
    setup.done().await;
}

/// Nobody can have the service hold all that they may see.
#[tokio::test]
async fn a_list_is_read_as_the_client_takes_it() {
    use axum::body::Body;
    use axum::http::{header, Request};
    use common::COOKIE;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let setup = setup().await;
    let first = setup.global("name 0").await;
    sqlx::query(
        "INSERT INTO secrets (id, scope, kind, name, meta, sealed)
         SELECT gen_random_uuid(), 'global', kind, 'name ' || n, meta, sealed
         FROM secrets, generate_series(1, 999) n WHERE id = $1",
    )
    .bind(first)
    .execute(&setup.pool)
    .await
    .unwrap();
    let token = setup.client(setup.admin).await.token.unwrap();
    let request = Request::get("/api/secrets")
        .header(header::COOKIE, format!("{COOKIE}={token}"))
        .body(Body::empty());
    let answer = setup.router.clone().oneshot(request.unwrap()).await;
    let mut body = answer.unwrap().into_body();
    let part = body.frame().await.unwrap().unwrap().into_data().unwrap();
    sqlx::query("DELETE FROM secrets")
        .execute(&setup.pool)
        .await
        .unwrap();
    let rest = body.collect().await.unwrap().to_bytes();
    assert!(part.len() < 100 * 1024, "{}", part.len());
    assert_eq!(rest, "]");
    setup.done().await;
}

/// If the rest cannot be read, nobody may take what came for all there is.
#[tokio::test]
async fn a_list_that_breaks_off_is_no_answer() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    let setup = setup().await;
    let first = setup.global(&"n".repeat(60)).await;
    // More than waits in all buffers for a client that does not read.
    sqlx::query(
        "INSERT INTO secrets (id, scope, kind, name, meta, sealed)
         SELECT gen_random_uuid(), 'global', kind, name || n, meta, sealed
         FROM secrets, generate_series(1, 9999) n WHERE id = $1",
    )
    .bind(first)
    .execute(&setup.pool)
    .await
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let minute = std::time::Duration::from_secs(60);
    let server = tokio::spawn(triple_c_web::serve::serve(
        listener,
        setup.router.clone(),
        std::future::pending(),
        std::future::ready(()),
        minute,
        minute,
    ));
    let token = setup.client(setup.admin).await.token.unwrap();
    let ask = async || {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET /api/secrets HTTP/1.1\r\nHost: x\r\nCookie: {}={token}\r\nConnection: close\r\n\r\n",
            common::COOKIE
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        // The answer has begun.
        stream.read_u8().await.unwrap();
        stream
    };
    let rest = async |mut stream: TcpStream| {
        let mut rest = Vec::new();
        let read = tokio::time::timeout(minute, stream.read_to_end(&mut rest));
        let _ = read.await.expect("it goes on");
        String::from_utf8(rest).unwrap()
    };
    // The last chunk says that the answer is whole.
    const LAST: &str = "\r\n0\r\n\r\n";
    let whole = rest(ask().await).await;
    assert!(whole.ends_with(&format!("]{LAST}")));

    let half = ask().await;
    sqlx::query("ALTER TABLE secrets RENAME TO gone")
        .execute(&setup.pool)
        .await
        .unwrap();
    let half = rest(half).await;

    assert!(half.starts_with("TTP/1.1 200"), "it had not begun");
    assert!(half.len() < whole.len());
    assert!(!half.ends_with(LAST), "it seems whole");
    server.abort();
    setup.done().await;
}

const SEEN: &str = "seen-7d1f";

fn visible(scope: &str, team: Option<Uuid>, name: &str) -> Value {
    json!({
        "scope": scope, "team_id": team, "name": name, "value": env(SEEN), "visible": true,
    })
}

/// Whoever may use a secret can read it on their systems anyhow. Nobody else gets a
/// value, whatever else they may do with the secret.
#[tokio::test]
async fn a_visible_value_is_shown_to_whoever_may_use_it() {
    let setup = setup().await;
    let created = [
        (setup.member, visible("user", None, "own")),
        (
            setup.manager,
            visible("team", Some(setup.team), "of the team"),
        ),
        (setup.admin, visible("global", None, "of all")),
    ];
    for (by, body) in created {
        let reply = setup.post(by, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        assert_eq!(reply.json()["visible"], true);
        assert!(!reply.text().contains(SEEN), "{}", reply.text());
    }
    setup.own(setup.member, "hidden").await;
    // The names in their list: with a value, and without.
    let seen = async |user| {
        let list = setup.list(user).await;
        let list = list.as_array().unwrap().clone();
        let (with, without): (Vec<Value>, Vec<Value>) =
            list.into_iter().partition(|one| one.get("value").is_some());
        for one in &with {
            assert_eq!(
                (&one["value"], &one["can_use"]),
                (&json!(SEEN), &json!(true))
            );
        }
        let names = |list: Vec<Value>| -> Vec<String> {
            let names = list.iter().map(|one| one["name"].as_str().unwrap().into());
            names.collect()
        };
        (names(with), names(without))
    };
    let lists = |with: &[&str], without: &[&str]| {
        let owned = |names: &[&str]| -> Vec<String> { names.iter().map(|&n| n.into()).collect() };
        (owned(with), owned(without))
    };

    let of_the_member = lists(&["of all", "of the team", "own"], &["hidden"]);
    assert_eq!(seen(setup.member).await, of_the_member);
    // They manage it, and are not in the team.
    let of_managers = lists(&["of all"], &["of the team"]);
    assert_eq!(seen(setup.manager).await, of_managers);
    assert_eq!(seen(setup.admin).await, of_managers);
    assert_eq!(seen(setup.outsider).await, lists(&["of all"], &[]));

    // Whoever may have left the team since does not get it either.
    set(
        &setup.pool,
        "last_sign_in = now() - interval '7 days'",
        setup.member,
    )
    .await;
    let late = lists(&["own"], &["hidden", "of all", "of the team"]);
    assert_eq!(seen(setup.member).await, late);
    set(
        &setup.pool,
        "last_sign_in = now(), groups = '{}'",
        setup.member,
    )
    .await;
    assert_eq!(
        seen(setup.member).await,
        lists(&["of all", "own"], &["hidden"])
    );

    let logged = rows(&setup.pool, "activity").await;
    assert!(logged.iter().all(|row| !row.contains(SEEN)), "{logged:?}");
    let hex: String = SEEN.bytes().map(|b| format!("{b:02x}")).collect();
    let stored = rows(&setup.pool, "secrets").await;
    assert!(stored
        .iter()
        .all(|row| !row.contains(SEEN) && !row.contains(&hex)));

    setup.done().await;
}

#[tokio::test]
async fn a_hidden_value_becomes_visible_only_when_it_is_entered_again() {
    let setup = setup().await;
    let id = setup.own(setup.member, "one").await;
    let put = async |body: Value| {
        let reply = setup.put(setup.member, id, body).await;
        let error = match reply.body.is_empty() {
            true => String::new(),
            false => message(&reply),
        };
        assert!(!error.contains(MARKER) && !error.contains(SEEN), "{error}");
        (reply.status, error)
    };
    let shown = async || {
        let list = setup.list(setup.member).await;
        (list[0]["visible"].clone(), list[0].get("value").cloned())
    };

    let (status, error) = put(json!({ "name": "one", "visible": true })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error.contains("entered again"), "{error}");
    assert_eq!(shown().await, (json!(false), None));
    // Whoever only gives a new value does not make it visible.
    let (status, _) = put(json!({ "name": "one", "value": env(MARKER) })).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(shown().await, (json!(false), None));

    let body = json!({ "name": "one", "visible": true, "value": env(SEEN) });
    assert_eq!(put(body).await.0, StatusCode::NO_CONTENT);
    assert_eq!(shown().await, (json!(true), Some(json!(SEEN))));
    // It stays so, with another name and with another value.
    for body in [
        json!({ "name": "two" }),
        json!({ "name": "two", "visible": true }),
        json!({ "name": "two", "value": env("other") }),
    ] {
        assert_eq!(put(body).await.0, StatusCode::NO_CONTENT);
        assert_eq!(shown().await.0, true);
    }
    assert_eq!(shown().await.1, Some(json!("other")));

    // To hide it no value is needed. The way back needs one.
    let hide = json!({ "name": "two", "visible": false });
    assert_eq!(put(hide).await.0, StatusCode::NO_CONTENT);
    assert_eq!(shown().await, (json!(false), None));
    assert_eq!(setup.value(id).await, "other");
    let (status, _) = put(json!({ "name": "two", "visible": true })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    setup.done().await;
}

#[tokio::test]
async fn only_a_short_value_of_a_variable_can_be_visible() {
    let setup = setup().await;
    for (kind, value, _) in each_kind(MARKER) {
        let body = json!({ "scope": "user", "name": kind, "value": value, "visible": true });
        let reply = setup.post(setup.member, body).await;
        if kind == "env" {
            assert_eq!(reply.status, StatusCode::CREATED);
            continue;
        }
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{kind}");
        assert!(message(&reply).contains("variable"), "{}", message(&reply));
        let body = json!({ "scope": "user", "name": kind, "value": value });
        let id = setup.create(setup.member, body).await;
        let body = json!({ "name": kind, "value": value, "visible": true });
        let reply = setup.put(setup.member, id, body).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{kind}");
    }
    let of_size = |size: usize, visible| {
        let value = env(&"x".repeat(size));
        json!({ "scope": "user", "name": format!("{size}"), "value": value, "visible": visible })
    };
    let reply = setup.post(setup.member, of_size(4096, true)).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let reply = setup.post(setup.member, of_size(4097, true)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(message(&reply).contains("4 KiB"), "{}", message(&reply));
    let id = setup.create(setup.member, of_size(4097, false)).await;
    let mut body = of_size(4097, true);
    body.as_object_mut().unwrap().remove("scope");
    let reply = setup.put(setup.member, id, body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

    setup.done().await;
}

/// Between the look at the list and that at the value somebody may hide it, and enter
/// one that is not for this answer.
#[tokio::test]
async fn a_value_is_opened_only_as_it_was_seen_in_the_list() {
    let setup = setup().await;
    let body = visible("user", None, "one");
    let id = setup.create(setup.member, body).await;
    let store = &setup.state.secrets;
    let opened = async |version| store.visible(id, version).await.unwrap().is_some();
    assert!(opened(1).await);
    let hide = json!({ "name": "one", "visible": false, "value": env(MARKER) });
    let reply = setup.put(setup.member, id, hide).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert!(!opened(1).await && !opened(2).await);
    let show = json!({ "name": "one", "visible": true, "value": env(SEEN) });
    let reply = setup.put(setup.member, id, show.clone()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert!(!opened(2).await && opened(3).await);

    // The same through the list: only the first look says that it is visible.
    let hide = json!({ "name": "one", "visible": false, "value": env(MARKER) });
    let reply = setup.put(setup.member, id, hide).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    for statement in [
        "CREATE SEQUENCE looks",
        "ALTER TABLE secrets RENAME TO real_secrets",
        "CREATE VIEW secrets AS
         SELECT id, scope, user_id, team_id, kind, name, meta, sealed, version, required,
             on_all_systems, set_by_admin, value_set_by, updated_at,
             nextval('looks') = 1 OR visible AS visible
         FROM real_secrets",
    ] {
        sqlx::query(statement).execute(&setup.pool).await.unwrap();
    }
    let list = setup.list(setup.member).await;
    assert_eq!(list[0]["visible"], true, "the first look is not the list's");
    assert_eq!(list[0].get("value"), Some(&Value::Null));
    for statement in [
        "DROP VIEW secrets",
        "ALTER TABLE real_secrets RENAME TO secrets",
    ] {
        sqlx::query(statement).execute(&setup.pool).await.unwrap();
    }
    setup.put(setup.member, id, show).await;

    // One that cannot be opened is no reason to show no list.
    sqlx::query("UPDATE secrets SET sealed = 'x' WHERE id = $1")
        .bind(id)
        .execute(&setup.pool)
        .await
        .unwrap();
    let list = setup.list(setup.member).await;
    assert_eq!(list[0]["visible"], true);
    assert_eq!(list[0].get("value"), Some(&Value::Null));

    setup.done().await;
}

/// Only small parts of it are in memory at a time, also with values.
#[tokio::test]
async fn a_list_with_long_values_is_whole() {
    let setup = setup().await;
    // JSON makes six bytes of each of these.
    let value = "\u{1}".repeat(4096);
    for n in 0..30 {
        let mut body = visible("user", None, &format!("{n:02}"));
        body["value"] = env(&value);
        // Not by way of the limit on changes.
        let router = router(common::state(setup.pool.clone()));
        let client = Client::signed_in(&router, &setup.pool, setup.member).await;
        let reply = client.send(Method::POST, "/api/secrets", Some(body)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    let list = setup.list(setup.member).await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 30);
    for (n, one) in list.iter().enumerate() {
        assert_eq!(one["name"], format!("{n:02}"));
        assert_eq!(one["value"], value);
    }
    setup.done().await;
}

#[tokio::test]
async fn only_ones_own_can_be_on_all_systems_and_no_two_that_clash() {
    let setup = setup().await;
    let body = |name: &str, variable: &str| {
        json!({
            "scope": "user", "name": name, "on_all_systems": true,
            "value": self::variable(variable, "x"),
        })
    };
    for scope in ["global", "team"] {
        let team = (scope == "team").then_some(setup.team);
        let mut shared = visible(scope, team, "shared");
        let id = setup.create(setup.admin, shared.clone()).await;
        shared["name"] = "other".into();
        shared["on_all_systems"] = true.into();
        let refused = [
            setup.post(setup.admin, shared).await,
            setup
                .put(
                    setup.admin,
                    id,
                    json!({ "name": "shared", "on_all_systems": true }),
                )
                .await,
        ];
        for reply in refused {
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
        }
    }
    let one = setup.create(setup.member, body("one", "SAME")).await;
    let shown = async |id: Uuid| {
        let list = setup.list(setup.member).await;
        let mut list = list.as_array().unwrap().iter();
        list.find(|one| one["id"] == json!(id)).unwrap().clone()
    };
    assert_eq!(shown(one).await["on_all_systems"], true);

    // A system would get only one of the two, on whichever way they come to clash.
    let reply = setup.post(setup.member, body("two", "same")).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let why = message(&reply);
    assert!(
        why.contains("\"one\" and \"two\"") && why.contains("SAME"),
        "{why}"
    );
    let mut two = body("two", "same");
    two["on_all_systems"] = false.into();
    let two = setup.create(setup.member, two).await;
    let on_all = json!({ "name": "two", "on_all_systems": true });
    let reply = setup.put(setup.member, two, on_all.clone()).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(shown(two).await["on_all_systems"], false);
    let three = setup.create(setup.member, body("three", "OTHER")).await;
    let change = json!({ "name": "three", "value": variable("Same", "x") });
    let reply = setup.put(setup.member, three, change).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    // Somebody else's are in nobody's way.
    setup.create(setup.admin, body("one", "SAME")).await;
    // Said or not, it stays as it is until it is changed.
    let reply = setup
        .put(setup.member, one, json!({ "name": "one!" }))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(shown(one).await["on_all_systems"], true);
    let off = json!({ "name": "one!", "on_all_systems": false });
    let reply = setup.put(setup.member, one, off).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let reply = setup.put(setup.member, two, on_all).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);

    setup.done().await;
}

impl Setup {
    /// Adds several variables at once.
    async fn several(&self, user: Uuid, mut more: Value, variables: &[(&str, &str)]) -> Reply {
        let each = variables.iter();
        let each = each.map(|(name, value)| json!({ "variable": name, "value": value }));
        more["variables"] = each.collect();
        let client = self.client(user).await;
        client
            .send(Method::POST, "/api/secrets/several", Some(more))
            .await
    }
}

#[tokio::test]
async fn several_variables_are_added_at_once() {
    let setup = setup().await;
    let own = json!({ "scope": "user" });
    let reply = setup
        .several(setup.member, own, &[("ONE", MARKER), ("Two", MARKER)])
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    assert!(!reply.text().contains(MARKER));
    let made = reply.json();
    assert_eq!(made.as_array().unwrap().len(), 2);
    let list = setup.list(setup.member).await;
    for (index, name) in ["ONE", "Two"].into_iter().enumerate() {
        assert_eq!(list[index]["name"], name);
        assert_eq!(list[index]["id"], made[index]["id"]);
        assert_eq!(list[index]["meta"], json!({ "variable": name }));
        assert_eq!(list[index]["visible"], false);
        assert_eq!(list[index]["on_all_systems"], false);
        let id = made[index]["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(setup.value(id).await, MARKER);
    }
    let own = json!({ "scope": "user", "visible": true, "on_all_systems": true });
    let reply = setup.several(setup.member, own, &[("THREE", SEEN)]).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    assert!(!reply.text().contains(SEEN));
    let list = setup.list(setup.member).await;
    assert_eq!(list[1]["name"], "THREE");
    assert_eq!(
        (&list[1]["value"], &list[1]["on_all_systems"]),
        (&json!(SEEN), &json!(true))
    );

    let team = json!({ "scope": "team", "team_id": setup.team });
    let reply = setup
        .several(setup.manager, team, &[("A_TOKEN", MARKER)])
        .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    let id = reply.json()[0]["id"].clone();

    // One entry for all of them. What people call their own is not in it.
    let entries = entries(&setup.pool).await;
    let details: Vec<_> = entries
        .iter()
        .map(|entry| {
            assert_eq!(entry.action, "create_secrets");
            assert_eq!(entry.target_kind.as_deref(), Some("secret"));
            assert_eq!(entry.target_id, None);
            (entry.target_label.as_deref().unwrap(), entry.detail.clone())
        })
        .collect();
    let of_team = json!({
        "scope": "team", "team_id": setup.team, "kind": "env", "required": false,
        "visible": false, "secrets": [{ "id": id, "name": "A_TOKEN" }],
    });
    let expected = [
        ("a user's own secrets", json!({ "kind": "env", "count": 2 })),
        ("a user's own secrets", json!({ "kind": "env", "count": 1 })),
        ("1 shared variable", of_team),
    ];
    assert_eq!(details, expected);

    setup.done().await;
}

/// Or somebody would have to find out which of them are there.
#[tokio::test]
async fn of_several_all_are_added_or_none() {
    let setup = setup().await;
    setup.own(setup.member, "TAKEN").await;
    let before = count(&setup.pool, "activity").await;
    let own = json!({ "scope": "user" });
    let on_all = json!({ "scope": "user", "on_all_systems": true });
    let seen = json!({ "scope": "user", "visible": true });
    let team = json!({ "scope": "team", "team_id": setup.team });
    let global = json!({ "scope": "global" });
    let mut required = own.clone();
    required["required"] = true.into();
    let mut on_teams = team.clone();
    on_teams["on_all_systems"] = true.into();
    let long = "x".repeat(4097);
    let good = ("MY_KEY", MARKER);
    let (bad, conflict) = (StatusCode::BAD_REQUEST, StatusCode::CONFLICT);
    for (by, more, variables, status, reason) in [
        (
            setup.member,
            &own,
            vec![good, ("PATH", MARKER)],
            bad,
            "number 2: variable PATH is reserved",
        ),
        (
            setup.member,
            &own,
            vec![good, ("NOT GOOD", MARKER)],
            bad,
            "number 2: variable must be",
        ),
        (
            setup.member,
            &own,
            vec![good, ("EMPTY", "")],
            bad,
            "number 2: value must be",
        ),
        (
            setup.member,
            &own,
            vec![good, ("my_key", "x")],
            bad,
            "number 2: the variable MY_KEY is there twice",
        ),
        (setup.member, &own, vec![], bad, "at least one"),
        (
            setup.member,
            &own,
            vec![good, ("TAKEN", MARKER)],
            conflict,
            "\"TAKEN\"",
        ),
        (
            setup.member,
            &seen,
            vec![good, ("LONG", &long)],
            bad,
            "number 2: a value that can be seen",
        ),
        (setup.member, &required, vec![good], bad, "required"),
        (setup.member, &team, vec![good], StatusCode::FORBIDDEN, ""),
        (setup.outsider, &team, vec![good], StatusCode::NOT_FOUND, ""),
        (
            setup.manager,
            &global,
            vec![good],
            StatusCode::FORBIDDEN,
            "",
        ),
        (
            setup.manager,
            &team,
            vec![good, ("NODE_OPTIONS", "x")],
            StatusCode::FORBIDDEN,
            "must set the variable NODE_OPTIONS:",
        ),
        // All of them, or it would take one try for each.
        (
            setup.manager,
            &team,
            vec![
                ("NODE_OPTIONS", "x"),
                good,
                ("aws_key", "x"),
                ("DB_URL", "x"),
            ],
            StatusCode::FORBIDDEN,
            "must set the variables NODE_OPTIONS, aws_key, DB_URL:",
        ),
        // Nothing follows it, so it may be the end of a value, and is not named.
        (
            setup.member,
            &own,
            vec![good, ("TRIPLEC_PIECE", "")],
            bad,
            "number 2: value must be",
        ),
        (setup.manager, &on_teams, vec![good], bad, "on all systems"),
    ] {
        let reply = setup.several(by, more.clone(), &variables).await;
        let what = format!("{more} {reason}: {}", reply.text());
        assert_eq!(reply.status, status, "{what}");
        assert!(message(&reply).contains(reason), "{what}");
        assert!(!reply.text().contains(MARKER), "{what}");
        assert!(!reply.text().contains("PIECE"), "{what}");
    }
    // One that clashes with what is on all systems already.
    let reply = setup
        .several(setup.member, on_all.clone(), &[("ONE", "x")])
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let list = setup.list(setup.member).await;
    let renamed = json!({ "name": "free" });
    let one = list[0]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(list[0]["name"], "ONE");
    setup.put(setup.member, one, renamed).await;
    let reply = setup
        .several(setup.member, on_all, &[good, ("ONE", "x")])
        .await;
    assert_eq!(reply.status, conflict, "{}", reply.text());

    assert_eq!(count(&setup.pool, "secrets").await, 2);
    assert_eq!(count(&setup.pool, "activity").await, before + 2);

    setup.done().await;
}

#[tokio::test]
async fn a_secret_can_be_called_like_the_longest_variable() {
    let setup = setup().await;
    let (one, other) = ("A".repeat(128), "B".repeat(128));
    let own = json!({ "scope": "user" });
    let reply = setup.several(setup.member, own, &[(&one, "x")]).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    let client = setup.client(setup.member).await;
    let value = json!({ "env": { "variable": other, "value": "x" } });
    let new = json!({ "scope": "user", "name": other, "value": value });
    let reply = client.send(Method::POST, "/api/secrets", Some(new)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    for secret in setup.list(setup.member).await.as_array().unwrap() {
        let path = format!("/api/secrets/{}", secret["id"].as_str().unwrap());
        let mut change = json!({ "name": secret["name"], "on_all_systems": true });
        let reply = client.send(Method::PUT, &path, Some(change.clone())).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        change["name"] = "C".repeat(129).into();
        let reply = client.send(Method::PUT, &path, Some(change)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }

    setup.done().await;
}

#[tokio::test]
async fn several_find_no_room_in_the_middle() {
    let setup = setup().await;
    sqlx::query(
        "INSERT INTO secrets (id, scope, user_id, kind, name, sealed)
         SELECT gen_random_uuid(), 'user', $1, 'env', 'filler ' || n, 'x'
         FROM generate_series(1, 198) n",
    )
    .bind(setup.member)
    .execute(&setup.pool)
    .await
    .unwrap();
    let own = json!({ "scope": "user" });
    let three = [("A", "1"), ("B", "2"), ("C", "3")];
    let reply = setup.several(setup.member, own.clone(), &three).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let expected =
        "of the 200 secrets of your own that there can be, 198 are there already: there \
                    is no room for 3 more";
    assert_eq!(message(&reply), expected);
    assert_eq!(count(&setup.pool, "secrets").await, 198);
    let reply = setup.several(setup.member, own.clone(), &three[..2]).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());

    // As many as fit at once, and one more.
    let names: Vec<String> = (0..201).map(|n| format!("N{n}")).collect();
    let many: Vec<(&str, &str)> = names.iter().map(|name| (&**name, "x")).collect();
    let reply = setup.several(setup.outsider, own.clone(), &many).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(message(&reply).contains("200"), "{}", message(&reply));
    let reply = setup.several(setup.outsider, own, &many[..200]).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());

    setup.done().await;
}
