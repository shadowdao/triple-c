//! How much of a request's body the service takes.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body::Frame;
use serde_json::json;
use tokio::task::JoinSet;
use triple_c_web::auth::{terminal, Access};
use triple_c_web::dictation::MOST_BYTES;
use triple_c_web::files::MOST_UPLOADS;
use triple_c_web::memory::MOVE_PIECE;
use triple_c_web::routes::{
    router, table, FILES_BODY, JSON_BODY, NO_BODY, PICTURE_BODY, SECRET_BODY, SET_UP_BODY,
    UPLOAD_BODY,
};
use triple_c_web::terminals::TerminalId;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, enrol, upgrade_headers, with_credential};
use common::machine::soon;
use common::moves::App;
use common::{add_user, send, Client, Reply, COOKIE, ORIGIN};

/// The routes that take a body, each of which says so in the table.
const WITH_A_BODY: [(Method, &str); 92] = [
    (Method::PUT, "/api/move/plan"),
    (Method::POST, "/api/move/look"),
    (Method::POST, "/api/move/bundles/{bundle}"),
    (Method::PUT, "/api/move/bundles/{bundle}/{offset}"),
    (Method::POST, "/api/move/place"),
    (Method::POST, "/api/me/devices"),
    (Method::POST, "/api/me/devices/visit"),
    (Method::PUT, "/api/me/devices/{id}"),
    (Method::PUT, "/api/users/{id}/blocked"),
    (Method::POST, "/api/teams"),
    (Method::PUT, "/api/teams/{id}"),
    (Method::DELETE, "/api/teams/{id}"),
    (Method::POST, "/api/secrets"),
    (Method::POST, "/api/secrets/several"),
    (Method::PUT, "/api/secrets/{id}"),
    (Method::DELETE, "/api/secrets/{id}"),
    (Method::POST, "/api/backends"),
    (Method::PUT, "/api/backends/{id}"),
    (Method::DELETE, "/api/backends/{id}"),
    (Method::PUT, "/api/backend-rules"),
    (Method::DELETE, "/api/backend-rules"),
    (Method::POST, "/api/notes"),
    (Method::PUT, "/api/notes/{id}"),
    (Method::DELETE, "/api/notes/{id}"),
    (Method::POST, "/api/notes/{id}/restore"),
    (Method::POST, "/api/notes/{id}/publish"),
    (Method::POST, "/api/notes/{id}/decline"),
    (Method::DELETE, "/api/notes/{id}/for-good"),
    (Method::DELETE, "/api/teams/{id}/notes"),
    (Method::PUT, "/api/settings"),
    (Method::PUT, "/api/me/settings"),
    (Method::PUT, "/api/me/preferences"),
    (Method::PUT, "/api/me/voice"),
    (Method::PUT, "/api/me/voice/speaker"),
    (Method::PUT, "/api/me/voice/told"),
    (Method::POST, "/api/voice/announcements"),
    (Method::POST, "/api/voice/try"),
    (
        Method::POST,
        "/api/systems/{id}/terminals/{terminal}/reading",
    ),
    (Method::POST, "/api/admin/voice/services"),
    (Method::PUT, "/api/admin/voice/services/{id}"),
    (Method::DELETE, "/api/admin/voice/services/{id}"),
    (Method::POST, "/api/voice/transcriptions"),
    (Method::PUT, "/api/admin/voice/everybody"),
    (Method::PUT, "/api/admin/voice/groups"),
    (Method::DELETE, "/api/admin/voice/groups"),
    (Method::PUT, "/api/admin/editor/everybody"),
    (Method::PUT, "/api/admin/editor/groups"),
    (Method::DELETE, "/api/admin/editor/groups"),
    (Method::PUT, "/api/systems/{id}/settings"),
    (Method::POST, "/api/systems"),
    (Method::PUT, "/api/systems/{id}/secrets"),
    (Method::PUT, "/api/systems/{id}/backend"),
    (Method::POST, "/api/systems/{id}/backend/wake"),
    (Method::PUT, "/api/systems/{id}/setup"),
    (Method::POST, "/api/systems/{id}/setup/run"),
    (Method::DELETE, "/api/systems/{id}"),
    (Method::DELETE, "/api/admin/systems/{id}"),
    (Method::POST, "/api/admin/systems/{id}/stop"),
    (Method::POST, "/api/admin/systems/{id}/forget"),
    (Method::POST, "/api/systems/{id}/terminals"),
    (Method::POST, "/api/systems/{id}/sign-in"),
    (
        Method::POST,
        "/api/systems/{id}/terminals/{terminal}/message",
    ),
    (
        Method::POST,
        "/api/systems/{id}/terminals/{terminal}/pictures",
    ),
    (Method::POST, "/api/platforms"),
    (Method::POST, "/api/platforms/aws/offers"),
    (Method::PUT, "/api/platforms/{id}"),
    (Method::POST, "/api/platforms/{id}/sizes"),
    (Method::PUT, "/api/platforms/{id}/known-warnings"),
    (Method::PUT, "/api/limits"),
    (Method::PUT, "/api/limits/groups"),
    (Method::DELETE, "/api/limits/groups"),
    (Method::PUT, "/api/users/{id}/limits"),
    (Method::DELETE, "/api/users/{id}/limits"),
    (Method::POST, "/api/systems/{id}/ports"),
    (Method::POST, "/api/systems/{id}/editor"),
    (Method::POST, "/api/systems/{id}/files/list"),
    (Method::POST, "/api/systems/{id}/files/rename"),
    (Method::POST, "/api/systems/{id}/files/folders"),
    (Method::POST, "/api/systems/{id}/files/download"),
    (Method::POST, "/api/systems/{id}/files/zip"),
    (Method::POST, "/api/systems/{id}/files/uploads"),
    (Method::PUT, "/api/systems/{id}/files/uploads"),
    (Method::POST, "/api/systems/{id}/files/uploads/give-up"),
    (Method::POST, "/api/systems/{id}/snapshots"),
    (Method::PUT, "/api/update-window"),
    (Method::PUT, "/api/admin/update-windows/everybody"),
    (Method::POST, "/api/admin/systems/{id}/update"),
    (Method::POST, "/api/admin/emergencies"),
    (
        Method::POST,
        "/api/systems/{id}/snapshots/{snapshot}/restore",
    ),
    (Method::POST, "/api/ports/{name}/enter"),
    (Method::POST, "/api/tokens"),
    (Method::POST, "/mcp"),
];

