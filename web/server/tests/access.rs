//! Who may use which route, sessions, and what every response carries.

use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::routing::{delete, get, on, post};
use axum::Router;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use triple_c_web::agent::AgentToken;
use triple_c_web::auth::{session, Access, CurrentUser};
use triple_c_web::error::ApiError;
use triple_c_web::hosts::PortName;
use triple_c_web::hub::Registration;
use triple_c_web::readings::What;
use triple_c_web::routes::{router, router_from, table, Route, NO_BODY};
use triple_c_web::settings::Values;
use triple_c_web::systems::{Caller, CredentialId, State as Standing, SystemId};
use triple_c_web::voice::ServiceVoice;
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, connect, enrol, with_credential, ADMITTED};
use common::machine::{wire, AGENT_TOKEN};
use common::moves::{new_code, App};
use common::notes::{add_team, Agent};
use common::ports::BASE;
use common::provider::Provider;
use common::terminals::Fake;
use common::{add_user, send, Client, ALL_AREAS, COOKIE, NO_SECRETS, NO_SET_UP, ORIGIN};

const TEST_OBJECT: &str = "/api/test/objects/{id}";
/// Its owner gets [`ADMITTED`]: these requests cannot become a WebSocket.
const ATTACH: &str = "/api/systems/{id}/terminals/{terminal}/attach";
const SOUND: &str = "/api/systems/{id}/terminals/{terminal}/sound";

/// The real table, and a route of each class it may not have yet: without
/// them a walk over the table could pass by testing nothing.
/// The desktop app acts on this by itself, so nothing else may say it.
fn not_of_a_copy(reply: &common::Reply) {
    let body = String::from_utf8_lossy(&reply.body);
    assert!(!body.contains("copy_pass_ended"), "{body}");
}

fn routes() -> Vec<Route> {
    async fn object(
        State(state): State<AppState>,
        user: CurrentUser,
        Path(id): Path<Uuid>,
    ) -> Result<StatusCode, ApiError> {
        let found: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM secrets WHERE id = $1 AND user_id = $2")
                .bind(id)
                .bind(user.id)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::Internal(e.into()))?;
        found.map(|_| StatusCode::OK).ok_or(ApiError::NotFound)
    }
    let mut routes = table();
    routes.push(Route {
        method: Method::GET,
        path: "/api/test/admin",
        access: Access::Admin,
        area: None,
        object: false,
        body_limit: NO_BODY,
        is_streamed: false,
        is_upload: false,
        sign_in_limit: false,
        is_use: true,
        handler: get(|| async { StatusCode::OK }),
    });
    routes.push(Route {
        method: Method::GET,
        path: TEST_OBJECT,
        access: Access::SignedIn,
        area: None,
        object: true,
        body_limit: NO_BODY,
        is_streamed: false,
        is_upload: false,
        sign_in_limit: false,
        is_use: true,
        handler: get(object),
    });
    routes
}

/// An object of `owner` for the object route `method path`: its URL, and a body the
/// route accepts. A system is there until the last thing returned is dropped.
/// Every object route needs an arm here.
async fn fixture_for(
    state: &AppState,
    method: &Method,
    path: &str,
    owner: Uuid,
) -> (String, Value, Option<Registration>) {
    let pool = &state.pool;
    let (url, body) = match path {
        "/api/systems/{id}/terminals"
        | "/api/systems/{id}/conversations"
        | "/api/systems/{id}/files/list"
        | "/api/systems/{id}/files/rename"
        | "/api/systems/{id}/files/folders"
        | "/api/systems/{id}/files/download"
        | "/api/systems/{id}/files/content"
        | "/api/systems/{id}/files/zip"
        | "/api/systems/{id}/files/uploads"
        | "/api/systems/{id}/files/uploads/give-up"
        | "/api/systems/{id}/terminals/{terminal}"
        | "/api/systems/{id}/setup/run"
        | "/api/systems/{id}/ports"
        | "/api/systems/{id}/editor"
        | "/api/systems/{id}/sound"
        | "/api/systems/{id}/sign-in"
        | "/api/systems/{id}/backend/wake"
        | "/api/systems/{id}/terminals/{terminal}/message"
        | "/api/systems/{id}/terminals/{terminal}/call"
        | "/api/systems/{id}/terminals/{terminal}/pictures"
        | "/api/systems/{id}/terminals/{terminal}/reading"
        | SOUND
        | ATTACH => {
            let name = Uuid::new_v4().to_string();
            let system = add_system(pool, owner, &name).await;
            // For the one that sets it up.
            sqlx::query("UPDATE systems SET setup_script = 'make' WHERE id = $1")
                .bind(system)
                .execute(pool)
                .await
                .unwrap();
            // For the one that installs what calls need.
            sqlx::query("UPDATE voice_rules SET calls = true")
                .execute(pool)
                .await
                .unwrap();
            let fake = Fake::default();
            let terminal = Uuid::new_v4();
            fake.add(terminal);
            fake.listen(false, 8250, "HTTP/1.1 200 OK\r\n\r\nSigned in");
            let caller = Caller {
                owner,
                system,
                credential: CredentialId(Uuid::new_v4()),
                state: Standing::Active,
            };
            let token = AgentToken::new(AGENT_TOKEN).unwrap();
            let live = state.hub.register(caller, wire(fake.agent()), token);
            state
                .hub
                .move_door(system, triple_c_web::updates::door::Leaf::Open);
            let url = path
                .replace("{id}", &system.0.to_string())
                .replace("{terminal}", &terminal.to_string())
                .replace("/attach", "/attach?cols=80&rows=24");
            let body = match path {
                "/api/systems/{id}/setup/run" => {
                    // Of a set-up that has only this script.
                    let set_up = Sha256::digest(br#"[[],"make"]"#);
                    let version: String = set_up.iter().map(|byte| format!("{byte:02x}")).collect();
                    json!({ "version": version })
                }
                "/api/systems/{id}/sign-in" => {
                    json!({ "address": "http://localhost:8250/oidc/callback?code=fake" })
                }
                "/api/systems/{id}/ports" => json!({ "port": 3000 }),
                "/api/systems/{id}/files/list"
                | "/api/systems/{id}/files/download"
                | "/api/systems/{id}/files/zip" => {
                    json!({ "path": "/workspace" })
                }
                "/api/systems/{id}/files/uploads" | "/api/systems/{id}/files/uploads/give-up" => {
                    json!({
                        "folder": "/workspace", "name": "a", "source": "a", "size": 1, "changed": 1
                    })
                }
                "/api/systems/{id}/files/rename" => {
                    json!({ "folder": "/workspace", "name": "a", "new": "b" })
                }
                "/api/systems/{id}/files/folders" => {
                    json!({ "folder": "/workspace", "name": "new" })
                }
                "/api/systems/{id}/editor" | "/api/systems/{id}/backend/wake" => json!({}),
                "/api/systems/{id}/terminals/{terminal}/message" => {
                    json!({ "text": "hello", "send": true })
                }
                "/api/systems/{id}/terminals/{terminal}/reading" => json!({ "on_device": true }),
                _ => json!({ "kind": "bash", "name": "work" }),
            };
            return (url, body, live.ok());
        }
        "/api/voice/readings/{reading}/{piece}" | "/api/voice/readings/{reading}/{piece}/texts" => {
            // Of a voice service that is not there, so nothing is asked for.
            let voice = ServiceVoice {
                service: Uuid::new_v4(),
                voice: "any".into(),
            };
            let kept = &state.kept_readings;
            let id = kept.add(owner, What::News, voice, &["One.".into()]);
            let url = path.replace("{reading}", &id.unwrap().to_string());
            (url.replace("{piece}", "0"), json!({}))
        }
        "/api/systems/{id}/ports/{port}" | "/api/ports/{name}/enter" => {
            let system = add_system(pool, owner, &Uuid::new_v4().to_string()).await;
            let name = PortName::random().unwrap();
            sqlx::query(
                "INSERT INTO ports (id, name, system_id, owner_id, port)
                 VALUES ($1, $2, $1, $3, 3000)",
            )
            .bind(system)
            .bind(name.as_str())
            .bind(owner)
            .execute(pool)
            .await
            .unwrap();
            let url = path
                .replace("{id}", &system.0.to_string())
                .replace("{port}", "3000")
                .replace("{name}", name.as_str());
            let asked = "not-a-real-token-00000000000000000000000000";
            (url, json!({ "asked": asked, "path": "/" }))
        }
        "/api/systems/{id}/moves"
        | "/api/systems/{id}/moves/{move}"
        | "/api/systems/{id}/moves/{move}/items"
        | "/api/systems/{id}/moves/{move}/place"
        | "/api/systems/{id}/moves/{move}/take-back" => {
            let system = add_system(pool, owner, &Uuid::new_v4().to_string()).await;
            let id = Uuid::new_v4();
            if path.contains("{move}/") {
                // One that is in its place.
                sqlx::query(
                    "INSERT INTO moves (id, system_id, owner_id, state, created_at, started_at,
                         used_at, ended_at, placed)
                     VALUES ($1, $2, $3, 'finished', now(), now(), now(), now(), '{}')",
                )
                .bind(id)
                .bind(system)
                .bind(owner)
                .execute(pool)
                .await
                .unwrap();
            }
            if path.ends_with("{move}") {
                sqlx::query(
                    "INSERT INTO moves (id, system_id, owner_id, state, code_hash, created_at)
                     VALUES ($1, $2, $3, 'waiting', $1::text::bytea, now())",
                )
                .bind(id)
                .bind(system)
                .bind(owner)
                .execute(pool)
                .await
                .unwrap();
            }
            let url = path.replace("{id}", &system.0.to_string());
            let url = url.replace("{move}", &id.to_string());
            (url, json!({}))
        }
        "/api/systems/{id}"
        | "/api/systems/{id}/disconnect"
        | "/api/systems/{id}/secrets"
        | "/api/systems/{id}/backend"
        | "/api/systems/{id}/setup"
        | "/api/systems/{id}/settings"
        | "/api/admin/systems/{id}"
        | "/api/admin/systems/{id}/stop"
        | "/api/admin/systems/{id}/update"
        | "/api/admin/systems/{id}/forget" => {
            // A name can be used once.
            let name = Uuid::new_v4().simple().to_string();
            let system = add_system(pool, owner, &name).await;
            let body = match path {
                "/api/systems/{id}/secrets" => json!({ "secret_ids": [], "version": NO_SECRETS }),
                "/api/systems/{id}/backend" => json!({ "backend_id": null }),
                "/api/systems/{id}/setup" => {
                    json!({ "repos": [], "script": "make", "version": NO_SET_UP })
                }
                "/api/systems/{id}/settings" => json!({ "settings": settings() }),
                "/api/admin/systems/{id}/update" => json!({ "even_if_in_use": true }),
                "/api/admin/systems/{id}/stop" => json!({ "even_if_updating": true }),
                // What deleting and forgetting it ask for, and nobody else looks at.
                _ => json!({ "name": name }),
            };
            (path.replace("{id}", &system.0.to_string()), body)
        }
        "/api/systems/{id}/start"
        | "/api/systems/{id}/stop"
        | "/api/systems/{id}/rebuild"
        | "/api/systems/{id}/update"
        | "/api/systems/{id}/updates" => {
            let name = Uuid::new_v4().simple().to_string();
            let system = add_system(pool, owner, &name).await;
            add_machine(pool, system).await;
            (path.replace("{id}", &system.0.to_string()), json!({}))
        }
        "/api/systems/{id}/snapshots"
        | "/api/systems/{id}/snapshots/{snapshot}"
        | "/api/systems/{id}/snapshots/{snapshot}/restore"
        | "/api/admin/systems/{id}/snapshots/{snapshot}" => {
            let name = Uuid::new_v4().simple().to_string();
            let system = add_system(pool, owner, &name).await;
            add_machine(pool, system).await;
            let snapshot = Uuid::new_v4();
            sqlx::query("INSERT INTO snapshots (id, system_id, state) VALUES ($1, $2, 'ready')")
                .bind(snapshot)
                .bind(system)
                .execute(pool)
                .await
                .unwrap();
            let url = path
                .replace("{id}", &system.0.to_string())
                .replace("{snapshot}", &snapshot.to_string());
            let body = match path.ends_with("/restore") {
                true => json!({ "name": name }),
                false => json!({ "label": "before the upgrade" }),
            };
            (url, body)
        }
        "/api/me/devices/{id}" | "/api/me/devices/{id}/test" => {
            let id = common::push::add(state, owner).await;
            let body = json!({ "needs_you": false, "ended": true });
            (path.replace("{id}", &id.to_string()), body)
        }
        "/api/notes/{id}"
        | "/api/notes/{id}/versions"
        | "/api/notes/{id}/restore"
        | "/api/notes/{id}/publish"
        | "/api/notes/{id}/decline"
        | "/api/notes/{id}/for-good" => {
            let id = Uuid::new_v4();
            let team = add_team(pool, &id.to_string(), &id.to_string(), None).await;
            // So the user is in it. More of all this in `tests/notes_page.rs`.
            sqlx::query("UPDATE users SET groups = groups || $2::text WHERE id = $1")
                .bind(owner)
                .bind(id.to_string())
                .execute(pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO notes (id, user_id, title, text, by_agent, proposed_for, created_at,
                     changed_at)
                 VALUES ($1, $2, $1::text, 'text', false, $3, now(), now())",
            )
            .bind(id)
            .bind(owner)
            .bind(team)
            .execute(pool)
            .await
            .unwrap();
            let body = match path.rsplit('/').next() {
                Some("publish" | "decline") => json!({ "version": 1, "team": team }),
                Some("{id}") if method == Method::PUT => {
                    json!({ "version": 1, "title": id.to_string(), "text": "other" })
                }
                _ => json!({ "version": 1 }),
            };
            (path.replace("{id}", &id.to_string()), body)
        }
        TEST_OBJECT | "/api/secrets/{id}" => {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO secrets (id, scope, user_id, kind, name, sealed)
                 VALUES ($1, 'user', $2, 'env', 'token', '\\x01')",
            )
            .bind(id)
            .bind(owner)
            .execute(pool)
            .await
            .unwrap();
            let body = match method {
                &Method::DELETE => json!({}),
                _ => json!({ "name": "renamed" }),
            };
            (path.replace("{id}", &id.to_string()), body)
        }
        "/api/admin/backends/{id}/users" => {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO backends (id, scope, kind, name, address, model)
                 VALUES ($1, 'global', 'ollama', $1::text, 'http://127.0.0.1:1', 'm')",
            )
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
            (path.replace("{id}", &id.to_string()), json!(null))
        }
        "/api/backends/{id}" => {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO backends (id, scope, user_id, kind, name, address, model)
                 VALUES ($1, 'user', $2, 'ollama', 'old', 'http://127.0.0.1:1', 'm')",
            )
            .bind(id)
            .bind(owner)
            .execute(pool)
            .await
            .unwrap();
            let body = match *method {
                Method::DELETE => json!({}),
                _ => json!({
                    "kind": "ollama", "name": "new", "address": "http://127.0.0.1:1",
                    "model": "m", "small_model": null,
                }),
            };
            (path.replace("{id}", &id.to_string()), body)
        }
        _ => panic!("no fixture for {path}: add one, so that its ownership check is tested"),
    };
    (url, body, None)
}

