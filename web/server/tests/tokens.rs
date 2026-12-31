//! API tokens: what each may do and no more, how they end, and what is said of
//! them.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::routing::{on, post};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::Notify;
use triple_c_web::auth::{authorize_change_in_area, Access, Area, Principal};
use triple_c_web::routes::{router, router_from, table, Route, NO_BODY};
use triple_c_web::serve::Peer;
use triple_c_web::users;
use uuid::Uuid;

mod common;

use common::machine::soon;
use common::sign_in::count;
use common::{
    add_user, process_id, send, wait_for_blocked, Client, Reply, ALL_AREAS, COOKIE, ORIGIN,
};

/// Every route that a token may use, by the area that lets it in. Said here once
/// more: whoever adds a route to an area has to mean it.
const OF_AREAS: [(&str, &[&str]); 8] = [
    (
        "teams",
        &[
            "GET /api/teams",
            "POST /api/teams",
            "PUT /api/teams/{id}",
            "DELETE /api/teams/{id}",
        ],
    ),
    (
        "limits",
        &[
            "GET /api/limits",
            "PUT /api/limits",
            "PUT /api/limits/groups",
            "DELETE /api/limits/groups",
            "GET /api/users/{id}/limits",
            "PUT /api/users/{id}/limits",
            "DELETE /api/users/{id}/limits",
        ],
    ),
    (
        "backends",
        &[
            "GET /api/backends",
            "POST /api/backends",
            "PUT /api/backends/{id}",
            "DELETE /api/backends/{id}",
        ],
    ),
    (
        "backend_rules",
        &[
            "GET /api/backend-rules",
            "PUT /api/backend-rules",
            "DELETE /api/backend-rules",
        ],
    ),
    (
        "secrets",
        &[
            "GET /api/secrets",
            "POST /api/secrets",
            "POST /api/secrets/several",
            "PUT /api/secrets/{id}",
            "DELETE /api/secrets/{id}",
        ],
    ),
    (
        "platforms",
        &[
            "GET /api/platforms",
            "POST /api/platforms",
            "PUT /api/platforms/{id}",
            "DELETE /api/platforms/{id}",
            "POST /api/platforms/{id}/check",
            "POST /api/platforms/{id}/sizes",
            "GET /api/sizes",
            "DELETE /api/sizes/{id}",
        ],
    ),
    (
        "users",
        &[
            "GET /api/users",
            "POST /api/users/{id}/end-sessions",
            "PUT /api/users/{id}/blocked",
        ],
    ),
    ("activity", &["GET /api/activity"]),
];

/// Whether a token with these areas may do this.
fn may(areas: &[(&str, bool)], route: &str) -> bool {
    route == "GET /api/token"
        || areas.iter().any(|(area, change)| {
            let (_, routes) = OF_AREAS.iter().find(|(name, _)| name == area).unwrap();
            routes.contains(&route) && (*change || route.starts_with("GET "))
        })
}

fn assert_not_in_area(reply: &Reply, what: &str) {
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{what}");
    assert_eq!(reply.json()["code"], "not_in_area", "{what}");
}

fn id_of(reply: &Reply) -> Uuid {
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    reply.json()["id"].as_str().unwrap().parse().unwrap()
}

/// The paths of those that have credentials of their own.
const OF_OTHERS: [&str; 13] = [
    "/connect",
    "/mcp",
    "/aws-credentials",
    "/api/move",
    "/api/move/finish",
    "/api/move/system",
    "/api/move/plan",
    "/api/move/look",
    "/api/move/bundles/{bundle}",
    "/api/move/bundles/{bundle}/{offset}",
    "/api/move/bundles/{bundle}/unpack",
    "/api/move/place",
    "/api/move/items",
];

#[tokio::test]
async fn a_token_gets_to_the_routes_of_its_areas_and_no_other() {
    let pool = common::test_db().await;
    let root = add_user(&pool, "root", true, &["admins"]).await;
    let mut routes = table();
    let named: Vec<String> = routes
        .iter()
        .map(|route| format!("{} {}", route.method, route.path))
        .collect();
    for (area, listed) in OF_AREAS {
        for route in listed {
            assert!(named.iter().any(|name| name == route), "{area}: {route}");
        }
    }
    let mut paths: Vec<&str> = routes.iter().map(|route| route.path).collect();
    paths.sort_unstable();
    paths.dedup();
    for route in &mut routes {
        // Only what is done before the handler is of interest.
        let method = route.method.clone().try_into().unwrap();
        route.handler = on(method, || async { StatusCode::OK });
    }
    let router = router_from(common::state(pool.clone()), routes);
    let mut kinds: Vec<Vec<(&str, bool)>> = Vec::new();
    for (area, _) in OF_AREAS {
        kinds.push(vec![(area, false)]);
        if area != "activity" {
            kinds.push(vec![(area, true)]);
        }
    }
    // One area does not spill over to another.
    kinds.push(vec![("limits", true), ("teams", false)]);
    let (mut let_in, mut kept_out) = (0, 0);

    for areas in kinds {
        let (_, program) = Client::program(&router, &pool, root, &areas).await;
        for path in &paths {
            for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
                let what = format!("{areas:?}: {method} {path}");
                let url = path
                    .replace("{id}", &Uuid::new_v4().to_string())
                    .replace("{terminal}", &Uuid::new_v4().to_string());
                let method = Method::from_bytes(method.as_bytes()).unwrap();
                let reply = program.send(method.clone(), &url, None).await;
                let meant = match method {
                    Method::HEAD => "GET",
                    _ => method.as_str(),
                };
                let route = format!("{meant} {path}");
                if !named.contains(&route) {
                    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED, "{what}");
                } else if OF_OTHERS.contains(path) {
                    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{what}");
                } else if may(&areas, &route) {
                    assert_eq!(reply.status, StatusCode::OK, "{what}");
                    let_in += 1;
                } else if meant != method.as_str() {
                    // An answer to HEAD has no body to say why.
                    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{what}");
                } else {
                    assert_not_in_area(&reply, &what);
                    kept_out += 1;
                }
            }
        }
    }
    assert!(let_in > 60 && kept_out > 900, "{let_in}, {kept_out}");

    // No WebSocket, wherever it is asked for.
    let (_, program) = Client::program(&router, &pool, root, &ALL_AREAS).await;
    for path in ["/api/systems/a/terminals/b/attach", "/api/teams"] {
        for upgrade in ["websocket", "h2c, WebSocket"] {
            let request = program
                .request(Method::GET, path)
                .header(header::CONNECTION, "upgrade")
                .header(header::UPGRADE, upgrade)
                .header(header::ORIGIN, ORIGIN);
            let reply = send(&router, request.body(Body::empty()).unwrap()).await;
            assert_not_in_area(&reply, path);
        }
    }
    let nowhere = program.get("/api/nowhere").await;
    assert_eq!(nowhere.status, StatusCode::NOT_FOUND);

    common::drop_test_db(pool).await;
}

struct Setup {
    pool: PgPool,
    router: Router,
    root: Uuid,
    admin: Client,
}