#[test]
fn only_the_routes_that_take_a_body_have_room_for_one() {
    let mut listed = 0;
    for route in table() {
        let takes_one = WITH_A_BODY.contains(&(route.method.clone(), route.path));
        let expected = match takes_one {
            // To delete one no more is said than which was seen.
            true if route.path.starts_with("/api/secrets") && route.method != Method::DELETE => {
                SECRET_BODY
            }
            true if ["/api/systems", "/api/systems/{id}/setup"].contains(&route.path) => {
                SET_UP_BODY
            }
            true if route.path.ends_with("/uploads") && route.method == Method::PUT => UPLOAD_BODY,
            true if route.path.contains("/files/") => FILES_BODY,
            true if route.path.ends_with("/settings") => SET_UP_BODY,
            true if route.path.ends_with("/message") => SET_UP_BODY,
            true if route.path.ends_with("/pictures") => PICTURE_BODY,
            true if route.path.ends_with("/{offset}") => MOVE_PIECE,
            true if route.path.ends_with("/transcriptions") => MOST_BYTES as usize,
            // Those with a text.
            true if [
                (Method::POST, "/api/notes"),
                (Method::PUT, "/api/notes/{id}"),
            ]
            .contains(&(route.method.clone(), route.path)) =>
            {
                SET_UP_BODY
            }
            true => JSON_BODY,
            false => NO_BODY,
        };
        let name = format!("{} {}", route.method, route.path);
        assert_eq!(route.body_limit, expected, "{name}");
        listed += usize::from(takes_one);
    }
    assert_eq!(listed, WITH_A_BODY.len(), "a listed route does not exist");
}

/// A body of ten chunks that counts how many were asked for.
struct Chunks(Arc<AtomicUsize>);

impl http_body::Body for Chunks {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let asked = self.0.fetch_add(1, Ordering::SeqCst);
        Poll::Ready((asked < 10).then(|| Ok(Frame::data(Bytes::from_static(&[b' '; 600])))))
    }
}