/// A machine for the system, on a platform of its own that nobody asks.
async fn add_machine(pool: &PgPool, system: SystemId) {
    sqlx::query(
        "WITH platform AS (
             INSERT INTO platforms
                 (id, name, url, sealed, node, pool, storage, bridge, template_vmid, vmid_first,
                  vmid_last, network, image, max_running_cores, max_running_memory_mib, enabled)
             VALUES ($1, $1::text, 'https://127.0.0.1:1/', '\\x01', 'node1', 'tcw', 'local',
                     'vmbr0', 9000, 8200, 8209, '{\"addressing\": \"dhcp\"}', 'image', 8, 8192, true)
             RETURNING id)
         INSERT INTO machines
             (system_id, platform_id, cores, memory_mib, data_gib, image, vmid, data_ready, wanted)
         SELECT $2, id, 1, 2048, 1, 'image', 8200, true, 'stopped' FROM platform",
    )
    .bind(Uuid::new_v4())
    .bind(system)
    .execute(pool)
    .await
    .unwrap();
}

/// `path` with every parameter replaced by a new id.
fn any_url(path: &str) -> String {
    let of_groups = [
        "/api/limits/groups",
        "/api/admin/voice/groups",
        "/api/admin/editor/groups",
    ];
    if of_groups.contains(&path) {
        return format!("{path}?group=any");
    }
    if path == "/api/backend-rules" {
        return format!("{path}?group=any");
    }
    path.split('/')
        .map(|part| match part.starts_with('{') {
            true => Uuid::new_v4().to_string(),
            false => part.into(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[tokio::test]
async fn every_route_enforces_its_access() {
    let pool = common::test_db().await;
    // Sign-in works only with a provider that answers.
    let provider = Provider::authentik().await;
    let state = common::state_with(pool.clone(), &[("TCW_OIDC_ISSUER", provider.issuer())]);
    let router = router_from(state, routes());
    let user = add_user(&pool, "user", false, &[]).await;
    let admin = add_user(&pool, "admin", true, &[]).await;
    let system = add_system(&pool, user, "box").await;
    let (credential, ..) = enrol(&pool, system).await;
    let (mut public, mut signed_in, mut admins, mut connectors) = (0, 0, 0, 0);
    let (_, program) = Client::program(&router, &pool, admin, &ALL_AREAS).await;
    let (mut in_areas, mut terminals, mut on_aws, mut of_moves) = (0, 0, 0, 0);
    let user_id = user;

    for route in routes() {
        let name = format!("{} {}", route.method, route.path);
        let url = any_url(route.path);
        // A session for each request: a route may end the one it is given.
        let by_user = Client::signed_in(&router, &pool, user).await;
        let by_admin = Client::signed_in(&router, &pool, admin).await;
        // One that the route accepts: a handler that refuses who is no admin, on a
        // route that lets everybody in, would else be hidden by a bad request.
        let body = body_for(&route.method, route.path);
        let status = async |client: Client| {
            let reply = client
                .send(route.method.clone(), &url, Some(body.clone()))
                .await;
            not_of_a_copy(&reply);
            reply.status
        };
        // Reached its handler, and that worked: a broken route proves nothing.
        let served = |status: StatusCode| {
            let refused = [
                StatusCode::UNAUTHORIZED,
                StatusCode::FORBIDDEN,
                StatusCode::METHOD_NOT_ALLOWED,
            ];
            !refused.contains(&status) && !status.is_server_error()
        };

        let anonymous = status(Client::anonymous(&router)).await;
        let user = status(by_user).await;
        match route.access {
            Access::Public => {
                assert!(served(anonymous), "{name}: {anonymous}");
                public += 1;
            }
            Access::SignedIn => {
                assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "{name}");
                assert!(served(user), "{name}: {user}");
                signed_in += 1;
            }
            Access::Admin => {
                assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "{name}");
                assert_eq!(user, StatusCode::FORBIDDEN, "{name}");
                let admin = status(by_admin).await;
                assert!(served(admin), "{name}: {admin}");
                admins += 1;
            }
            Access::Connector => {
                assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "{name}");
                // No session is any use here.
                assert_eq!(user, StatusCode::UNAUTHORIZED, "{name}");
                let admin = status(by_admin).await;
                assert_eq!(admin, StatusCode::UNAUTHORIZED, "{name}");
                assert_eq!((&route.method, &*url), (&Method::GET, "/connect"));
                let machine = with_credential(&credential);
                let machine = connect(&router, "192.0.2.7", &machine).await.status;
                assert!(served(machine), "{name}: {machine}");
                connectors += 1;
            }
            Access::Terminal => {
                // More of it in `tests/mcp.rs`. A browser is refused as one.
                assert_eq!(anonymous, StatusCode::FORBIDDEN, "{name}");
                assert_eq!(user, StatusCode::FORBIDDEN, "{name}");
                assert_eq!((&route.method, &*url), (&Method::POST, "/mcp"));
                let agent = Agent::on(&router, &pool, user_id, system, Utc::now()).await;
                let agent = agent.ask("ping", json!({})).await.status;
                assert!(served(agent), "{name}: {agent}");
                terminals += 1;
            }
            Access::AwsCredentials => {
                // More of it in `tests/bedrock.rs`.
                assert_eq!(anonymous, StatusCode::FORBIDDEN, "{name}");
                assert_eq!(user, StatusCode::FORBIDDEN, "{name}");
                assert_eq!((&route.method, &*url), (&Method::GET, "/aws-credentials"));
                on_aws += 1;
            }
            Access::MoveCode | Access::Move => {
                // More of it in `tests/moves.rs`. A browser is refused as one.
                assert_eq!(anonymous, StatusCode::FORBIDDEN, "{name}");
                assert_eq!(user, StatusCode::FORBIDDEN, "{name}");
                let admin = status(by_admin).await;
                assert_eq!(admin, StatusCode::FORBIDDEN, "{name}");
                // Each in a system of its own, since some end the move.
                let system = add_system(&pool, user_id, &name).await;
                let owner = Client::signed_in(&router, &pool, user_id).await;
                let app = match route.access {
                    Access::MoveCode => App::with(&router, &new_code(&owner, system).await),
                    _ => App::started(&router, &owner, system).await,
                };
                let app = app.send(route.method.clone(), &url).await.status;
                // The others need a system that answers: see `tests/moves_sending.rs`. That the
                // pass is no use elsewhere is below.
                let is_let_in = match route.path {
                    "/api/move" => app.is_success(),
                    _ => ![401, 403, 405].contains(&app.as_u16()),
                };
                assert!(is_let_in, "{name}: {app}");
                of_moves += 1;
            }
            Access::Token => {
                assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "{name}");
                assert_eq!(user, StatusCode::UNAUTHORIZED, "{name}");
                let admin = status(by_admin).await;
                assert_eq!(admin, StatusCode::UNAUTHORIZED, "{name}");
            }
        }
        // A token of all areas is let in where there is one, and the handler can
        // do with it. `tests/tokens.rs` says which area each route is in.
        let mut body = body.clone();
        if body["scope"] == "user" {
            body["scope"] = "global".into();
        }
        let reply = program.send(route.method.clone(), &url, Some(body)).await;
        match route.area.is_some() || route.access == Access::Token {
            true => {
                assert!(served(reply.status), "{name}: {}", reply.text());
                assert_ne!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{name}");
                in_areas += 1;
            }
            false => assert!(!served(reply.status), "{name}: {}", reply.status),
        }
        assert!(
            route.object
                || route.access == Access::Admin
                || !route.path.contains('{')
                // It is an admin's, for whoever has it by a rule: see `tests/speaking.rs`.
                || route.path == "/api/voice/services/{id}/voices"
                // Its numbers are those of the move that the pass is for.
                || route.access == Access::Move,
            "{name} names something: mark it `object`, so that its ownership check is tested"
        );
    }
    assert_eq!((terminals, on_aws, of_moves), (1, 1, 12));
    assert!(public > 0 && signed_in > 0 && admins > 0 && connectors > 0 && in_areas > 30);

    common::drop_test_db(pool).await;
}