impl Setup {
    async fn new() -> Setup {
        let pool = common::test_db().await;
        let router = router(common::state(pool.clone()));
        let root = add_user(&pool, "root", true, &["admins", "dev"]).await;
        Setup {
            admin: Client::signed_in(&router, &pool, root).await,
            router,
            root,
            pool,
        }
    }

    /// A program with a token that `root` made.
    async fn program(&self, areas: &[(&str, bool)]) -> Client {
        Client::program(&self.router, &self.pool, self.root, areas)
            .await
            .1
    }

    async fn sql(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn team(&self) -> Uuid {
        let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": "leads" });
        id_of(
            &self
                .admin
                .send(Method::POST, "/api/teams", Some(team))
                .await,
        )
    }

    async fn last_entry(&self) -> Value {
        let entries = triple_c_web::activity::list(&self.pool, None, 1).await;
        json!(entries.unwrap()[0])
    }

    async fn finish(self) {
        common::drop_test_db(self.pool).await;
    }
}

fn wanted() -> Value {
    let areas =
        json!([{ "area": "teams", "change": true }, { "area": "activity", "change": false }]);
    json!({ "name": "terraform", "areas": areas, "days": 90 })
}

#[tokio::test]
async fn an_admin_makes_a_token_whose_value_is_shown_once_and_revokes_it() {
    let setup = Setup::new().await;
    let before = Utc::now();

    let made = setup
        .admin
        .send(Method::POST, "/api/tokens", Some(wanted()))
        .await;

    let id = id_of(&made);
    let made = made.json();
    let value = made["token"].as_str().unwrap().to_owned();
    assert!(value.starts_with("tcwt_") && value.len() == 5 + 43);
    let ends_at: DateTime<Utc> = made["ends_at"].as_str().unwrap().parse().unwrap();
    let lasts = ends_at - before - TimeDelta::days(90);
    assert!(lasts.abs() < TimeDelta::minutes(1), "{lasts}");
    let entry = setup.last_entry().await;
    assert_eq!(entry["action"], "create_token");
    assert_eq!(entry["actor_id"], json!(setup.root));
    assert_eq!(entry["actor_kind"], Value::Null);
    assert_eq!(entry["target_kind"], "token");
    assert_eq!(entry["target_id"], json!(id));
    assert_eq!(entry["target_label"], "terraform");
    let detail = json!({ "areas": wanted()["areas"], "ends_at": made["ends_at"] });
    assert_eq!(entry["detail"], detail);

    // Only the hash is stored, and the value is nowhere else.
    let listed = setup.admin.get("/api/tokens").await;
    let expected = json!([{
        "id": id, "name": "terraform", "areas": wanted()["areas"],
        "made_by": { "id": setup.root, "label": "root@example.com" },
        "created_at": listed.json()[0]["created_at"], "ends_at": made["ends_at"],
        "last_used_at": null, "last_used_from": null, "works": true,
        "works_until": listed.json()[0]["works_until"],
    }]);
    assert_eq!(listed.json(), expected);
    let hash: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM api_tokens")
        .fetch_one(&setup.pool)
        .await
        .unwrap();
    assert_eq!(hash, Sha256::digest(value.as_bytes()).to_vec());
    for table in ["api_tokens", "activity"] {
        let rows = format!("SELECT string_agg(t::text, ' ') FROM {table} t");
        let rows: String = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
            .fetch_one(&setup.pool)
            .await
            .unwrap();
        assert!(!rows.contains(&value[5..]), "{table}");
    }

    let mut program = Client::anonymous(&setup.router);
    program.api_token = Some(value);
    let shown = program.get("/api/token").await;
    let expected = json!({
        "name": "terraform", "areas": wanted()["areas"], "ends_at": made["ends_at"],
        "works_until": listed.json()[0]["works_until"],
    });
    assert_eq!((shown.status, shown.json()), (StatusCode::OK, expected));

    let path = format!("/api/tokens/{id}");
    let revoked = setup.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    let entry = setup.last_entry().await;
    assert_eq!(entry["action"], "revoke_token");
    assert_eq!(entry["target_label"], "terraform");
    let refused = program.get("/api/token").await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(setup.admin.get("/api/tokens").await.json(), json!([]));
    let again = setup.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    assert_eq!(count(&setup.pool, "activity").await, 2);

    setup.finish().await;
}

/// A browser sends a request again by itself when its answer is lost.
#[tokio::test]
async fn the_same_attempt_makes_one_token() {
    let setup = Setup::new().await;
    let id = Uuid::new_v4();
    let mut body = wanted();
    body["id"] = json!(id);
    let make = || {
        let admin = &setup.admin;
        admin.send(Method::POST, "/api/tokens", Some(body.clone()))
    };

    let (a, b, c) = tokio::join!(make(), make(), make());

    let mut statuses = [&a, &b, &c].map(|reply| reply.status.as_u16());
    statuses.sort();
    assert_eq!(statuses, [201, 409, 409]);
    for reply in [&a, &b, &c] {
        match reply.status {
            StatusCode::CREATED => assert_eq!(id_of(reply), id),
            _ => assert!(reply.text().contains("already made"), "{}", reply.text()),
        }
    }
    let reply = make().await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(!reply.text().contains("tcwt_"));
    assert_eq!(count(&setup.pool, "api_tokens").await, 1);
    assert_eq!(count(&setup.pool, "activity").await, 1);
    // Another attempt, and one of a program that gives none.
    body["id"] = json!(Uuid::new_v4());
    let post = |body: Value| setup.admin.send(Method::POST, "/api/tokens", Some(body));
    id_of(&post(body).await);
    id_of(&post(wanted()).await);
    assert_eq!(count(&setup.pool, "api_tokens").await, 3);
    setup.finish().await;
}

#[tokio::test]
async fn a_token_that_makes_no_sense_is_not_made() {
    let setup = Setup::new().await;
    let grant = |area: &str, change: bool| json!({ "area": area, "change": change });
    for (field, value) in [
        ("name", json!("")),
        ("name", json!("a\nb")),
        ("name", json!("a".repeat(101))),
        ("days", json!(0)),
        ("days", json!(-1)),
        ("days", json!(366)),
        ("days", json!(i64::MAX)),
        ("days", json!(null)),
        ("areas", json!([])),
        ("areas", json!([grant("tokens", true)])),
        ("areas", json!([grant("activity", true)])),
        (
            "areas",
            json!([grant("teams", false), grant("teams", true)]),
        ),
        ("areas", json!([{ "area": "teams" }])),
        (
            "areas",
            json!([{ "area": "teams", "change": true, "x": 1 }]),
        ),
        ("more", json!(1)),
        ("id", json!("1")),
    ] {
        let mut body = wanted();
        body[field] = value.clone();
        let reply = setup
            .admin
            .send(Method::POST, "/api/tokens", Some(body))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field}: {value}");
    }
    assert_eq!(count(&setup.pool, "api_tokens").await, 0);
    for days in [1, 365] {
        let mut body = wanted();
        body["days"] = days.into();
        id_of(
            &setup
                .admin
                .send(Method::POST, "/api/tokens", Some(body))
                .await,
        );
    }
    setup.finish().await;
}