#[tokio::test]
async fn a_route_without_a_body_takes_at_most_a_kilobyte() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let admin = add_user(&pool, "root", true, &[]).await;
    let system = add_system(&pool, admin, "box").await;
    let (credential, ..) = enrol(&pool, system).await;
    let mut walked = 0;

    for route in table() {
        if WITH_A_BODY.contains(&(route.method.clone(), route.path)) {
            continue;
        }
        // It takes none at all: see `tests/moves.rs`.
        if route.access == Access::MoveCode {
            continue;
        }
        let name = format!("{} {}", route.method, route.path);
        let id = Uuid::new_v4().to_string();
        let url = route.path.replace("{id}", &id).replace("{terminal}", &id);
        for (length, refused) in [(1024, false), (1025, true)] {
            // A session for each request: a route may end the one it is given.
            let token = Client::signed_in(&router, &pool, admin)
                .await
                .token
                .unwrap();
            let request = Request::builder().method(route.method.clone()).uri(&url);
            let request = match route.access {
                Access::Connector => {
                    let headers = upgrade_headers();
                    let request = headers.iter().fold(request, |request, (name, value)| {
                        request.header(name, value)
                    });
                    request.header(header::AUTHORIZATION, with_credential(&credential))
                }
                Access::Token => {
                    let areas = [("teams", false)];
                    let program = Client::program(&router, &pool, admin, &areas).await.1;
                    program.request(route.method.clone(), &url)
                }
                Access::AwsCredentials => {
                    let made = Some(Uuid::new_v4());
                    let terminal = TerminalId(Uuid::new_v4());
                    let made =
                        terminal::create(&pool, admin, system, terminal, made, Utc::now()).await;
                    let bearer = format!("Bearer {}", made.unwrap().expose());
                    request.header(header::AUTHORIZATION, bearer)
                }
                Access::Move => {
                    // In a system of its own: there can be one move in each.
                    let name = Uuid::new_v4().to_string();
                    let system = add_system(&pool, admin, &name).await;
                    let owner = Client::signed_in(&router, &pool, admin).await;
                    let app = App::started(&router, &owner, system).await;
                    request.header(header::AUTHORIZATION, format!("Bearer {}", app.secret))
                }
                _ => request
                    .header(header::ORIGIN, ORIGIN)
                    .header(header::COOKIE, format!("{COOKIE}={token}")),
            };
            let request = request.body(Body::from(vec![b' '; length])).unwrap();
            let reply = send(&router, request).await;
            let is_refused = reply.status == StatusCode::PAYLOAD_TOO_LARGE;
            assert_eq!(is_refused, refused, "{name}, {length}: {}", reply.status);
            if refused {
                let expected = json!({ "error": "the request is too large" });
                assert_eq!(reply.json(), expected, "{name}");
            }
        }
        walked += 1;
    }
    assert!(walked > 0);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn an_oversized_body_is_not_read_to_its_end() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let asked = Arc::new(AtomicUsize::new(0));
    // Nobody is signed in: this is what anyone may send.
    let request = Request::builder()
        .uri("/healthz")
        .body(Body::new(Chunks(asked.clone())))
        .unwrap();

    let reply = send(&router, request).await;

    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    // The second chunk goes over; no more are wanted.
    assert_eq!(asked.load(Ordering::SeqCst), 2);

    common::drop_test_db(pool).await;
}

/// A body of which only the start ever arrives.
struct Stalled(Option<Bytes>);

impl http_body::Body for Stalled {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let start = self.0.take();
        start.map_or(Poll::Pending, |start| {
            Poll::Ready(Some(Ok(Frame::data(start))))
        })
    }
}

fn stalled(method: Method, path: &str, token: Option<&str>) -> Request<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header(header::COOKIE, format!("{COOKIE}={token}"));
    }
    let start = Bytes::from_static(b"{");
    request.body(Body::new(Stalled(Some(start)))).unwrap()
}

/// The answers that come although no request is ever complete: all but
/// `waiting` of them.
async fn refused(requests: &mut JoinSet<Reply>, waiting: usize) -> Vec<Reply> {
    let mut refused = Vec::new();
    while requests.len() > waiting {
        refused.push(soon(requests.join_next()).await.unwrap().unwrap());
    }
    let more = tokio::time::timeout(Duration::from_millis(100), requests.join_next()).await;
    assert!(more.is_err(), "fewer wait than expected");
    refused
}

fn a_secret(value: &str) -> serde_json::Value {
    let value = json!({ "env": { "variable": "NOTE", "value": value } });
    json!({ "scope": "user", "name": "note", "value": value })
}