/// Neither with a code nor with a pass, whatever way they are sent. And no other secret opens
/// what they do.
#[tokio::test]
async fn what_the_desktop_app_has_opens_its_own_move_and_nothing_else() {
    let pool = common::test_db().await;
    let mut state = common::state_with(pool.clone(), &[BASE]);
    // An admin's, who could do most with a session.
    let root = add_user(&pool, "root", true, &[]).await;
    let system = add_system(&pool, root, "box").await;
    let other = add_system(&pool, root, "other").await;
    let router = router_from(state.clone(), routes());
    let client = Client::signed_in(&router, &pool, root).await;
    let code = App::with(&router, &new_code(&client, other).await);
    let pass = App::started(&router, &client, system).await;
    let (_, program) = Client::program(&router, &pool, root, &ALL_AREAS).await;
    let (credential, ..) = enrol(&pool, system).await;
    let agent = Agent::on(&router, &pool, root, system, Utc::now()).await;
    let count = async |table: &str| -> i64 {
        let count = sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}"));
        sqlx::query_scalar(count).fetch_one(&pool).await.unwrap()
    };
    let before = (count("activity").await, count("systems").await);
    let refused = [
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::METHOD_NOT_ALLOWED,
    ];
    let (mut walked, mut own) = (0, 0);
    for route in routes() {
        let name = format!("{} {}", route.method, route.path);
        // Each refusal counts for whoever sent it.
        state.token_limit = Default::default();
        state.connect_limit = Default::default();
        state.agent_limit = Default::default();
        state.aws_limit = Default::default();
        state.move_limit = Default::default();
        let router = router_from(state.clone(), routes());
        let url = any_url(route.path);
        // Also in its own system.
        let of_its_own = route.path.replace("{id}", &system.0.to_string());
        if !matches!(route.access, Access::MoveCode | Access::Move) {
            for app in [&code, &pass] {
                for url in [&*url, &any_url(&of_its_own)] {
                    let request = app.request(route.method.clone(), url);
                    let reply = send(&router, request).await;
                    not_of_a_copy(&reply);
                    let status = reply.status;
                    assert!(refused.contains(&status), "{name}: {status}");
                    // As systems and their agents prove themselves.
                    for scheme in ["Triple-C", "Triple-C-Enrol"] {
                        let mut request = app.request(route.method.clone(), url);
                        let value = format!("{scheme} {}", app.secret).parse().unwrap();
                        let headers = request.headers_mut();
                        headers.insert(header::AUTHORIZATION, value);
                        let status = send(&router, request).await.status;
                        assert!(refused.contains(&status), "{name}: {status}");
                    }
                }
                if route.access != Access::Public {
                    // As a session.
                    let mut client = Client::anonymous(&router);
                    client.token = Some(app.secret.clone());
                    let status = client.send(route.method.clone(), &url, None).await.status;
                    assert!(refused.contains(&status), "{name}: {status}");
                }
            }
            walked += 1;
            continue;
        }
        own += 1;
        // The other of the two is refused as well.
        let wrong = match route.access {
            Access::MoveCode => &pass.secret,
            _ => &code.secret,
        };
        let session = client.token.clone().unwrap();
        for secret in [
            wrong,
            &session,
            program.api_token.as_ref().unwrap(),
            &credential,
            &agent.credential,
        ] {
            let app = App::with(&router, secret);
            let status = app.send(route.method.clone(), &url).await.status;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{name}");
        }
    }
    assert!(walked > 150 && own == 12, "{walked} {own}");
    assert_eq!(
        (count("activity").await, count("systems").await),
        before,
        "something was done"
    );
    // Both are still good for what they are for.
    assert!(pass.is_let_in().await);
    assert_eq!(code.start().await.status, StatusCode::CREATED);
    common::drop_test_db(pool).await;
}