#[tokio::test]
async fn a_token_that_is_over_is_refused_like_one_that_never_was() {
    let setup = Setup::new().await;
    let mut unknown = Client::anonymous(&setup.router);
    unknown.api_token = Some(format!("tcwt_{}", "a".repeat(43)));
    let expected = unknown.get("/api/teams").await;
    assert_eq!(expected.status, StatusCode::UNAUTHORIZED);

    for (over, again) in [
        (
            "UPDATE users SET blocked = true",
            "UPDATE users SET blocked = false",
        ),
        (
            "UPDATE users SET is_admin = false",
            "UPDATE users SET is_admin = true",
        ),
        (
            "UPDATE api_tokens SET ends_at = now()",
            "UPDATE api_tokens SET ends_at = now() + interval '1 day'",
        ),
        (
            "UPDATE users SET last_sign_in = now() - interval '30 days'",
            "UPDATE users SET last_sign_in = now() - interval '30 days' + interval '1 minute'",
        ),
        ("DELETE FROM api_tokens", ""),
    ] {
        let program = setup.program(&[("teams", true)]).await;
        assert_eq!(program.get("/api/teams").await.status, StatusCode::OK);
        setup.sql(over).await;
        for path in ["/api/teams", "/api/token", "/api/users", "/"] {
            let reply = program.get(path).await;
            assert_eq!(reply.status, expected.status, "{over}: {path}");
            assert_eq!(reply.body, expected.body, "{over}: {path}");
        }
        if !again.is_empty() {
            let root = add_user(&setup.pool, &Uuid::new_v4().to_string(), true, &[]).await;
            let other = Client::signed_in(&setup.router, &setup.pool, root).await;
            let listed = other.get("/api/tokens").await.json();
            assert!(listed
                .as_array()
                .unwrap()
                .iter()
                .all(|t| t["works"] == false));
            setup.sql(again).await;
            assert_eq!(program.get("/api/teams").await.status, StatusCode::OK);
        }
    }
    setup.finish().await;
}

#[tokio::test]
async fn a_session_and_a_token_together_are_refused_whichever_is_good() {
    let setup = Setup::new().await;
    let good_token = setup.program(&[("teams", true)]).await.api_token.unwrap();
    let good_session = setup.admin.token.clone().unwrap();
    let team = json!({ "name": "Dev", "oidc_group": "dev" }).to_string();

    for authorization in [
        &*format!("Bearer {good_token}"),
        "Bearer x",
        "Basic eDp5",
        "",
    ] {
        for cookies in [
            vec![format!("{COOKIE}={good_session}")],
            vec![format!("a=1; {COOKIE}=x")],
            vec![format!("{COOKIE}={good_session}"), format!("{COOKIE}=x")],
        ] {
            for (method, path) in [
                (Method::POST, "/api/teams"),
                (Method::GET, "/api/teams"),
                (Method::GET, "/api/me"),
                (Method::GET, "/"),
            ] {
                let mut request = Request::builder()
                    .method(&method)
                    .uri(path)
                    .header(header::ORIGIN, ORIGIN)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, authorization);
                for cookie in &cookies {
                    request = request.header(header::COOKIE, cookie);
                }
                let request = request.body(Body::from(team.clone())).unwrap();
                let reply = send(&setup.router, request).await;
                let what = format!("{authorization} {cookies:?} {method} {path}");
                assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{what}");
                assert!(reply.text().contains("not both"), "{what}");
            }
        }
    }
    assert_eq!(count(&setup.pool, "teams").await, 0);
    // Any other cookie is no session.
    let request = Request::get("/api/teams")
        .header(header::AUTHORIZATION, format!("Bearer {good_token}"))
        .header(header::COOKIE, "theme=dark");
    let reply = send(&setup.router, request.body(Body::empty()).unwrap()).await;
    assert_eq!(reply.status, StatusCode::OK);

    setup.finish().await;
}

/// A GET of `path` from `address` with exactly these `Authorization` headers.
async fn ask(router: &Router, address: &str, path: &str, authorization: &[String]) -> Reply {
    let mut request = Request::get(path);
    for value in authorization {
        request = request.header(header::AUTHORIZATION, value.as_bytes());
    }
    let mut request = request.body(Body::empty()).unwrap();
    let peer = Peer(SocketAddr::new(address.parse().unwrap(), 40000));
    request.extensions_mut().insert(peer);
    send(router, request).await
}

#[tokio::test]
async fn whatever_is_no_token_is_refused_alike() {
    let setup = Setup::new().await;
    let token = setup.program(&[("teams", true)]).await.api_token.unwrap();
    let good = format!("Bearer {token}");
    let hash = Sha256::digest(token.as_bytes());
    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    let session = setup.admin.token.clone().unwrap();
    let ask =
        async |headers: &[String]| ask(&setup.router, "192.0.2.7", "/api/teams", headers).await;

    let expected = ask(&[format!("Bearer tcwt_{}", "a".repeat(43))]).await;
    assert_eq!(expected.status, StatusCode::UNAUTHORIZED);
    for headers in [
        vec!["".into()],
        vec!["Bearer".into()],
        vec!["Bearer ".into()],
        vec![token.clone()],
        vec![format!("Basic {token}")],
        vec![format!("Triple-C {token}")],
        vec![format!("Bearer {session}")],
        vec![format!("Bearer tcwt_{session}")],
        vec![format!("Bearer {hash}")],
        vec![format!("{good}x")],
        vec![format!("{good}, {good}")],
        vec![format!("Bearer {}", token.to_uppercase())],
        vec![format!("Bearer tcwt_{}", "a".repeat(1 << 20))],
        vec!["Bearer tcwt_\u{e9}".into()],
        vec![good.clone(), good.clone()],
        vec!["Basic eDp5".into(), good.clone()],
    ] {
        let reply = ask(&headers).await;
        let what: String = format!("{headers:?}").chars().take(100).collect();
        assert_eq!(reply.status, expected.status, "{what}");
        assert_eq!(reply.body, expected.body, "{what}");
    }
    assert_eq!(ask(&[good]).await.status, StatusCode::OK);
    // A token is no session either.
    let mut client = Client::anonymous(&setup.router);
    client.token = Some(token);
    let reply = client.get("/api/teams").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    setup.finish().await;
}