#[tokio::test]
async fn one_user_can_only_have_so_many_bodies_on_their_way() {
    let pool = common::test_db().await;
    let mut state = common::state(pool.clone());
    state.body_timeout = Duration::from_secs(2);
    let router = router(state);
    let mallory = add_user(&pool, "mallory", false, &[]).await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let mallory = Client::signed_in(&router, &pool, mallory).await;
    let ann = Client::signed_in(&router, &pool, ann).await;

    let mut requests = JoinSet::new();
    for _ in 0..50 {
        let request = stalled(Method::POST, "/api/secrets", mallory.token.as_deref());
        let router = router.clone();
        requests.spawn(async move { send(&router, request).await });
    }

    for reply in refused(&mut requests, 2).await {
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
    }
    // What has no body goes on, and so do the others.
    assert_eq!(mallory.get("/api/secrets").await.status, StatusCode::OK);
    let secret = Some(a_secret("x"));
    let reply = ann.send(Method::POST, "/api/secrets", secret.clone()).await;
    assert_eq!(reply.status, StatusCode::CREATED);

    // The two are given up in time, and leave room.
    while let Some(reply) = soon(requests.join_next()).await {
        assert_eq!(reply.unwrap().status, StatusCode::REQUEST_TIMEOUT);
    }
    let reply = mallory.send(Method::POST, "/api/secrets", secret).await;
    assert_eq!(reply.status, StatusCode::CREATED);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn bodies_of_all_users_together_are_limited_too() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let mut requests = JoinSet::new();
    let mut last = None;
    for n in 0..11 {
        let user = add_user(&pool, &format!("user-{n}"), false, &[]).await;
        let user = Client::signed_in(&router, &pool, user).await;
        for _ in 0..2 {
            let request = stalled(Method::POST, "/api/secrets", user.token.as_deref());
            let router = router.clone();
            requests.spawn(async move { send(&router, request).await });
        }
        last = Some(user);
    }

    // 8 MiB, at 400 KiB for each.
    for reply in refused(&mut requests, 20).await {
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        let expected = json!({ "error": "the service is full; try again later" });
        assert_eq!(reply.json(), expected);
    }
    let reply = last.unwrap().get("/api/me").await;
    assert_eq!(reply.status, StatusCode::OK);

    drop(requests);
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn pieces_of_uploads_leave_room_for_all_else() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let mut requests = JoinSet::new();
    let path = format!("/api/systems/{}/files/uploads", Uuid::new_v4());
    let mut users = Vec::new();
    for n in 0..=MOST_UPLOADS {
        let user = add_user(&pool, &format!("user-{n}"), false, &[]).await;
        users.push(Client::signed_in(&router, &pool, user).await);
    }
    let begin = |requests: &mut JoinSet<Reply>, user: &Client| {
        let request = stalled(Method::PUT, &path, user.token.as_deref());
        let router = router.clone();
        requests.spawn(async move { send(&router, request).await });
    };
    for user in &users[..MOST_UPLOADS] {
        begin(&mut requests, user);
    }
    assert!(refused(&mut requests, MOST_UPLOADS).await.is_empty());

    // One person has one, and there are no more for all together.
    begin(&mut requests, &users[0]);
    let second = refused(&mut requests, MOST_UPLOADS).await.remove(0);
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    begin(&mut requests, &users[MOST_UPLOADS]);
    let more = refused(&mut requests, MOST_UPLOADS).await.remove(0);
    assert_eq!(more.json()["code"], "all_running");
    // Their other requests go on, also the largest, two at once for each of them.
    for user in &users[..2] {
        for _ in 0..2 {
            let request = stalled(Method::POST, "/api/secrets", user.token.as_deref());
            let router = router.clone();
            requests.spawn(async move { send(&router, request).await });
        }
    }
    assert!(refused(&mut requests, MOST_UPLOADS + 4).await.is_empty());

    drop(requests);
    common::drop_test_db(pool).await;
}

/// They have room of their own, so that they keep nobody else from anything.
#[tokio::test]
async fn bodies_of_nobody_are_limited_apart_from_those_of_users() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&router, &pool, ann).await;
    let mut requests = JoinSet::new();
    for _ in 0..200 {
        let request = stalled(Method::GET, "/healthz", None);
        let router = router.clone();
        requests.spawn(async move { send(&router, request).await });
    }

    for reply in refused(&mut requests, 64).await {
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    }
    let healthy = Client::anonymous(&router).get("/healthz").await;
    assert_eq!(healthy.status, StatusCode::OK);
    let reply = ann
        .send(Method::POST, "/api/secrets", Some(a_secret("x")))
        .await;
    assert_eq!(reply.status, StatusCode::CREATED);
    // Nor a program with a token, which has room as a user has.
    let root = add_user(&pool, "root", true, &[]).await;
    let (_, program) = Client::program(&router, &pool, root, &[("teams", true)]).await;
    let team = json!({ "name": "Dev", "oidc_group": "dev" });
    let reply = program.send(Method::POST, "/api/teams", Some(team)).await;
    assert_eq!(reply.status, StatusCode::CREATED);

    drop(requests);
    common::drop_test_db(pool).await;
}

/// As large as the store takes it, and with every byte written in six.
#[tokio::test]
async fn the_largest_secret_fits_in_a_body() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&router, &pool, ann).await;
    let secret = a_secret(&"\u{1}".repeat(64 * 1024));
    assert!(secret.to_string().len() > 6 * 64 * 1024);

    let reply = ann.send(Method::POST, "/api/secrets", Some(secret)).await;

    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    common::drop_test_db(pool).await;
}