/// A page was opened by one, and somebody else has signed in since: nothing of it is done
/// or shown for the other.
#[tokio::test]
async fn a_page_of_one_account_is_no_use_with_the_session_of_another() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", true, &[]).await;
    let bob = add_user(&pool, "bob", true, &[]).await;
    let mut routes = table();
    routes.retain(|route| matches!(route.access, Access::SignedIn | Access::Admin));
    assert!(routes.len() > 100);
    let named: Vec<_> = routes
        .iter()
        .map(|route| (route.method.clone(), route.path))
        .collect();
    for route in &mut routes {
        let method = route.method.clone().try_into().unwrap();
        route.handler = on(method, || async { StatusCode::OK });
    }
    let state = common::state(pool.clone());
    let router = router_from(state.clone(), routes);
    let client = Client::signed_in(&router, &pool, bob).await;
    let ask = async |method: &Method, url: &str, account: &str| {
        let request = client.request(method.clone(), url);
        let request = request.header("x-account", account);
        send(&router, request.body(Body::empty()).unwrap()).await
    };
    for (method, path) in named {
        let url = any_url(path);
        // Each answer says whose it is.
        let reply = client.send(method.clone(), &url, None).await;
        assert_eq!(reply.status, StatusCode::OK, "{method} {path}");
        assert_eq!(reply.headers["x-account"], *bob.to_string(), "{path}");
        let own = ask(&method, &url, &bob.to_string()).await;
        assert_eq!(own.status, StatusCode::OK, "{method} {path}");
        for other in [&*ann.to_string(), "", "bob"] {
            let reply = ask(&method, &url, other).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {path}");
            assert_eq!(reply.json()["code"], "other_account", "{method} {path}");
            assert!(!reply.headers.contains_key("x-account"));
        }
    }

    // With the real handler.
    let router = triple_c_web::routes::router(state);
    let client = Client::signed_in(&router, &pool, bob).await;
    let mine = client.get("/api/me/settings").await.json();
    let mut settings = mine["settings"].clone();
    settings["instructions"] = "Of Ann.".into();
    let body = json!({ "settings": settings, "version": mine["version"] });
    let save = async |account: Uuid| {
        let request = client.request(Method::PUT, "/api/me/settings");
        let request = request.header("x-account", account.to_string());
        let request = request.header(header::CONTENT_TYPE, "application/json");
        let request = request.body(Body::from(body.to_string())).unwrap();
        send(&router, request).await.status
    };
    assert_eq!(save(ann).await, StatusCode::UNAUTHORIZED);
    assert_eq!(client.get("/api/me/settings").await.json(), mine);
    assert_eq!(save(bob).await, StatusCode::NO_CONTENT);

    // A refusal names the caller's own account too, and never the owner's.
    let system = add_system(&pool, ann, "box").await;
    let cat = add_user(&pool, "cat", false, &[]).await;
    let cats = Client::signed_in(&router, &pool, cat).await;
    for (client, own) in [(&client, bob), (&cats, cat)] {
        for path in [
            format!("/api/systems/{}", system.0),
            any_url("/api/systems/{id}"),
        ] {
            let reply = client.get(&path).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND);
            let told: Vec<_> = reply.headers.get_all("x-account").iter().collect();
            assert_eq!(told, [&*own.to_string()], "{path}");
        }
    }
    // Who is not let in at all is told none.
    let reply = cats.get("/api/users").await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(!reply.headers.contains_key("x-account"));
    let reply = Client::anonymous(&router).get("/api/me").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert!(!reply.headers.contains_key("x-account"));
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn every_object_route_hides_other_peoples_objects() {
    let pool = common::test_db().await;
    let mut state = common::state_with(pool.clone(), &[BASE]);
    let a = add_user(&pool, "a", false, &[]).await;
    let b = add_user(&pool, "b", false, &[]).await;
    let mut walked = 0;

    for route in routes().into_iter().filter(|route| route.object) {
        // Nobody may change this much in a minute.
        state.activity_limit = Default::default();
        let router = router_from(state.clone(), routes());
        let name = format!("{} {}", route.method, route.path);
        let (url, body, _live) = fixture_for(&state, &route.method, route.path, a).await;
        let by_a = Client::signed_in(&router, &pool, a).await;
        let by_b = Client::signed_in(&router, &pool, b).await;

        let reply = by_b
            .send(route.method.clone(), &url, Some(body.clone()))
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{name} as another");
        // The owner reaches it, so the 404 was not for a wrong URL.
        let is_put = route.method == Method::PUT;
        let is_get = route.method == Method::GET;
        let reply = by_a.send(route.method, &url, Some(body)).await;
        let is_reached = match route.path {
            ATTACH | SOUND => reply.status == ADMITTED,
            // Nothing is sent from a test.
            "/api/me/devices/{id}/test" => reply.text().contains("could not be reached"),
            // It is off, which is said only to whom it belongs.
            "/api/systems/{id}/update" => reply.text().contains("Start it first"),
            "/api/voice/readings/{reading}/{piece}" => reply.text().contains("gone"),
            // The system has to be asked, and is not there.
            "/api/systems/{id}/moves/{move}/items" => reply.text().contains("not_connected"),
            // It is in its place already.
            "/api/systems/{id}/moves/{move}/place" => reply.text().contains("\"placed\""),
            // Without a link, which its owner alone is told.
            "/api/systems/{id}/files/content" => reply.text().contains("link_over"),
            "/api/systems/{id}/files/zip" if is_get => reply.text().contains("link_over"),
            // More than JSON belongs into a piece.
            "/api/systems/{id}/files/uploads" if is_put => reply.text().contains("line of JSON"),
            // It takes no JSON.
            "/api/systems/{id}/terminals/{terminal}/pictures" => {
                reply.status == StatusCode::UNSUPPORTED_MEDIA_TYPE
            }
            _ => reply.status.is_success(),
        };
        assert!(is_reached, "{name}: {}", reply.status);
        walked += 1;
    }
    assert!(walked > 0);

    common::drop_test_db(pool).await;
}

/// Each setting, none of them set.
fn settings() -> Value {
    json!(Values::default())
}

/// A body that the route accepts, for those that name nobody's object.
fn body_for(method: &Method, path: &str) -> Value {
    match (method.as_str(), path) {
        ("PUT", "/api/users/{id}/blocked") => json!({ "blocked": true }),
        ("POST", "/api/admin/systems/{id}/stop") => json!({}),
        ("POST", "/api/me/devices") => json!({
            "subscription": common::push::Device::new("https://updates.push.services.mozilla.com/x")
                .subscription(),
            "needs_you": true, "ended": true,
        }),
        ("PUT", "/api/backend-rules") => json!({
            "name": Uuid::new_v4().to_string(), "backends": [], "own_backends": true,
            "own_keys": true, "claude_login": true,
        }),
        ("PUT", "/api/limits/groups") => json!({
            "max_systems": 1, "max_cores": 1, "max_memory_mib": 1, "max_data_gib": 1,
            "sizes": null, "name": null,
        }),
        ("PUT", "/api/limits" | "/api/users/{id}/limits") => json!({
            "max_systems": 1, "max_cores": 1, "max_memory_mib": 1, "max_data_gib": 1,
            "sizes": null,
        }),
        ("POST" | "PUT", "/api/teams" | "/api/teams/{id}") => {
            json!({ "name": "New", "oidc_group": "new" })
        }
        ("POST", "/api/secrets") => {
            let value = json!({ "env": { "variable": "NOTE", "value": "a" } });
            json!({ "scope": "user", "name": "New", "value": value })
        }
        ("POST", "/api/secrets/several") => {
            json!({ "scope": "user", "variables": [{ "variable": "A", "value": "a" }] })
        }
        ("DELETE", "/api/teams/{id}/notes") => json!({ "name": "any" }),
        ("POST", "/api/notes") => json!({ "title": "New", "text": "text" }),
        ("POST", "/api/backends") => json!({
            "scope": "user", "kind": "ollama", "name": "New", "address": "http://127.0.0.1:1",
            "model": "m",
        }),
        ("PUT", "/api/me/voice") => json!({ "language": "de" }),
        ("PUT", "/api/me/voice/speaker") => json!({ "device": Uuid::new_v4(), "speaks": true }),
        ("POST", "/api/voice/announcements") => json!({ "device": Uuid::new_v4(), "of": [] }),
        ("PUT", "/api/me/voice/told") => {
            json!({ "service": Uuid::new_v4(), "told": Uuid::new_v4() })
        }
        ("POST", "/api/voice/try") => json!({ "service": Uuid::new_v4(), "voice": "any" }),
        ("POST" | "PUT", "/api/admin/voice/services" | "/api/admin/voice/services/{id}") => json!({
            "kind": "elevenlabs", "name": "New", "region": "global", "model": "any",
            "no_logging": false, "key": "not-a-real-key",
        }),
        ("PUT", "/api/admin/voice/everybody" | "/api/admin/voice/groups") => {
            json!({ "dictation": true })
        }
        ("PUT", "/api/admin/editor/everybody" | "/api/admin/editor/groups") => {
            json!({ "allowed": false })
        }
        ("PUT", "/api/me/settings") => json!({ "settings": settings() }),
        ("PUT", "/api/settings") => {
            json!({ "settings": settings(), "max_permission_mode": null })
        }
        ("POST", "/api/tokens") => json!({
            "name": "New", "areas": [{ "area": "teams", "change": true }], "days": 1,
        }),
        ("POST", "/api/systems") => json!({ "name": "new", "size_id": Uuid::new_v4() }),
        ("POST" | "PUT", "/api/platforms" | "/api/platforms/{id}") => json!({
            "name": "New", "url": "https://127.0.0.1:1", "node": "pve", "pool": "tcw",
            "token": "tcw@pve!web=feedc0de-0000-4000-8000-fa4efa4efa4e", "storage": "local",
            "bridge": "vmbr0", "template_vmid": 9000, "vmid_first": 8200, "vmid_last": 8209,
            "network": { "addressing": "dhcp" }, "image": "image", "max_running_cores": 1,
            "max_running_memory_mib": 1, "max_data_gib": null,
        }),
        // Of a platform that is not there, so that AWS is not asked.
        ("POST", "/api/platforms/aws/offers") => {
            json!({ "region": "us-west-2", "platform": Uuid::new_v4() })
        }
        ("POST", "/api/platforms/{id}/sizes") => {
            json!({ "name": "New", "cores": 1, "memory_mib": 2048, "data_gib": 1 })
        }
        ("PUT", "/api/platforms/{id}/known-warnings") => json!({ "text": "x", "known": true }),
        ("PUT", "/api/update-window") => window(),
        ("PUT", "/api/admin/update-windows/everybody") => {
            json!({ "window": window(), "enforced": false })
        }
        ("POST", "/api/admin/emergencies") => {
            json!({ "reason": "New", "systems": null, "notice_minutes": 15 })
        }
        ("POST", "/api/admin/systems/{id}/update") => json!({ "even_if_in_use": true }),
        _ => json!({}),
    }
}