#[tokio::test]
async fn wrong_tokens_are_slowed_down_and_hold_up_no_good_one() {
    let setup = Setup::new().await;
    let good = async || {
        let program = setup.program(&[("teams", false)]).await;
        [format!("Bearer {}", program.api_token.unwrap())]
    };
    let (known, new) = (good().await, good().await);
    let get = async |address: &str, headers: &[String]| {
        ask(&setup.router, address, "/api/teams", headers).await
    };
    assert_eq!(get("192.0.2.7", &known).await.status, StatusCode::OK);

    // Those that are not even in the right form count too, and on any route.
    for n in 0..30 {
        let wrong = match n % 2 {
            0 => format!("Bearer tcwt_{n:043}"),
            _ => "nonsense".into(),
        };
        let path = ["/api/teams", "/", "/api/token"][n % 3];
        let reply = ask(&setup.router, "192.0.2.7", path, &[wrong]).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{n}");
    }

    let wrong = [format!("Bearer tcwt_{:043}", 31)];
    for headers in [&wrong, &new] {
        let reply = get("192.0.2.7", headers).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
    }
    assert_eq!(get("192.0.2.7", &known).await.status, StatusCode::OK);
    assert_eq!(get("192.0.2.8", &new).await.status, StatusCode::OK);
    let me = setup.admin.get("/api/me").await;
    assert_eq!(me.status, StatusCode::OK);

    // One that was good and is not any more is a wrong one like others.
    setup.sql("DELETE FROM api_tokens").await;
    let reply = get("192.0.2.7", &known).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let reply = get("192.0.2.7", &known).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);

    setup.finish().await;
}

#[tokio::test]
async fn the_last_use_is_noted_with_its_address_at_most_once_a_minute() {
    let setup = Setup::new().await;
    let program = setup.program(&[("teams", false)]).await;
    let good = [format!("Bearer {}", program.api_token.unwrap())];
    let last = async || {
        let token = setup.admin.get("/api/tokens").await.json()[0].clone();
        let from = token["last_used_from"].as_str().map(str::to_owned);
        (token["last_used_at"].clone(), from)
    };
    assert_eq!(last().await, (Value::Null, None));

    // Also where it is not let in: that is what an admin wants to know of.
    ask(&setup.router, "192.0.2.7", "/api/users", &good).await;
    let first = last().await;
    assert!(first.0.is_string());
    assert_eq!(first.1.as_deref(), Some("192.0.2.7"));
    ask(&setup.router, "192.0.2.8", "/api/teams", &good).await;
    assert_eq!(last().await, first);

    setup
        .sql("UPDATE api_tokens SET last_used_at = last_used_at - interval '61 seconds'")
        .await;
    ask(&setup.router, "192.0.2.8", "/api/teams", &good).await;
    assert_eq!(last().await.1.as_deref(), Some("192.0.2.8"));
    assert_eq!(count(&setup.pool, "activity").await, 0);

    setup.finish().await;
}

const SERVER: &str = "http://127.0.0.1:1";

fn secret(scope: &str, team: Option<Uuid>, name: &str, variable: &str) -> Value {
    let value = json!({ "env": { "variable": variable, "value": "a" } });
    json!({ "scope": scope, "team_id": team, "name": name, "value": value })
}

fn backend(scope: &str, team: Option<Uuid>, name: &str) -> Value {
    json!({
        "scope": scope, "team_id": team, "kind": "compatible", "name": name, "address": SERVER,
        "model": "m", "small_model": null,
    })
}

/// Neither whoever made the token nor anybody else has something of their own that
/// it can see, change or add to.
#[tokio::test]
async fn a_token_has_to_do_with_what_is_shared_only() {
    let setup = Setup::new().await;
    let team = setup.team().await;
    let ann = add_user(&setup.pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&setup.router, &setup.pool, ann).await;
    let program = setup.program(&ALL_AREAS).await;
    let reader = setup
        .program(&[("secrets", false), ("backends", false), ("teams", false)])
        .await;

    for (path, make) in [
        (
            "/api/secrets",
            (|scope, team, name| secret(scope, team, name, "NOTE")) as fn(_, _, &str) -> _,
        ),
        ("/api/backends", backend),
    ] {
        let mut own = Vec::new();
        for client in [&setup.admin, &ann] {
            let body = Some(make("user", None, "own"));
            own.push(id_of(&client.send(Method::POST, path, body).await));
        }
        for (scope, team) in [("global", None), ("team", Some(team))] {
            let body = Some(make(scope, team, scope));
            id_of(&setup.admin.send(Method::POST, path, body).await);
        }
        for (client, can_manage) in [(&program, true), (&reader, false)] {
            let listed = client.get(path).await.json();
            let listed = listed.as_array().unwrap();
            let scopes: Vec<_> = listed.iter().map(|one| one["scope"].clone()).collect();
            assert_eq!(scopes, ["global", "team"], "{path}");
            for one in listed {
                assert_eq!(one["can_manage"], can_manage, "{path}");
                if path == "/api/backends" {
                    assert_eq!(one["can_use"], false);
                }
            }
        }

        let entries = count(&setup.pool, "activity").await;
        for id in own {
            let url = format!("{path}/{id}");
            let mut change = make("global", None, "new");
            if path == "/api/secrets" {
                change = json!({ "name": "new" });
            } else {
                change.as_object_mut().unwrap().remove("scope");
            }
            let reply = program.send(Method::PUT, &url, Some(change.clone())).await;
            assert_eq!(
                reply.status,
                StatusCode::NOT_FOUND,
                "{url}: {}",
                reply.text()
            );
            change["scope"] = "user".into();
            let reply = program.send(Method::PUT, &url, Some(change)).await;
            assert_not_in_area(&reply, &url);
            let reply = program.send(Method::DELETE, &url, None).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{url}");
        }
        let body = Some(make("user", None, "another"));
        let reply = program.send(Method::POST, path, body).await;
        assert_not_in_area(&reply, path);
        assert_eq!(count(&setup.pool, "activity").await, entries, "{path}");
    }
    let teams = reader.get("/api/teams").await.json();
    let expected = json!([{
        "id": team, "name": "Dev", "can_manage": false, "oidc_group": "dev",
        "manager_group": "leads", "version": teams[0]["version"],
    }]);
    assert_eq!(teams, expected);

    setup.finish().await;
}

