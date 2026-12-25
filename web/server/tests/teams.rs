//! Teams: who sees one, who manages one, and what an admin does with them.

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{TimeDelta, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use triple_c_web::auth::{session, Principal};
use triple_c_web::error::ApiError;
use triple_c_web::routes::router;
use triple_c_web::teams::{self, Team};
use uuid::Uuid;

mod common;

use common::sign_in::{count, entries};
use common::{add_user, process_id, wait_for_blocked, Client, Reply};

/// The service with an admin signed in.
struct Setup {
    pool: PgPool,
    router: Router,
    admin: Client,
    admin_id: Uuid,
}

async fn setup() -> Setup {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let admin_id = add_user(&pool, "root", true, &["admins"]).await;
    let admin = Client::signed_in(&router, &pool, admin_id).await;
    Setup {
        pool,
        router,
        admin,
        admin_id,
    }
}

impl Setup {
    /// A new user in `groups`, and their ID.
    async fn member(&self, name: &str, groups: &[&str]) -> Uuid {
        add_user(&self.pool, name, false, groups).await
    }

    async fn client(&self, id: Uuid) -> Client {
        Client::signed_in(&self.router, &self.pool, id).await
    }

    /// `id` as a handler would get them.
    async fn current(&self, id: Uuid) -> Principal {
        let token = session::create(&self.pool, id, Utc::now()).await.unwrap();
        let user = session::lookup(&self.pool, &token, TimeDelta::hours(24), Utc::now()).await;
        user.unwrap().unwrap().into()
    }

    /// In a transaction of its own, which ends with the answer.
    async fn require_manager(&self, user: &Principal, id: Uuid) -> Result<Team, ApiError> {
        let mut tx = self.pool.begin().await.unwrap();
        teams::require_manager(&mut tx, user, id).await
    }

    async fn create(&self, body: Value) -> Reply {
        self.admin
            .send(Method::POST, "/api/teams", Some(body))
            .await
    }

    /// Creates a team and returns its ID.
    async fn team(&self, name: &str, group: &str, manager: Option<&str>) -> Uuid {
        let body = json!({ "name": name, "oidc_group": group, "manager_group": manager });
        let reply = self.create(body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        reply.json()["id"].as_str().unwrap().parse().unwrap()
    }

    async fn update(&self, id: impl std::fmt::Display, body: Value) -> Reply {
        let path = format!("/api/teams/{id}");
        self.admin.send(Method::PUT, &path, Some(body)).await
    }

    async fn delete(&self, id: impl std::fmt::Display) -> Reply {
        let path = format!("/api/teams/{id}");
        self.admin.send(Method::DELETE, &path, None).await
    }
}

async fn add_secret(executor: impl sqlx::PgExecutor<'_>, team: Uuid, name: &str) {
    sqlx::query(
        "INSERT INTO secrets (id, scope, team_id, kind, name, sealed)
         VALUES ($1, 'team', $2, 'env', $3, '\\x01')",
    )
    .bind(Uuid::new_v4())
    .bind(team)
    .bind(name)
    .execute(executor)
    .await
    .unwrap();
}

#[tokio::test]
async fn member_sees_only_their_teams() {
    let setup = setup().await;
    let ops = setup.team("Ops", "ops", None).await;
    let dev = setup.team("Dev", "dev", Some("dev-leads")).await;
    let ann = setup.member("ann", &["ops", "other"]).await;
    // Matching is exact: these are none of the groups.
    let eve = setup.member("eve", &["Ops", "dev ", "de"]).await;

    let reply = setup.client(ann).await.get("/api/teams").await;

    // The provider's group names are not for members.
    assert_eq!(reply.status, StatusCode::OK);
    let expected = json!([{ "id": ops, "name": "Ops", "can_manage": false }]);
    assert_eq!(reply.json(), expected);
    let reply = setup.client(eve).await.get("/api/teams").await;
    assert_eq!(reply.json(), json!([]));
    let reply = setup.admin.get("/api/teams").await;
    let version = |n: usize| reply.json()[n]["version"].clone();
    let expected = json!([
        { "id": dev, "name": "Dev", "can_manage": true,
          "oidc_group": "dev", "manager_group": "dev-leads", "version": version(0) },
        { "id": ops, "name": "Ops", "can_manage": true,
          "oidc_group": "ops", "manager_group": null, "version": version(1) },
    ]);
    assert_eq!(reply.json(), expected);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn manager_flag_follows_manager_group() {
    let setup = setup().await;
    let dev = setup.team("Dev", "dev", Some("leads")).await;
    let ops = setup.team("Ops", "ops", Some("ops")).await;
    // Of the first a manager only, of the second a member and so a manager.
    let lea = setup.member("lea", &["leads", "ops"]).await;
    let max = setup.member("max", &["dev"]).await;

    let lea = setup.current(lea).await;
    let max = setup.current(max).await;
    let flags = |views: Vec<teams::TeamView>| -> Vec<(Uuid, bool)> {
        views
            .into_iter()
            .map(|view| (view.team.id, view.can_manage))
            .collect()
    };

    let seen = teams::for_user(&setup.pool, &lea).await.unwrap();
    assert_eq!(flags(seen), [(dev, true), (ops, true)]);
    let seen = teams::for_user(&setup.pool, &max).await.unwrap();
    assert_eq!(flags(seen), [(dev, false)]);
    for id in [dev, ops] {
        let team = setup.require_manager(&lea, id).await;
        assert_eq!(team.unwrap().id, id);
    }

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn without_manager_group_only_admins_manage() {
    let setup = setup().await;
    let ops = setup.team("Ops", "ops", None).await;
    let ann = setup.member("ann", &["ops"]).await;
    let ann = setup.current(ann).await;
    let admin = setup.current(setup.admin_id).await;

    let refused = setup.require_manager(&ann, ops).await;

    assert!(matches!(refused, Err(ApiError::Forbidden)), "{refused:?}");
    let team = setup.require_manager(&admin, ops).await.unwrap();
    let expected = Team {
        id: ops,
        name: "Ops".into(),
        oidc_group: "ops".into(),
        manager_group: None,
    };
    assert_eq!(team, expected);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn outsider_gets_404_member_gets_403() {
    let setup = setup().await;
    let dev = setup.team("Dev", "dev", Some("leads")).await;
    let member = setup.member("max", &["dev"]).await;
    let outsider = setup.member("eve", &["ops", "Dev", "Leads"]).await;
    let member = setup.current(member).await;
    let outsider = setup.current(outsider).await;
    let admin = setup.current(setup.admin_id).await;

    let found = setup.require_manager(&member, dev).await;
    assert!(matches!(found, Err(ApiError::Forbidden)), "{found:?}");
    let found = setup.require_manager(&outsider, dev).await;
    assert!(matches!(found, Err(ApiError::NotFound)), "{found:?}");
    for user in [&member, &admin] {
        let found = setup.require_manager(user, Uuid::new_v4()).await;
        assert!(matches!(found, Err(ApiError::NotFound)), "{found:?}");
    }

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn a_team_in_use_by_a_change_stays_until_it_ends() {
    let setup = setup().await;
    let dev = setup.team("Dev", "dev", Some("leads")).await;
    let lea = setup.member("lea", &["leads"]).await;
    let lea = setup.current(lea).await;
    let mut tx = setup.pool.begin().await.unwrap();
    teams::require_manager(&mut tx, &lea, dev).await.unwrap();
    let holder = process_id(&mut tx).await;
    let admin = Client::signed_in(&setup.router, &setup.pool, setup.admin_id).await;

    let update = tokio::spawn(async move {
        let body = json!({ "name": "Dev", "oidc_group": "dev" });
        let path = format!("/api/teams/{dev}");
        admin.send(Method::PUT, &path, Some(body)).await.status
    });
    wait_for_blocked(&setup.pool, holder, 1).await;
    tx.commit().await.unwrap();

    assert_eq!(update.await.unwrap(), StatusCode::NO_CONTENT);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn only_admins_change_teams() {
    let setup = setup().await;
    let dev = setup.team("Dev", "dev", Some("leads")).await;
    let lea = setup.member("lea", &["dev", "leads"]).await;
    let lea = setup.client(lea).await;
    let body = json!({ "name": "Mine", "oidc_group": "mine" });

    for (method, path) in [
        (Method::POST, "/api/teams".to_owned()),
        (Method::PUT, format!("/api/teams/{dev}")),
        (Method::DELETE, format!("/api/teams/{dev}")),
    ] {
        let reply = lea.send(method, &path, Some(body.clone())).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(count(&setup.pool, "teams").await, 1);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn every_change_is_recorded_with_old_and_new_values() {
    let setup = setup().await;

    let reply = setup
        .create(json!({ "name": "Dev", "oidc_group": "dev", "manager_group": "leads" }))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let id: Uuid = reply.json()["id"].as_str().unwrap().parse().unwrap();
    let expected = json!({
        "id": id, "name": "Dev", "can_manage": true,
        "oidc_group": "dev", "manager_group": "leads", "version": reply.json()["version"],
    });
    assert_eq!(reply.json(), expected);

    let renamed = json!({ "name": "Developers", "oidc_group": "dev-2" });
    let reply = setup.update(id, renamed.clone()).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let listed = setup.admin.get("/api/teams").await.json();
    let expected = json!([{
        "id": id, "name": "Developers", "can_manage": true,
        "oidc_group": "dev-2", "manager_group": null, "version": listed[0]["version"],
    }]);
    assert_eq!(listed, expected);
    // Nothing differs, so nothing is recorded.
    let reply = setup.update(id, renamed).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);

    let reply = setup.delete(id).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(count(&setup.pool, "teams").await, 0);

    let first = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": "leads" });
    let second = json!({ "name": "Developers", "oidc_group": "dev-2", "manager_group": null });
    let recorded = entries(&setup.pool).await;
    let recorded: Vec<_> = recorded
        .iter()
        .map(|entry| {
            assert_eq!(entry.actor_id, Some(setup.admin_id));
            assert_eq!(entry.target_kind.as_deref(), Some("team"));
            assert_eq!(entry.target_id, Some(id));
            assert_eq!(entry.result, "ok");
            (
                entry.action.as_str(),
                entry.target_label.as_deref().unwrap(),
                entry.detail.clone(),
            )
        })
        .collect();
    let expected = [
        ("create_team", "Dev", first.clone()),
        (
            "update_team",
            "Developers",
            json!({ "old": first, "new": second.clone() }),
        ),
        ("delete_team", "Developers", second),
    ];
    assert_eq!(recorded, expected);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn a_team_that_is_not_there_is_404() {
    let setup = setup().await;
    let body = json!({ "name": "Dev", "oidc_group": "dev" });

    for id in [Uuid::new_v4().to_string(), "x".into()] {
        let reply = setup.update(&id, body.clone()).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{id}");
        let reply = setup.delete(&id).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{id}");
    }
    assert_eq!(count(&setup.pool, "activity").await, 0);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn deleting_a_team_with_secrets_is_refused() {
    let setup = setup().await;
    let dev = setup.team("Dev", "dev", None).await;

    for (name, message) in [
        ("one", "this team still has 1 secret"),
        ("two", "this team still has 2 secrets"),
    ] {
        add_secret(&setup.pool, dev, name).await;

        let reply = setup.delete(dev).await;

        assert_eq!(reply.status, StatusCode::CONFLICT);
        assert_eq!(reply.json(), json!({ "error": message }));
    }
    assert_eq!(count(&setup.pool, "teams").await, 1);
    assert_eq!(count(&setup.pool, "secrets").await, 2);
    // The creation alone.
    assert_eq!(count(&setup.pool, "activity").await, 1);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn a_secret_added_during_a_deletion_is_counted() {
    let setup = setup().await;
    let dev = setup.team("Dev", "dev", None).await;
    let mut tx = setup.pool.begin().await.unwrap();
    add_secret(&mut *tx, dev, "late").await;
    let holder = process_id(&mut tx).await;
    let admin = Client::signed_in(&setup.router, &setup.pool, setup.admin_id).await;

    let delete = tokio::spawn(async move {
        let path = format!("/api/teams/{dev}");
        admin.send(Method::DELETE, &path, None).await
    });
    wait_for_blocked(&setup.pool, holder, 1).await;
    tx.commit().await.unwrap();
    let reply = delete.await.unwrap();

    assert_eq!(reply.status, StatusCode::CONFLICT, "{}", reply.text());
    let expected = json!({ "error": "this team still has 1 secret" });
    assert_eq!(reply.json(), expected);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn duplicate_group_is_refused() {
    let setup = setup().await;
    setup.team("Dev", "dev", Some("leads")).await;
    let ops = setup.team("Ops", "ops", Some("leads")).await;
    let name = "there is already a team with this name";
    let group = "there is already a team with this OIDC group";

    for (body, message) in [
        (json!({ "name": "Dev", "oidc_group": "new" }), name),
        (json!({ "name": "New", "oidc_group": "dev" }), group),
    ] {
        for reply in [
            setup.create(body.clone()).await,
            setup.update(ops, body.clone()).await,
        ] {
            assert_eq!(reply.status, StatusCode::CONFLICT, "{body}");
            assert_eq!(reply.json(), json!({ "error": message }), "{body}");
        }
    }
    assert_eq!(count(&setup.pool, "teams").await, 2);
    assert_eq!(count(&setup.pool, "activity").await, 2);

    common::drop_test_db(setup.pool).await;
}

/// Somebody who gets no answer can ask again and makes no second one.
#[tokio::test]
async fn a_team_is_made_once_with_its_id() {
    let setup = setup().await;
    let id = Uuid::new_v4();
    let body = |name: &str| json!({ "id": id, "name": name, "oidc_group": name });
    let made = setup.create(body("dev")).await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    assert_eq!(made.json()["id"], json!(id));

    let taken = json!({ "error": "a team with this id was already made" });
    for name in ["dev", "ops"] {
        let again = setup.create(body(name)).await;
        assert_eq!(again.status, StatusCode::CONFLICT, "{name}");
        assert_eq!(again.json(), taken, "{name}");
    }
    let other = setup.team("other", "other", None).await;
    let reply = setup.update(other, body("ops")).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    assert_eq!(count(&setup.pool, "teams").await, 2);
    assert_eq!(count(&setup.pool, "activity").await, 2);

    common::drop_test_db(setup.pool).await;
}

#[tokio::test]
async fn names_and_groups_are_checked() {
    let setup = setup().await;
    let long_name = "é".repeat(100);
    let long_group = "é".repeat(256);
    let dev = setup.team(&long_name, &long_group, Some("a")).await;
    // Any other character will do. Only the name is trimmed: groups are
    // matched as they are.
    let other = setup
        .team(" Dev & Ops ", " CN=a b,OU=c/d ", Some(&long_group))
        .await;
    let listed = setup.admin.get("/api/teams").await.json();
    assert_eq!(listed[0]["name"], "Dev & Ops");
    assert_eq!(listed[0]["oidc_group"], " CN=a b,OU=c/d ");
    let same_name = json!({ "name": "Dev & Ops ", "oidc_group": "new" });
    for reply in [
        setup.create(same_name.clone()).await,
        setup.update(dev, same_name.clone()).await,
    ] {
        assert_eq!(reply.status, StatusCode::CONFLICT);
    }
    let unchanged = json!({
        "name": "Dev & Ops  ", "oidc_group": " CN=a b,OU=c/d ", "manager_group": long_group,
    });
    let reply = setup.update(other, unchanged).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);

    let valid = json!({ "name": "n", "oidc_group": "g", "manager_group": "m" });
    for (field, limit) in [("name", 100), ("oidc_group", 256), ("manager_group", 256)] {
        for bad in ["", "  ", "a\nb", "a\0", "\u{7f}", &"é".repeat(limit + 1)] {
            let mut body = valid.clone();
            body[field] = bad.into();
            for reply in [
                setup.create(body.clone()).await,
                setup.update(dev, body.clone()).await,
            ] {
                assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}: {bad:?}");
                let message = reply.json()["error"].as_str().unwrap().to_owned();
                assert!(message.starts_with(field), "{field}: {message}");
            }
        }
    }
    for body in [
        json!({ "name": "n" }),
        json!({ "oidc_group": "g" }),
        // Misspelled: taking it would remove the team's managers.
        json!({ "name": "n", "oidc_group": "g", "manager_groups": "m" }),
    ] {
        for reply in [
            setup.create(body.clone()).await,
            setup.update(dev, body.clone()).await,
        ] {
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
        }
    }
    assert_eq!(count(&setup.pool, "teams").await, 2);
    assert_eq!(count(&setup.pool, "activity").await, 2);

    common::drop_test_db(setup.pool).await;
}