fn window() -> Value {
    json!({ "days": [6, 7], "starts": "03:00", "minutes": 120, "zone": "Europe/Berlin" })
}

/// The routes that are not GET and do not spend the limit on changes.
const NOT_LIMITED: [&str; 29] = [
    // Nothing is changed by it, and it has a limit of its own: see `tests/voice.rs`.
    "POST /api/voice/transcriptions",
    // The same: see `tests/reading.rs`. The page that speaks asks for them by itself.
    "POST /api/voice/announcements",
    "POST /api/systems/{id}/terminals/{terminal}/reading",
    // And these: see `tests/speaking.rs`. What costs something has a limit for each month.
    "POST /api/voice/try",
    "POST /api/voice/readings/{reading}/{piece}",
    "POST /api/voice/readings/{reading}/{piece}/texts",
    "POST /api/admin/voice/services/{id}/test",
    // A page asks for it by itself, for each tab: 60 a minute, see `tests/ports.rs`. It is
    // in the log only once in 10 minutes.
    "POST /api/ports/{name}/enter",
    // The same: see `tests/waking.rs`.
    "POST /api/systems/{id}/backend/wake",
    // The first changes nothing, and the others only what is in the owner's system. They have
    // 120 a minute together, and are in the log once in 10 minutes: see `tests/files.rs`.
    // Pieces have 2400, and each whole file is in the log: see `tests/uploads.rs`. The last
    // only looks at a file: see `tests/downloads.rs`.
    "POST /api/systems/{id}/files/list",
    "POST /api/systems/{id}/files/rename",
    "POST /api/systems/{id}/files/folders",
    "POST /api/systems/{id}/files/uploads",
    "PUT /api/systems/{id}/files/uploads",
    "POST /api/systems/{id}/files/uploads/give-up",
    "POST /api/systems/{id}/files/download",
    "POST /api/systems/{id}/files/zip",
    // An agent in a terminal is no user, and has the limits in `NotesLimit`: see
    // `tests/mcp.rs` and `tests/notes.rs`.
    "POST /mcp",
    // The desktop app is no user. Each of these can be done once for each code, which spent
    // the limit when it was made.
    "POST /api/move",
    "POST /api/move/finish",
    "DELETE /api/move",
    // And these are what it is for: they have the limit of a pass, and none of them can do
    // more than one copy into one system.
    "PUT /api/move/plan",
    "POST /api/move/bundles/{bundle}",
    "PUT /api/move/bundles/{bundle}/{offset}",
    "POST /api/move/bundles/{bundle}/unpack",
    "POST /api/move/place",
    // It changes nothing, and has that limit too. The names are in the body, as nothing on the
    // way is to write them down.
    "POST /api/move/look",
    // Every page sends it, and it changes when a device was seen. It adds to the log
    // only as it removes a device of somebody else, which spent the limit.
    "POST /api/me/devices/visit",
    // It ends the session that it needs, and sign-ins have a limit of their own.
    "POST /api/sign-out",
];