/// Where others would need an admin, whoever made the token was one, and gave it
/// the area.
#[tokio::test]
async fn a_token_may_do_in_its_area_what_an_admin_may() {
    let setup = Setup::new().await;
    let team = setup.team().await;
    let (id, program) = Client::program(
        &setup.router,
        &setup.pool,
        setup.root,
        &[("secrets", true), ("backends", true)],
    )
    .await;

    // No manager may set this variable, nor that everybody gets it.
    for (scope, team) in [("team", Some(team)), ("global", None)] {
        let mut body = secret(scope, team, "path", "NODE_OPTIONS");
        body["required"] = true.into();
        let made = program.send(Method::POST, "/api/secrets", Some(body)).await;
        let path = format!("/api/secrets/{}", id_of(&made));
        let value = json!({ "env": { "variable": "GIT_ASKPASS", "value": "b" } });
        let change = json!({ "name": "path", "required": false, "value": value });
        let reply = program.send(Method::PUT, &path, Some(change)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        let body = Some(backend(scope, team, "server"));
        let made = program.send(Method::POST, "/api/backends", body).await;
        assert_eq!(made.json()["can_use"], false);
        let path = format!("/api/backends/{}", id_of(&made));
        let mut change = backend(scope, team, "server");
        change["address"] = "http://127.0.0.1:2".into();
        let reply = program.send(Method::PUT, &path, Some(change)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        let entry = setup.last_entry().await;
        assert_eq!(entry["actor_kind"], "token");
        assert_eq!(entry["actor_id"], json!(id));
        assert_eq!(entry["actor_label"], "terraform");
        assert_eq!(entry["token_maker_id"], json!(setup.root));
        assert_eq!(entry["token_maker_label"], "root@example.com");
        let reply = program.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    // Without that a terminal would go without a team's.
    let set_by: Vec<(String, bool)> =
        sqlx::query_as("SELECT value_set_by, set_by_admin FROM secrets")
            .fetch_all(&setup.pool)
            .await
            .unwrap();
    assert_eq!(set_by, vec![("API token terraform".to_owned(), true); 2]);

    setup.finish().await;
}

/// Also with the role alone, which the service takes on as itself: that is for admins, and a
/// token with this area is one there.
#[tokio::test]
async fn a_token_may_add_and_change_backends_on_bedrock() {
    let setup = Setup::new().await;
    let team = setup.team().await;
    let program = setup.program(&[("backends", true)]).await;
    for (scope, team) in [("team", Some(team)), ("global", None)] {
        let mut body = json!({
            "scope": scope, "team_id": team, "kind": "bedrock", "name": "aws",
            "region": "eu-central-1", "role_arn": "arn:aws:iam::123456789012:role/fake",
            "model": "eu.anthropic.fake", "small_model": null,
        });
        let made = program.send(Method::POST, "/api/backends", Some(body.clone()));
        let path = format!("/api/backends/{}", id_of(&made.await));
        body["region"] = "eu-west-1".into();
        let reply = program.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
        assert_eq!(
            setup.last_entry().await["detail"]["new"]["region"],
            "eu-west-1"
        );
    }
    setup.finish().await;
}

/// Terraform sends everything again whenever it likes. A value or key that is given
/// is always a change: whether it is the same as before must not show.
#[tokio::test]
async fn the_same_again_changes_nothing_and_is_not_recorded() {
    let setup = Setup::new().await;
    let program = setup.program(&ALL_AREAS).await;
    let ann = add_user(&setup.pool, "ann", false, &[]).await;
    let platform = json!({
        "name": "Home", "url": "https://127.0.0.1:1", "node": "pve", "pool": "tcw",
        "token": "tcw@pve!web=feedc0de-0000-4000-8000-fa4efa4efa4e", "storage": "local",
        "bridge": "vmbr0", "template_vmid": 9000, "vmid_first": 8200, "vmid_last": 8209,
        "network": { "addressing": "dhcp" }, "image": "image", "max_running_cores": 1,
        "max_running_memory_mib": 1, "max_data_gib": null,
    });
    let make = async |path: &str, body: &Value| {
        let reply = program.send(Method::POST, path, Some(body.clone())).await;
        format!("{path}/{}", id_of(&reply))
    };
    let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": null });
    let teams = make("/api/teams", &team).await;
    let secrets = make("/api/secrets", &secret("global", None, "a", "NOTE")).await;
    let mut server = backend("global", None, "a");
    server["key"] = "k".into();
    let backends = make("/api/backends", &server).await;
    let platforms = make("/api/platforms", &platform).await;
    setup
        .sql("UPDATE platforms SET checked_at = now(), api_reachable = false")
        .await;
    let limits = json!({
        "max_systems": 9, "max_cores": 9, "max_memory_mib": 9, "max_data_gib": 9, "sizes": null,
    });
    let of_group = {
        let mut limits = limits.clone();
        limits["name"] = "Developers".into();
        limits
    };
    server.as_object_mut().unwrap().remove("key");
    let mut without_token = platform.clone();
    without_token.as_object_mut().unwrap().remove("token");
    let changes = [
        (teams, team),
        (secrets, json!({ "name": "a", "required": false })),
        (backends, server),
        (platforms.clone(), without_token),
        ("/api/limits".into(), limits.clone()),
        ("/api/limits/groups?group=dev".into(), of_group),
        (format!("/api/users/{ann}/limits"), limits),
        (
            "/api/backend-rules?group=dev".into(),
            json!({ "name": "Developers", "backends": [], "own_backends": true,
                "own_keys": false, "claude_login": true }),
        ),
        (
            format!("/api/users/{ann}/blocked"),
            json!({ "blocked": true }),
        ),
    ];
    let put = async |path: &str, body: &Value| {
        let reply = program.send(Method::PUT, path, Some(body.clone())).await;
        assert_eq!(
            reply.status,
            StatusCode::NO_CONTENT,
            "{path}: {}",
            reply.text()
        );
    };
    let state = async || {
        let mut all = Vec::new();
        for path in [
            "teams",
            "secrets",
            "backends",
            "platforms",
            "limits",
            "users",
            "backend-rules",
        ] {
            all.push(program.get(&format!("/api/{path}")).await.json());
        }
        all
    };
    for (path, body) in &changes {
        put(path, body).await;
    }
    let (entries, before) = (count(&setup.pool, "activity").await, state().await);
    assert!(before[3][0]["checked_at"].is_string(), "{}", before[3]);

    for (path, body) in &changes {
        put(path, body).await;
    }

    assert_eq!(count(&setup.pool, "activity").await, entries);
    assert_eq!(state().await, before);
    // With a token it is one, though the token is the same.
    put(&platforms, &platform).await;
    assert_eq!(count(&setup.pool, "activity").await, entries + 1);

    // Of a minute's changes, only what changes something is one.
    let another = setup.program(&ALL_AREAS).await;
    let (path, mut body) = changes[3].clone();
    let send = async |body: &Value| {
        let reply = another.send(Method::PUT, &path, Some(body.clone())).await;
        reply.status
    };
    for n in 0..32 {
        assert_eq!(send(&body).await, StatusCode::NO_CONTENT, "{n}");
    }
    for n in 0..30 {
        body["name"] = format!("Home {n}").into();
        assert_eq!(send(&body).await, StatusCode::NO_CONTENT, "{n}");
    }
    body["name"] = "Home".into();
    assert_eq!(send(&body).await, StatusCode::TOO_MANY_REQUESTS);

    setup.finish().await;
}

/// Else a token that was stolen could keep everybody from revoking it, and let in
/// an admin who was blocked for a reason.
#[tokio::test]
async fn a_token_does_nothing_to_an_admin() {
    let setup = Setup::new().await;
    let other = add_user(&setup.pool, "other", true, &[]).await;
    let by_other = Client::signed_in(&setup.router, &setup.pool, other).await;
    let (_, of_other) = Client::program(&setup.router, &setup.pool, other, &ALL_AREAS).await;
    let (id, program) =
        Client::program(&setup.router, &setup.pool, setup.root, &[("users", true)]).await;
    let refused = async |user: Uuid| {
        for (method, what, body) in [
            (Method::PUT, "blocked", Some(json!({ "blocked": true }))),
            (Method::POST, "end-sessions", None),
        ] {
            let path = format!("/api/users/{user}/{what}");
            let reply = program.send(method, &path, body).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
            assert!(reply.text().contains("an admin"), "{}", reply.text());
        }
    };

    refused(setup.root).await;
    refused(other).await;

    assert_eq!(by_other.get("/api/me").await.status, StatusCode::OK);
    assert_eq!(of_other.get("/api/teams").await.status, StatusCode::OK);
    // An admin still does.
    let path = format!("/api/users/{other}/blocked");
    let block = |blocked: bool| Some(json!({ "blocked": blocked }));
    let reply = setup.admin.send(Method::PUT, &path, block(true)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let entry = setup.last_entry().await;
    assert_eq!(entry["detail"], json!({ "revoked_tokens": 1 }));
    refused(other).await;
    let reply = setup.admin.send(Method::PUT, &path, block(false)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    // For good, as their sessions.
    let reply = of_other.get("/api/teams").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    let path = format!("/api/tokens/{id}");
    let reply = setup.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    setup.finish().await;
}

#[tokio::test]
async fn a_token_blocks_and_signs_out_who_is_no_admin_and_unblocks_nobody() {
    let setup = Setup::new().await;
    let ann = add_user(&setup.pool, "ann", false, &[]).await;
    let by_ann = Client::signed_in(&setup.router, &setup.pool, ann).await;
    let program = setup.program(&[("users", true)]).await;
    let path = format!("/api/users/{ann}/end-sessions");
    let reply = program.send(Method::POST, &path, None).await;
    assert_eq!(
        (reply.status, reply.json()),
        (StatusCode::OK, json!({ "ended": 1 }))
    );
    assert_eq!(by_ann.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    // Also whoever was an admin: that is taken away by a sign-in that is refused,
    // before or after the block, and they may be one again at the next.
    let lea = add_user(&setup.pool, "lea", true, &[]).await;
    let mut tx = setup.pool.begin().await.unwrap();
    users::withdraw(&mut tx, lea, &[]).await.unwrap();
    tx.commit().await.unwrap();
    let block = |blocked: bool| Some(json!({ "blocked": blocked }));
    let is_blocked = async |id: Uuid| -> bool {
        let blocked = sqlx::query_scalar("SELECT blocked FROM users WHERE id = $1");
        blocked.bind(id).fetch_one(&setup.pool).await.unwrap()
    };
    for id in [ann, lea] {
        let path = format!("/api/users/{id}/blocked");
        // Also before they are blocked, when it would change nothing.
        for (blocked, status) in [
            (false, StatusCode::FORBIDDEN),
            (true, StatusCode::NO_CONTENT),
            (false, StatusCode::FORBIDDEN),
        ] {
            let reply = program.send(Method::PUT, &path, block(blocked)).await;
            assert_eq!(reply.status, status, "{blocked}: {}", reply.text());
        }
        assert!(is_blocked(id).await);
        let reply = setup.admin.send(Method::PUT, &path, block(false)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(!is_blocked(id).await);
    }
    // Nor does it say who there is.
    let path = format!("/api/users/{}/blocked", Uuid::new_v4());
    let reply = program.send(Method::PUT, &path, block(false)).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    setup.finish().await;
}

/// Whoever is let in again later does not get old ones back.
#[tokio::test]
async fn a_refused_sign_in_ends_the_tokens_of_an_admin() {
    let setup = Setup::new().await;
    let other = add_user(&setup.pool, "other", true, &[]).await;
    let (_, of_other) = Client::program(&setup.router, &setup.pool, other, &ALL_AREAS).await;
    let program = setup.program(&ALL_AREAS).await;
    let mut tx = setup.pool.begin().await.unwrap();
    users::withdraw(&mut tx, other, &[]).await.unwrap();
    tx.commit().await.unwrap();
    setup.sql("UPDATE users SET is_admin = true").await;
    let reply = of_other.get("/api/token").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(program.get("/api/token").await.status, StatusCode::OK);
    setup.finish().await;
}

/// The end, or so long after the last sign-in of whoever made it, if that is
/// sooner.
#[tokio::test]
async fn a_token_says_until_when_it_works() {
    let pool = common::test_db().await;
    let state = common::state_with(pool.clone(), &[("TCW_TOKEN_SIGN_IN_DAYS", "5")]);
    let router = router(state);
    let root = add_user(&pool, "root", true, &[]).await;
    let other = add_user(&pool, "other", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, other).await;
    // It lasts a day.
    let (_, program) = Client::program(&router, &pool, root, &[("teams", false)]).await;

    for (days_ago, works_for, works) in [(0.0, 1.0, true), (4.5, 0.5, true), (5.5, -0.5, false)] {
        sqlx::query("UPDATE users SET last_sign_in = now() - $2 * interval '1 day' WHERE id = $1")
            .bind(root)
            .bind(days_ago)
            .execute(&pool)
            .await
            .unwrap();
        let listed = admin.get("/api/tokens").await.json()[0].clone();
        assert_eq!(listed["works"], works, "{days_ago}");
        let until: DateTime<Utc> = listed["works_until"].as_str().unwrap().parse().unwrap();
        let off = (until - Utc::now()).as_seconds_f64() - works_for * 86400.0;
        assert!(off.abs() < 60.0, "{days_ago}: {until}");
        let own = program.get("/api/token").await;
        match works {
            true => assert_eq!(own.json()["works_until"], listed["works_until"]),
            false => assert_eq!(own.status, StatusCode::UNAUTHORIZED),
        }
    }
    common::drop_test_db(pool).await;
}

/// Who changes something that somebody else has changed since they looked undoes
/// what they do not know of.
#[tokio::test]
async fn a_change_can_say_which_state_it_was_made_from() {
    let setup = Setup::new().await;
    let program = setup.program(&ALL_AREAS).await;
    let ann = add_user(&setup.pool, "ann", false, &[]).await;
    let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": null });
    let limits = |n: i32| {
        json!({
            "max_systems": n, "max_cores": 9, "max_memory_mib": 9, "max_data_gib": 9,
            "sizes": null,
        })
    };
    let of_group = |n: i32| {
        let mut limits = limits(n);
        limits["name"] = Value::Null;
        limits
    };
    let make = async |path: &str, body: &Value| {
        let reply = program.send(Method::POST, path, Some(body.clone())).await;
        format!("{path}/{}", id_of(&reply))
    };
    let teams = make("/api/teams", &team).await;
    let secrets = make("/api/secrets", &secret("global", None, "a", "NOTE")).await;
    let groups = "/api/limits/groups?group=dev".to_owned();
    let own = format!("/api/users/{ann}/limits");
    for (path, body) in [(&groups, of_group(1)), (&own, limits(1))] {
        let reply = program.send(Method::PUT, path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }
    let renamed = |name: &str| {
        let mut team = team.clone();
        team["name"] = name.into();
        team
    };
    let cases = [
        (
            teams,
            "/api/teams",
            "/0/version",
            [renamed("B"), renamed("C")],
            true,
        ),
        (
            secrets,
            "/api/secrets",
            "/0/version",
            [
                json!({ "name": "b" }),
                json!({ "name": "b", "required": true }),
            ],
            true,
        ),
        (
            groups,
            "/api/limits",
            "/groups/0/version",
            [of_group(2), of_group(3)],
            true,
        ),
        (
            own.clone(),
            "/api/limits",
            "/users/0/version",
            [limits(2), limits(3)],
            true,
        ),
        (own.clone(), &own, "/version", [limits(4), limits(5)], true),
        (
            "/api/limits".into(),
            "/api/limits",
            "/default/version",
            [limits(2), limits(3)],
            false,
        ),
    ];
    for (path, list, place, [first, second], can_delete) in cases {
        if path == own {
            let reply = program.send(Method::PUT, &path, Some(limits(1))).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT);
        }
        let version = async || {
            let shown = program.get(list).await.json();
            let version = shown.pointer(place).unwrap().clone();
            assert!(version.is_string(), "{list}{place}");
            version
        };
        let with = |body: &Value, version: &Value| {
            let mut body = body.clone();
            body["version"] = version.clone();
            Some(body)
        };
        let seen = version().await;
        let reply = program.send(Method::PUT, &path, with(&first, &seen)).await;
        assert_eq!(
            reply.status,
            StatusCode::NO_CONTENT,
            "{path}: {}",
            reply.text()
        );
        let now = version().await;
        assert_ne!(now, seen, "{path}");
        let entries = count(&setup.pool, "activity").await;
        // Also if it would change nothing.
        for body in [&first, &second] {
            let reply = program.send(Method::PUT, &path, with(body, &seen)).await;
            assert_eq!(reply.status, StatusCode::CONFLICT, "{path}");
            assert!(reply.text().contains("changed meanwhile"), "{path}");
        }
        let old = Some(json!({ "version": seen }));
        if can_delete {
            let reply = program.send(Method::DELETE, &path, old.clone()).await;
            assert_eq!(reply.status, StatusCode::CONFLICT, "{path}");
        }
        assert_eq!(version().await, now, "{path}");
        assert_eq!(count(&setup.pool, "activity").await, entries, "{path}");
        let reply = program.send(Method::PUT, &path, with(&second, &now)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{path}");
        if can_delete {
            let last = Some(json!({ "version": version().await }));
            let reply = program.send(Method::DELETE, &path, last.clone()).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT, "{path}");
            // Gone is another state than the one that was seen.
            if path.contains("limits") {
                let reply = program.send(Method::DELETE, &path, last).await;
                assert_eq!(reply.status, StatusCode::CONFLICT, "{path}");
            }
        }
    }
    // Whoever may only see a team is not told anything about its groups.
    let team = Some(json!({ "name": "Dev", "oidc_group": "dev" }));
    id_of(&program.send(Method::POST, "/api/teams", team).await);
    let bob = add_user(&setup.pool, "bob", false, &["dev"]).await;
    let bob = Client::signed_in(&setup.router, &setup.pool, bob).await;
    let shown = bob.get("/api/teams").await.json();
    assert_eq!(shown[0]["name"], "Dev");
    assert_eq!(shown[0].get("version"), None);

    setup.finish().await;
}

/// A plan of Terraform's can have more of them than changes are allowed.
#[tokio::test]
async fn the_same_again_is_none_of_the_changes_of_a_minute() {
    let setup = Setup::new().await;
    let program = setup.program(&ALL_AREAS).await;
    let ann = add_user(&setup.pool, "ann", false, &[]).await;
    let team = json!({ "name": "Dev", "oidc_group": "dev", "manager_group": null });
    let made = program
        .send(Method::POST, "/api/teams", Some(team.clone()))
        .await;
    let limits = json!({
        "max_systems": 9, "max_cores": 9, "max_memory_mib": 9, "max_data_gib": 9, "sizes": null,
    });
    let mut of_group = limits.clone();
    of_group["name"] = Value::Null;
    for (path, body) in [
        (format!("/api/teams/{}", id_of(&made)), team),
        ("/api/limits".into(), limits.clone()),
        ("/api/limits/groups?group=dev".into(), of_group),
        (format!("/api/users/{ann}/limits"), limits),
        (
            format!("/api/users/{ann}/blocked"),
            json!({ "blocked": true }),
        ),
    ] {
        for n in 0..32 {
            let reply = program.send(Method::PUT, &path, Some(body.clone())).await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT, "{path}, {n}");
        }
    }
    setup.finish().await;
}

#[tokio::test]
async fn limits_say_who_users_are_only_to_a_token_that_may_know() {
    let setup = Setup::new().await;
    let limits = json!({
        "max_systems": 1, "max_cores": 1, "max_memory_mib": 1, "max_data_gib": 1, "sizes": null,
    });
    let path = format!("/api/users/{}/limits", setup.root);
    let limiter = setup.program(&[("limits", true)]).await;
    let reply = limiter.send(Method::PUT, &path, Some(limits)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let both = setup.program(&[("limits", false), ("users", false)]).await;
    let label = json!("root@example.com");

    for (client, label, known) in [
        (&setup.admin, label.clone(), json!(["admins", "dev"])),
        (&both, label, json!(["admins", "dev"])),
        (&limiter, Value::Null, json!([])),
    ] {
        let listed = client.get("/api/limits").await.json();
        assert_eq!(listed["users"][0]["user"], json!(setup.root));
        assert_eq!(listed["users"][0]["label"], label);
        assert_eq!(listed["known_groups"], known);
    }

    // Nor by way of one user: neither which groups with limits they are in, nor
    // what they have by them, which can be compared with what each group has.
    let ann = add_user(&setup.pool, "ann", false, &["secret-project"]).await;
    let of = |n: i32| {
        json!({
            "max_systems": n, "max_cores": n, "max_memory_mib": n, "max_data_gib": n,
            "max_snapshots": 2, "sizes": null,
        })
    };
    let path = "/api/limits/groups?group=secret-project";
    let mut of_group = of(7);
    of_group["name"] = Value::Null;
    let reply = limiter.send(Method::PUT, path, Some(of_group)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let path = format!("/api/users/{ann}/limits");
    let from = json!({ "kind": "groups", "groups": ["secret-project"] });
    for client in [&setup.admin, &both] {
        let shown = client.get(&path).await.json();
        assert_eq!((&shown["limits"], &shown["from"]), (&of(7), &from));
    }
    let seen = limiter.get(&path).await.json();
    let version = seen["version"].clone();
    assert!(version.is_string());
    assert_eq!(seen, json!({ "limits": null, "version": version }));
    // The same for whoever is in no group.
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let of_bob = limiter.get(&format!("/api/users/{bob}/limits")).await;
    assert_eq!(of_bob.json(), seen);
    // Their own it may see, since it sets them.
    let mut own = of(5);
    own["version"] = version.clone();
    let reply = limiter.send(Method::PUT, &path, Some(own)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    let seen = limiter.get(&path).await.json();
    assert_ne!(seen["version"], version);
    assert_eq!(seen, json!({ "limits": of(5), "version": seen["version"] }));

    // Nor by a number that is left out, as older programs do: what is saved then
    // can be read back.
    let mut of_group = of(7);
    of_group["name"] = Value::Null;
    of_group["max_snapshots"] = json!(9);
    let group = "/api/limits/groups?group=secret-project";
    let reply = limiter.send(Method::PUT, group, Some(of_group)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let mut everybody = of(3);
    everybody["max_snapshots"] = json!(4);
    let reply = limiter
        .send(Method::PUT, "/api/limits", Some(everybody))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    let logger = setup
        .program(&[("limits", true), ("activity", false)])
        .await;
    let mut old = of(6);
    old.as_object_mut().unwrap().remove("max_snapshots");
    // All that `client` is told when it sets them for `user`, who has none.
    let told = async |client: &Client, user: Uuid| {
        let path = format!("/api/users/{user}/limits");
        let reply = client.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        let before = limiter.get(&path).await.json();
        let reply = client.send(Method::PUT, &path, Some(old.clone())).await;
        let after = limiter.get(&path).await.json();
        let entry = logger.get("/api/activity").await.json()[0].clone();
        assert_eq!(entry["action"], "set_limits");
        let entry = (entry["result"].clone(), entry["detail"].clone());
        (reply.status, reply.text().to_owned(), before, after, entry)
    };
    // So that both have some to remove.
    let of_bob = format!("/api/users/{bob}/limits");
    let reply = limiter.send(Method::PUT, &of_bob, Some(of(5))).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    for client in [&limiter, &logger] {
        let of_ann = told(client, ann).await;
        assert_eq!(of_ann, told(client, bob).await);
        assert_eq!(of_ann.0, StatusCode::NO_CONTENT);
        assert_eq!(of_ann.3["limits"]["max_snapshots"], 4);
    }
    // Whoever may read users knows it anyway, and keeps what holds for them.
    let both = setup.program(&[("limits", true), ("users", false)]).await;
    for client in [&setup.admin, &both] {
        for (user, number) in [(ann, 9), (bob, 4)] {
            let after = told(client, user).await.3;
            assert_eq!(after["limits"]["max_snapshots"], number);
        }
    }
    setup.finish().await;
}

/// The limits of whoever made it are none of the token's.
#[tokio::test]
async fn a_token_sees_all_sizes() {
    let setup = Setup::new().await;
    setup
        .sql(
            "WITH platform AS (
                 INSERT INTO platforms
                     (id, name, url, sealed, node, pool, storage, bridge, template_vmid, vmid_first,
                      vmid_last, network, image, max_running_cores, max_running_memory_mib, enabled)
                 VALUES (gen_random_uuid(), 'a', 'https://127.0.0.1:1/', '\\x01', 'pve', 'tcw',
                         'local', 'vmbr0', 9000, 8200, 8209, '{\"addressing\": \"dhcp\"}', 'image',
                         1, 1, false)
                 RETURNING id)
             INSERT INTO sizes SELECT gen_random_uuid(), id, 'S', 1, 2048, 1 FROM platform",
        )
        .await;
    let program = setup.program(&[("platforms", false)]).await;
    let names = async |client: &Client| {
        let sizes = client.get("/api/sizes").await.json();
        sizes.as_array().unwrap().len()
    };
    assert_eq!((names(&program).await, names(&setup.admin).await), (1, 0));
    setup.finish().await;
}

/// So that nothing changes any more once an admin was told that it is revoked.
#[tokio::test]
async fn revoking_waits_for_a_change_that_is_under_way() {
    let pool = common::test_db().await;
    let (begun, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let mut hold = pool.acquire().await.unwrap();
    let holder = process_id(&mut hold).await;
    let hold = Arc::new(tokio::sync::Mutex::new(hold));
    let handler = {
        let (begun, go_on) = (begun.clone(), go_on.clone());
        move |who: Principal| async move {
            use sqlx::Connection;
            let mut connection = hold.lock().await;
            let mut tx = connection.begin().await.unwrap();
            let who = authorize_change_in_area(&mut tx, &who, Access::Admin, None).await;
            begun.notify_one();
            go_on.notified().await;
            tx.commit().await.unwrap();
            who.map(|_| StatusCode::OK)
        }
    };
    let mut routes = table();
    routes.push(Route {
        method: Method::POST,
        path: "/api/test/change",
        access: Access::Admin,
        area: Some(Area::Teams),
        object: false,
        body_limit: NO_BODY,
        is_streamed: false,
        is_upload: false,
        sign_in_limit: false,
        is_use: true,
        handler: post(handler),
    });
    let router = router_from(common::state(pool.clone()), routes);
    let root = add_user(&pool, "root", true, &[]).await;
    // Another admin: the row of whoever made it is locked too.
    let other = add_user(&pool, "other", true, &[]).await;
    let (id, program) = Client::program(&router, &pool, root, &[("teams", true)]).await;
    let other = Client::signed_in(&router, &pool, other).await;

    let change =
        tokio::spawn(async move { program.send(Method::POST, "/api/test/change", None).await });
    soon(begun.notified()).await;
    let path = format!("/api/tokens/{id}");
    let revoke = tokio::spawn(async move { other.send(Method::DELETE, &path, None).await });
    wait_for_blocked(&pool, holder, 1).await;
    go_on.notify_one();

    assert_eq!(soon(change).await.unwrap().status, StatusCode::OK);
    let revoked = soon(revoke).await.unwrap();
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    // It has the connection of the handler.
    drop(router);
    common::drop_test_db(pool).await;
}

/// A program uses no secret, and so is shown no value, whatever its areas are. It may
/// make one visible for those who do.
#[tokio::test]
async fn a_token_sees_no_value() {
    let setup = Setup::new().await;
    let program = setup.program(&ALL_AREAS).await;
    let mut body = secret("global", None, "seen", "NOTE");
    body["visible"] = true.into();
    id_of(&program.send(Method::POST, "/api/secrets", Some(body)).await);
    let several = json!({
        "scope": "global", "visible": true,
        "variables": [{ "variable": "OTHER", "value": "a" }],
    });
    let made = program.send(Method::POST, "/api/secrets/several", Some(several));
    assert_eq!(made.await.status, StatusCode::CREATED);

    let of_the_admin = setup.admin.get("/api/secrets").await.json();
    let of_the_program = program.get("/api/secrets").await.json();
    for index in [0, 1] {
        assert_eq!(of_the_admin[index]["value"], "a");
        assert_eq!(of_the_program[index]["visible"], true);
        assert_eq!(of_the_program[index]["can_use"], false);
        assert_eq!(of_the_program[index].get("value"), None);
    }
    let own = json!({ "scope": "user", "variables": [{ "variable": "A", "value": "a" }] });
    let reply = program
        .send(Method::POST, "/api/secrets/several", Some(own))
        .await;
    assert_not_in_area(&reply, "one's own");

    setup.finish().await;
}