/// Each adds to the activity log, which is kept for a year, or costs work.
#[tokio::test]
async fn every_change_is_limited() {
    let pool = common::test_db().await;
    let state = common::state_with(pool.clone(), &[BASE]);
    let router = router_from(state.clone(), table());
    let mut walked = 0;

    for route in table() {
        let name = format!("{} {}", route.method, route.path);
        if route.method == Method::GET || NOT_LIMITED.contains(&&*name) {
            continue;
        }
        assert!(
            matches!(route.access, Access::SignedIn | Access::Admin),
            "{name} changes something for somebody who is no user: limit it in another way, and \
             name it in `NOT_LIMITED` with the reason"
        );
        let turn = AtomicUsize::new(0);
        // Everybody has a limit of their own.
        let user = add_user(&pool, &name, true, &[]).await;
        let client = Client::signed_in(&router, &pool, user).await;
        let other = async || {
            let path = format!("/api/users/{}/limits", Uuid::new_v4());
            client.send(Method::DELETE, &path, None).await.status
        };
        let this = async || {
            // Of theirs, and another each time, since it may be gone then.
            let names_a_system = route.path.starts_with("/api/admin/systems/{id}");
            let (url, body, _live) = match route.object || names_a_system {
                true => fixture_for(&state, &route.method, route.path, user).await,
                false => {
                    let mut body = body_for(&route.method, route.path);
                    // The same again would be no change.
                    if body["max_cores"].is_number() {
                        body["max_cores"] = turn.fetch_add(1, Ordering::SeqCst).into();
                    }
                    if route.path.starts_with("/api/admin/voice/") {
                        body["version"] = json!(null);
                        sqlx::query(
                            "INSERT INTO voice_rules VALUES ('any', false) ON CONFLICT (oidc_group)
                             DO UPDATE SET dictation = false",
                        )
                        .execute(&pool)
                        .await
                        .unwrap();
                        sqlx::query("UPDATE voice_rules SET dictation = false")
                            .execute(&pool)
                            .await
                            .unwrap();
                    }
                    if route.path.starts_with("/api/admin/editor/") {
                        body["version"] = json!(null);
                        sqlx::query(
                            "INSERT INTO editor_rules VALUES ('any', true) ON CONFLICT (oidc_group)
                             DO NOTHING",
                        )
                        .execute(&pool)
                        .await
                        .unwrap();
                        sqlx::query("UPDATE editor_rules SET allowed = true")
                            .execute(&pool)
                            .await
                            .unwrap();
                    }
                    if name == "DELETE /api/limits/groups" {
                        sqlx::query(
                            "INSERT INTO group_limits VALUES ('any', NULL, 1, 1, 1, 1, NULL)
                             ON CONFLICT DO NOTHING",
                        )
                        .execute(&pool)
                        .await
                        .unwrap();
                    }
                    if name == "DELETE /api/backend-rules" {
                        sqlx::query(
                            "INSERT INTO backend_rules
                                 (oidc_group, own_backends, own_keys, claude_login)
                             VALUES ('any', true, true, true) ON CONFLICT DO NOTHING",
                        )
                        .execute(&pool)
                        .await
                        .unwrap();
                    }
                    (any_url(route.path), body, None)
                }
            };
            client.send(route.method.clone(), &url, Some(body)).await
        };

        for _ in 0..29 {
            assert_eq!(other().await, StatusCode::NOT_FOUND, "{name}");
        }
        // The last one that is allowed: it has to be counted.
        let reply = this().await;
        assert_ne!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{name}");
        assert!(!reply.status.is_server_error(), "{name}: {}", reply.status);
        assert_eq!(other().await, StatusCode::TOO_MANY_REQUESTS, "{name}");
        let count = async || -> i64 {
            let count = sqlx::query_scalar("SELECT count(*) FROM activity");
            count.fetch_one(&pool).await.unwrap()
        };
        let recorded = count().await;
        let reply = this().await;
        assert_eq!(
            reply.status,
            StatusCode::TOO_MANY_REQUESTS,
            "{name} does not spend `activity_limit.change`, or needs a body in `body_for`: {}",
            reply.text()
        );
        assert!(reply.headers.contains_key(header::RETRY_AFTER), "{name}");
        assert_eq!(count().await, recorded, "{name}");
        walked += 1;
    }
    assert!(walked > 15, "{walked}");
    let there: Vec<String> = table()
        .iter()
        .map(|route| format!("{} {}", route.method, route.path))
        .collect();
    for name in NOT_LIMITED {
        assert!(there.iter().any(|route| route == name), "{name} is gone");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn methods_on_one_path_keep_their_own_access() {
    let pool = common::test_db().await;
    let route = |method, access, handler| Route {
        method,
        path: "/api/things",
        access,
        area: None,
        object: false,
        body_limit: NO_BODY,
        is_streamed: false,
        is_upload: false,
        sign_in_limit: false,
        is_use: true,
        handler,
    };
    let ok = || async { StatusCode::OK };
    let router = router_from(
        common::state(pool.clone()),
        vec![
            route(Method::GET, Access::SignedIn, get(ok)),
            route(Method::POST, Access::Admin, post(ok)),
            // More than was declared: a second method and a catch-all.
            route(
                Method::DELETE,
                Access::Public,
                delete(ok).put(ok).fallback(ok),
            ),
        ],
    );
    let user = add_user(&pool, "user", false, &[]).await;
    let user = Client::signed_in(&router, &pool, user).await;
    let anonymous = Client::anonymous(&router);

    for (client, method, status) in [
        (&anonymous, Method::GET, StatusCode::UNAUTHORIZED),
        (&anonymous, Method::HEAD, StatusCode::UNAUTHORIZED),
        (&anonymous, Method::POST, StatusCode::UNAUTHORIZED),
        (&anonymous, Method::DELETE, StatusCode::OK),
        (&user, Method::GET, StatusCode::OK),
        (&user, Method::HEAD, StatusCode::OK),
        (&user, Method::POST, StatusCode::FORBIDDEN),
        (&user, Method::PUT, StatusCode::METHOD_NOT_ALLOWED),
        (&user, Method::OPTIONS, StatusCode::METHOD_NOT_ALLOWED),
    ] {
        let reply = client.send(method.clone(), "/api/things", None).await;
        assert_eq!(reply.status, status, "{method}");
    }

    common::drop_test_db(pool).await;
}

/// Whether the session is valid at `at`. Asking counts as using it.
async fn valid(pool: &PgPool, token: &session::SessionToken, at: DateTime<Utc>) -> bool {
    valid_for(pool, token, TimeDelta::days(7), at).await
}

/// As [`valid`], with sessions that last `max_age`.
async fn valid_for(
    pool: &PgPool,
    token: &session::SessionToken,
    max_age: TimeDelta,
    at: DateTime<Utc>,
) -> bool {
    let found = session::lookup(pool, token, max_age, at).await.unwrap();
    found.is_some()
}

/// What the page does by itself keeps nobody signed in. Everything else does.
#[tokio::test]
async fn exactly_these_routes_are_no_use_of_a_session() {
    let pool = common::test_db().await;
    let root = add_user(&pool, "root", true, &[]).await;
    let mut routes = table();
    routes.retain(|route| matches!(route.access, Access::SignedIn | Access::Admin));
    let named: Vec<_> = routes
        .iter()
        .map(|route| (route.method.clone(), route.path))
        .collect();
    for route in &mut routes {
        // Only what is done around the handler is of interest.
        let method = route.method.clone().try_into().unwrap();
        route.handler = on(method, || async { StatusCode::OK });
    }
    let router = router_from(common::state(pool.clone()), routes);
    let client = Client::signed_in(&router, &pool, root).await;

    let mut no_use = Vec::new();
    for (method, path) in named {
        sqlx::query("UPDATE sessions SET last_seen_at = now() - interval '1 hour'")
            .execute(&pool)
            .await
            .unwrap();
        let reply = client.send(method.clone(), &any_url(path), None).await;
        assert_eq!(reply.status, StatusCode::OK, "{method} {path}");
        let is_use: bool =
            sqlx::query_scalar("SELECT last_seen_at > now() - interval '1 minute' FROM sessions")
                .fetch_one(&pool)
                .await
                .unwrap();
        if !is_use {
            no_use.push(format!("{method} {path}"));
        }
    }

    let expected = [
        "GET /api/me",
        "GET /api/agents",
        "POST /api/me/devices/visit",
        "POST /api/voice/announcements",
        "GET /api/systems",
        "GET /api/systems/{id}",
        "GET /api/systems/{id}/snapshots",
        "GET /api/systems/{id}/updates",
        "GET /api/emergencies",
        "GET /api/systems/{id}/setup",
        "POST /api/systems/{id}/backend/wake",
        "GET /api/systems/{id}/terminals",
        "GET /api/systems/{id}/terminals/{terminal}/attach",
        "GET /api/systems/{id}/terminals/{terminal}/sound",
        "GET /api/systems/{id}/sound",
        "GET /api/systems/{id}/ports",
        "GET /api/systems/{id}/moves",
        "GET /api/systems/{id}/editor",
        "POST /api/ports/{name}/enter",
    ];
    assert_eq!(no_use, expected);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn session_expires_after_12_hours_idle() {
    let pool = common::test_db().await;
    let user = add_user(&pool, "user", false, &[]).await;
    let start = Utc::now();
    let idle = TimeDelta::hours(12);
    let moment = TimeDelta::milliseconds(1);

    let token = session::create(&pool, user, start).await.unwrap();
    assert!(!valid(&pool, &token, start + idle).await);
    // Use just before the limit starts the 12 hours again.
    let used = start + idle - moment;
    assert!(valid(&pool, &token, used).await);
    assert!(valid(&pool, &token, used + idle - moment).await);
    assert!(!valid(&pool, &token, used + idle - moment + idle).await);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn session_expires_at_its_maximum_age_even_if_active() {
    let pool = common::test_db().await;
    let user = add_user(&pool, "user", false, &[]).await;
    let start = Utc::now();

    for hours in [2, 24, 168] {
        let max_age = TimeDelta::hours(hours);
        let end = start + max_age;
        let token = session::create(&pool, user, start).await.unwrap();
        let mut at = start;
        while at < end {
            assert!(valid_for(&pool, &token, max_age, at).await, "{at}");
            at += TimeDelta::hours(1);
        }
        let last = end - TimeDelta::milliseconds(1);
        assert!(valid_for(&pool, &token, max_age, last).await);
        assert!(!valid_for(&pool, &token, max_age, end).await);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn the_setting_applies_to_sessions_that_are_already_open() {
    let pool = common::test_db().await;
    let user = add_user(&pool, "user", false, &[]).await;
    let service = |hours| {
        let settings = [("TCW_SESSION_MAX_HOURS", hours)];
        router(common::state_with(pool.clone(), &settings))
    };
    let client = Client::signed_in(&service("24"), &pool, user).await;
    let cookie = format!("{COOKIE}={}", client.token.unwrap());
    let headers = [("cookie", &*cookie), ("origin", ORIGIN)];
    let status = async |hours, method, path| {
        let reply = send(&service(hours), request(method, path, &headers)).await;
        reply.status
    };
    sqlx::query("UPDATE sessions SET created_at = created_at - interval '3 hours'")
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(status("4", Method::GET, "/api/me").await, StatusCode::OK);
    let refused = status("3", Method::GET, "/api/me").await;
    assert_eq!(refused, StatusCode::UNAUTHORIZED);
    // Without the setting it is a day.
    assert_eq!(status("", Method::GET, "/api/me").await, StatusCode::OK);
    sqlx::query("UPDATE sessions SET created_at = created_at - interval '21 hours'")
        .execute(&pool)
        .await
        .unwrap();
    let refused = status("", Method::GET, "/api/me").await;
    assert_eq!(refused, StatusCode::UNAUTHORIZED);
    assert_eq!(status("25", Method::GET, "/api/me").await, StatusCode::OK);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn use_is_noted_at_most_once_a_minute() {
    let pool = common::test_db().await;
    let user = add_user(&pool, "user", false, &[]).await;
    let start = Utc::now();
    let token = session::create(&pool, user, start).await.unwrap();
    let mut seen = Vec::new();

    for seconds in [0, 59, 60, 119, 120] {
        let at = start + TimeDelta::seconds(seconds);
        assert!(valid(&pool, &token, at).await);
        let last: DateTime<Utc> = sqlx::query_scalar("SELECT last_seen_at FROM sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
        // Rounded: the database keeps microseconds.
        seen.push((last - start).as_seconds_f64().round() as i64);
    }

    assert_eq!(seen, [0, 0, 60, 60, 120]);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn pruning_removes_only_expired_sessions() {
    let pool = common::test_db().await;
    let user = add_user(&pool, "user", false, &[]).await;
    let now = Utc::now();
    let live = session::create(&pool, user, now).await.unwrap();
    session::create(&pool, user, now - TimeDelta::hours(12))
        .await
        .unwrap();
    let max_age = TimeDelta::hours(48);
    let old = session::create(&pool, user, now - max_age).await.unwrap();
    sqlx::query("UPDATE sessions SET last_seen_at = $1 WHERE created_at < $1 - interval '1 day'")
        .bind(now)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!valid_for(&pool, &old, max_age, now).await);

    let longer = max_age + TimeDelta::hours(1);
    assert_eq!(session::prune(&pool, longer, now).await.unwrap(), 1);
    assert_eq!(session::prune(&pool, max_age, now).await.unwrap(), 1);
    assert!(valid(&pool, &live, now).await);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn me_shows_the_signed_in_user() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let id = add_user(&pool, "ann", true, &["admins", "ops"]).await;

    let reply = Client::signed_in(&router, &pool, id)
        .await
        .get("/api/me")
        .await;

    assert_eq!(reply.status, StatusCode::OK);
    let expected = json!({
        "id": id,
        "label": "ann@example.com",
        "email": "ann@example.com",
        "is_admin": true,
        "groups": ["admins", "ops"],
        "proposals": 0,
        "extension": { "chromium": null, "firefox": null },
        "wakes_backends": false,
    });
    assert_eq!(reply.json(), expected);

    // Each where the setting says.
    let link = "https://store.example/chromium";
    let settings = [
        ("TCW_EXTENSION_CHROMIUM_URL", link),
        ("TCW_WAKE_SOCKET", "/run/wake.sock"),
    ];
    let router = triple_c_web::routes::router(common::state_with(pool.clone(), &settings));
    let client = Client::signed_in(&router, &pool, id).await;
    let me = client.get("/api/me").await.json();
    assert_eq!(
        me["extension"],
        json!({ "chromium": link, "firefox": null })
    );
    assert_eq!(me["wakes_backends"], true);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn sign_out_ends_only_this_session() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let user = add_user(&pool, "user", false, &[]).await;
    let this = Client::signed_in(&router, &pool, user).await;
    let other = Client::signed_in(&router, &pool, user).await;

    let reply = this.send(Method::POST, "/api/sign-out", None).await;

    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(
        reply.headers[header::SET_COOKIE],
        "__Host-tcw=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0; Secure"
    );
    assert_eq!(this.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(other.get("/api/me").await.status, StatusCode::OK);
    let entries = triple_c_web::activity::list(&pool, None, 10).await.unwrap();
    let [entry] = &entries[..] else {
        panic!("{entries:?}")
    };
    assert_eq!(entry.actor_id, Some(user));
    assert_eq!(entry.actor_label, "user@example.com");
    assert_eq!((&*entry.action, &*entry.result), ("sign_out", "ok"));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn end_all_ends_every_session_of_one_user() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let a = add_user(&pool, "a", false, &[]).await;
    let b = add_user(&pool, "b", false, &[]).await;
    let first = Client::signed_in(&router, &pool, a).await;
    let second = Client::signed_in(&router, &pool, a).await;
    let other = Client::signed_in(&router, &pool, b).await;

    let mut tx = pool.begin().await.unwrap();
    assert_eq!(session::end_all(&mut tx, a).await.unwrap(), 2);
    tx.commit().await.unwrap();

    assert_eq!(first.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(second.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(other.get("/api/me").await.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn blocked_user_is_signed_out() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let user = add_user(&pool, "user", false, &[]).await;
    let client = Client::signed_in(&router, &pool, user).await;
    assert_eq!(client.get("/api/me").await.status, StatusCode::OK);

    sqlx::query("UPDATE users SET blocked = true WHERE id = $1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(client.get("/api/me").await.status, StatusCode::UNAUTHORIZED);

    common::drop_test_db(pool).await;
}

/// A request with exactly these headers.
fn request(method: Method, path: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        // Bytes, because a header may hold more than ASCII.
        request = request.header(*name, value.as_bytes());
    }
    request.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn cross_origin_post_is_refused() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let user = add_user(&pool, "user", false, &[]).await;
    let client = Client::signed_in(&router, &pool, user).await;
    let cookie = format!("{COOKIE}={}", client.token.as_ref().unwrap());

    let refused: [&[&str]; 10] = [
        &[],
        &[""],
        &["null"],
        &["https://evil.test"],
        &["http://tcw.example.com"],
        &["https://tcw.example.com:8443"],
        &["https://tcw.example.com.evil.test"],
        &["https://tcw.example.com/"],
        &["https://tcw.example.com https://evil.test"],
        &[ORIGIN, "https://evil.test"],
    ];
    for origins in refused {
        let mut headers = vec![("cookie", &*cookie)];
        headers.extend(origins.iter().map(|origin| ("origin", *origin)));
        let reply = send(&router, request(Method::POST, "/api/sign-out", &headers)).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{origins:?}");
        assert!(!reply.headers.contains_key(header::SET_COOKIE));
    }
    assert_eq!(client.get("/api/me").await.status, StatusCode::OK);

    let reply = client.send(Method::POST, "/api/sign-out", None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn cross_origin_websocket_is_refused() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));

    for (upgrade, origin, status) in [
        ("websocket", None, StatusCode::FORBIDDEN),
        (
            "WebSocket",
            Some("https://evil.test"),
            StatusCode::FORBIDDEN,
        ),
        ("h2c, websocket", None, StatusCode::FORBIDDEN),
        ("websocket", Some(ORIGIN), StatusCode::OK),
        ("h2c", None, StatusCode::OK),
    ] {
        let mut headers = vec![("connection", "upgrade"), ("upgrade", upgrade)];
        headers.extend(origin.map(|origin| ("origin", origin)));
        let reply = send(&router, request(Method::GET, "/healthz", &headers)).await;
        assert_eq!(reply.status, status, "{upgrade} from {origin:?}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn database_holds_no_usable_token() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let user = add_user(&pool, "user", false, &[]).await;
    let mut client = Client::signed_in(&router, &pool, user).await;
    let token = client.token.clone().unwrap();
    let bytes = URL_SAFE_NO_PAD.decode(&token).unwrap();
    assert_eq!(bytes.len(), 32);

    // Bytes columns show as hex.
    let rows: Vec<String> = sqlx::query_scalar("SELECT row_to_json(s)::text FROM sessions s")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    for form in [token.clone(), hex(token.as_bytes()), hex(&bytes)] {
        assert!(!rows[0].contains(&form), "the row holds the token");
    }
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(rows[0].contains(&hex(&stored)), "hex is not how rows show");
    for form in [URL_SAFE_NO_PAD.encode(&stored), hex(&stored)] {
        client.token = Some(form);
        assert_eq!(client.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn only_one_exact_session_cookie_is_accepted() {
    let pool = common::test_db().await;
    let user = add_user(&pool, "user", false, &[]).await;
    let secure = router(common::state(pool.clone()));
    let local = router(common::state_at(pool.clone(), "http://localhost:8080"));
    let token = Client::signed_in(&secure, &pool, user).await.token.unwrap();
    let status = async |router: &Router, cookies: &[String]| {
        let headers: Vec<_> = cookies.iter().map(|c| ("cookie", &**c)).collect();
        let reply = send(router, request(Method::GET, "/api/me", &headers)).await;
        reply.status
    };

    for accepted in [
        vec![format!("__Host-tcw={token}")],
        vec![format!("a=\u{e9}; __Host-tcw={token}; b=2")],
        vec!["a=1".into(), format!("__Host-tcw={token}")],
    ] {
        assert_eq!(
            status(&secure, &accepted).await,
            StatusCode::OK,
            "{accepted:?}"
        );
    }
    for refused in [
        vec![],
        vec!["__Host-tcw=".into()],
        vec!["__Host-tcw".into()],
        vec![format!("tcw={token}")],
        vec![format!("__host-tcw={token}")],
        vec![format!("x__Host-tcw={token}")],
        vec![format!("__Host-tcw={token}x")],
        vec![format!("__Host-tcw=\"{token}\"")],
        vec![format!("a=__Host-tcw={token}")],
        vec![format!("__Host-tcw={token}; __Host-tcw=forged")],
        vec!["__Host-tcw=forged".into(), format!("__Host-tcw={token}")],
    ] {
        let status = status(&secure, &refused).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused:?}");
    }
    assert_eq!(
        status(&local, &[format!("tcw={token}")]).await,
        StatusCode::OK
    );
    assert_eq!(
        status(&local, &[format!("__Host-tcw={token}")]).await,
        StatusCode::UNAUTHORIZED
    );

    common::drop_test_db(pool).await;
}

fn assert_security_headers(headers: &HeaderMap, case: &str) {
    for (name, value) in [
        (
            "content-security-policy",
            "default-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'; \
             object-src 'none'",
        ),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "same-origin"),
        ("strict-transport-security", "max-age=31536000"),
        ("cross-origin-opener-policy", "same-origin"),
        ("origin-agent-cluster", "?1"),
        (
            "permissions-policy",
            "camera=(), geolocation=(), microphone=()",
        ),
    ] {
        let found = headers.get(name).map(|v| v.to_str().unwrap());
        assert_eq!(found, Some(value), "{case}: {name}");
    }
}

/// Another host of the same registered domain is no stranger to a browser: it sends the
/// session with what a page there asks for, unless the page wants to change something.
#[tokio::test]
async fn another_site_cannot_ask_with_a_session() {
    let pool = common::test_db().await;
    let root = add_user(&pool, "root", true, &[]).await;
    let mut routes = table();
    routes.retain(|route| {
        route.method == Method::GET && matches!(route.access, Access::SignedIn | Access::Admin)
    });
    let paths: Vec<_> = routes.iter().map(|route| any_url(route.path)).collect();
    for route in &mut routes {
        // Only what is done around the handler is of interest.
        route.handler = get(|| async { StatusCode::OK });
    }
    assert!(paths.len() > 25, "{}", paths.len());
    let router = router_from(common::state(pool.clone()), routes);
    let client = Client::signed_in(&router, &pool, root).await;
    let cookie = format!("{COOKIE}={}", client.token.as_ref().unwrap());
    let ask = async |router: &Router, method: Method, path: &str, sites: &[&str]| {
        let mut headers = vec![("cookie", &*cookie)];
        headers.extend(sites.iter().map(|site| ("sec-fetch-site", *site)));
        send(router, request(method, path, &headers)).await.status
    };
    let used = async || -> bool {
        sqlx::query_scalar("SELECT last_seen_at > now() - interval '1 minute' FROM sessions")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    sqlx::query("UPDATE sessions SET last_seen_at = now() - interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();

    let elsewhere: [&[&str]; 8] = [
        &["same-site"],
        &["cross-site"],
        &["same-origin", "cross-site"],
        &["same-site", "none"],
        &["same-origin, same-site"],
        &["Same-Origin"],
        &[""],
        &["something-new"],
    ];
    for path in &paths {
        for sites in elsewhere {
            for method in [Method::GET, Method::HEAD] {
                let status = ask(&router, method.clone(), path, sites).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} {sites:?}");
            }
        }
    }
    assert!(!used().await, "the session was used");
    for path in &paths {
        for sites in [&["same-origin"][..], &["none"], &[]] {
            let status = ask(&router, Method::GET, path, sites).await;
            assert_eq!(status, StatusCode::OK, "{path} {sites:?}");
        }
    }
    assert!(used().await);
    common::drop_test_db(pool).await;

    // It is refused before anybody asks whose session it is.
    let pool = PgPool::connect_lazy("postgres://127.0.0.1/none").unwrap();
    pool.close().await;
    let router = router_from(common::state(pool), table());
    let status = ask(&router, Method::GET, "/api/me", &["same-site"]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let status = ask(&router, Method::GET, "/api/me", &["same-origin"]).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}

/// Any page can have a browser do that with the session, and "none" is all it says of who
/// wanted it.
#[tokio::test]
async fn nothing_is_done_ahead_of_a_click() {
    let pool = PgPool::connect_lazy("postgres://127.0.0.1/none").unwrap();
    pool.close().await;
    let router = router(common::state(pool));
    let cookie = format!("{COOKIE}={}", "a".repeat(43));
    let mut paths: Vec<_> = table().iter().map(|route| any_url(route.path)).collect();
    paths.push("/no-such-page".into());
    for path in &paths {
        for purpose in ["prefetch", "prefetch;prerender"] {
            let headers = [
                ("cookie", &*cookie),
                ("sec-purpose", purpose),
                ("sec-fetch-site", "none"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "document"),
            ];
            let reply = send(&router, request(Method::GET, path, &headers)).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path} {purpose}");
            assert_eq!(reply.headers["cache-control"], "no-store", "{path}");
            assert!(!reply.headers.contains_key("set-cookie"), "{path}");
        }
    }
}

/// Links from elsewhere, the way back from the provider, programs, and what has a more
/// exact check already.
#[tokio::test]
async fn what_may_come_from_another_site_still_does() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let client = Client::signed_in(&router, &pool, root).await;
    let cookie = format!("{COOKIE}={}", client.token.as_ref().unwrap());
    let elsewhere = ("sec-fetch-site", "cross-site");
    let click = [
        ("cookie", &*cookie),
        elsewhere,
        ("sec-fetch-mode", "navigate"),
        ("sec-fetch-dest", "document"),
    ];
    for path in ["/", "/terminal", "/admin", "/finish", "/healthz"] {
        let reply = send(&router, request(Method::GET, path, &click)).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
    }
    // It says what is missing, and not that it is forbidden.
    let back = send(&router, request(Method::GET, "/auth/callback", &click)).await;
    assert_eq!(back.status, StatusCode::BAD_REQUEST);

    // Those have named their origin. Browsers differ in what else they send with it. No
    // system has this ID.
    let attach = any_url(ATTACH);
    for (origin, status) in [
        (ORIGIN, StatusCode::NOT_FOUND),
        ("https://other.example.com", StatusCode::FORBIDDEN),
    ] {
        for site in ["same-origin", "same-site"] {
            let headers = [
                ("cookie", &*cookie),
                ("origin", origin),
                ("sec-fetch-site", site),
                ("upgrade", "websocket"),
                ("connection", "upgrade"),
            ];
            let reply = send(&router, request(Method::GET, &attach, &headers)).await;
            assert_eq!(reply.status, status, "{origin} {site}: {}", reply.text());
        }
    }

    // A browser sends no token by itself.
    let (_, program) = Client::program(&router, &pool, root, &ALL_AREAS).await;
    let token = format!("Bearer {}", program.api_token.unwrap());
    let headers = [("authorization", &*token), elsewhere];
    let reply = send(&router, request(Method::GET, "/api/teams", &headers)).await;
    assert_eq!(reply.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

/// `every_response_carries_the_security_headers` has the others.
#[tokio::test]
async fn pages_keep_other_sites_at_a_distance() {
    let pool = PgPool::connect_lazy("postgres://127.0.0.1/none").unwrap();
    let client = Client::anonymous(&router(common::state(pool)));
    for (path, resource) in [
        ("/", None),
        ("/terminal", None),
        ("/admin", None),
        ("/finish", None),
        ("/worker.js", None),
        ("/apifoo", None),
        // The provider leads back here, and an answer of these is a page too.
        ("/auth/callback", None),
        ("/api", Some("same-origin")),
        ("/api/me", Some("same-origin")),
        ("/api/nowhere", Some("same-origin")),
    ] {
        let headers = client.get(path).await.headers;
        assert_eq!(
            headers["cross-origin-opener-policy"], "same-origin",
            "{path}"
        );
        assert_eq!(headers["origin-agent-cluster"], "?1", "{path}");
        let found = headers.get("cross-origin-resource-policy");
        assert_eq!(found.map(|v| v.to_str().unwrap()), resource, "{path}");
    }
}

#[tokio::test]
async fn only_the_terminal_page_may_use_the_microphone() {
    let pool = PgPool::connect_lazy("postgres://127.0.0.1/none").unwrap();
    let client = Client::anonymous(&router(common::state(pool)));
    let paths = table().into_iter().filter(|route| {
        route.method == Method::GET && route.access == Access::Public && route.path != "/healthz"
    });
    let mut paths: Vec<_> = paths.map(|route| route.path).collect();
    paths.extend(["/nowhere", "/terminal/", "/api/me"]);
    assert!(paths.contains(&"/terminal") && paths.contains(&"/admin"));
    for path in paths {
        let microphone = if path == "/terminal" { "(self)" } else { "()" };
        assert_eq!(
            client.get(path).await.headers["permissions-policy"],
            format!("camera=(), geolocation=(), microphone={microphone}"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn every_response_carries_the_security_headers() {
    let pool = common::test_db().await;
    let mut routes = routes();
    routes.push(Route {
        method: Method::GET,
        path: "/test/redirect",
        access: Access::Public,
        area: None,
        object: false,
        body_limit: NO_BODY,
        is_streamed: false,
        is_upload: false,
        sign_in_limit: false,
        is_use: true,
        handler: get(|| async { axum::response::Redirect::to("/") }),
    });
    routes.push(Route {
        method: Method::GET,
        path: "/test/public-with-user",
        access: Access::Public,
        area: None,
        object: false,
        body_limit: NO_BODY,
        is_streamed: false,
        is_upload: false,
        sign_in_limit: false,
        is_use: true,
        handler: get(|_: CurrentUser| async { StatusCode::OK }),
    });
    let router = router_from(common::state(pool.clone()), routes);
    let user = add_user(&pool, "user", false, &[]).await;
    let client = Client::signed_in(&router, &pool, user).await;

    for (method, path, status) in [
        (Method::GET, "/healthz", 200),
        (Method::GET, "/test/redirect", 303),
        // A mistake in the table, which must not pass for "not signed in".
        (Method::GET, "/test/public-with-user", 500),
        (Method::GET, "/api/me", 200),
        (Method::HEAD, "/api/me", 200),
        (Method::GET, "/api/test/admin", 403),
        (Method::DELETE, "/api/me", 405),
        (Method::OPTIONS, "/api/me", 405),
        (Method::TRACE, "/api/me", 405),
        (Method::from_bytes(b"BREW").unwrap(), "/api/me", 405),
        (Method::GET, "/api/me/", 404),
        (Method::GET, "/api//me", 404),
        (Method::GET, "/api/%6de", 404),
        (Method::GET, "/api/x/../me", 404),
        (Method::GET, "/api", 404),
        (Method::GET, "/", 200),
        (Method::GET, "/nowhere", 404),
        (Method::POST, "/nowhere", 404),
        // Not a UUID.
        (Method::GET, "/api/test/objects/x", 400),
    ] {
        let reply = client.send(method.clone(), path, None).await;
        let case = format!("{method} {path}");
        assert_eq!(reply.status.as_u16(), status, "{case}");
        assert_security_headers(&reply.headers, &case);
        let cache = reply.headers.get(header::CACHE_CONTROL);
        let expected = match path {
            "/" => Some(&b"no-cache"[..]),
            _ if path.starts_with("/api") => Some(&b"no-store"[..]),
            _ => None,
        };
        assert_eq!(cache.map(|v| v.as_bytes()), expected, "{case}");
    }
    for request in [
        request(Method::GET, "/api/me", &[]),
        request(Method::POST, "/api/sign-out", &[]),
    ] {
        let reply = send(&router, request).await;
        assert!(reply.status.is_client_error());
        assert_security_headers(&reply.headers, "refused");
    }

    common::drop_test_db(pool).await;
}

/// Browsers would then refuse plain HTTP on the address, for a year.
#[tokio::test]
async fn a_service_without_https_does_not_ask_for_it() {
    let pool = PgPool::connect_lazy("postgres://127.0.0.1/none").unwrap();
    let router = router(common::state_at(pool, "http://localhost:8080"));

    let reply = Client::anonymous(&router).get("/healthz").await;

    assert_eq!(reply.status, StatusCode::OK);
    let header = header::STRICT_TRANSPORT_SECURITY;
    assert!(!reply.headers.contains_key(header));
}

/// Needs no database, which is the point.
#[tokio::test]
async fn a_failing_database_admits_nobody() {
    let pool = PgPool::connect_lazy("postgres://127.0.0.1/none").unwrap();
    pool.close().await;
    let router = router(common::state(pool));
    let mut client = Client::anonymous(&router);

    let reply = client.get("/healthz").await;
    assert_eq!(
        (reply.status, reply.json()),
        (StatusCode::OK, json!({ "status": "ok" }))
    );
    assert_eq!(client.get("/api/me").await.status, StatusCode::UNAUTHORIZED);

    client.token = Some("anything".into());
    let reply = client.get("/api/me").await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(reply.json(), json!({ "error": "internal error" }));
    assert_security_headers(&reply.headers, "failed lookup");
}

/// Anybody can send any cookie to a public route.
#[tokio::test]
async fn signing_out_asks_the_database_only_about_what_can_be_a_session() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let mut client = Client::anonymous(&router);
    // Whatever asks it fails from now on.
    common::drop_test_db(pool).await;

    let good = "A".repeat(43);
    let long = format!("{good}A");
    let other = good.replacen('A', "+", 1);
    for token in ["x", &good[1..], &long, &other] {
        client.token = Some(token.to_owned());
        let out = client.send(Method::POST, "/api/sign-out", None).await;
        assert_eq!(out.status, StatusCode::NO_CONTENT, "{token}");
        assert!(out.headers.contains_key(header::SET_COOKIE));
    }
    client.token = Some(good);
    let out = client.send(Method::POST, "/api/sign-out", None).await;
    assert!(out.status.is_server_error(), "{}", out.status);
}
