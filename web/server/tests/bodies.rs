//! How much of a request's body the service takes.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::http::{header, Method, Request, StatusCode};
use http_body::Frame;
use serde_json::json;
use triple_c_web::auth::Access;
use triple_c_web::routes::{router, table, JSON_BODY, NO_BODY};
use uuid::Uuid;

mod common;

use common::enrol::{add_system, enrol, upgrade_headers, with_credential};
use common::{add_user, send, Client, COOKIE, ORIGIN};

/// The routes that take a body, each of which says so in the table.
const WITH_A_BODY: [(Method, &str); 9] = [
    (Method::PUT, "/api/users/{id}/blocked"),
    (Method::POST, "/api/teams"),
    (Method::PUT, "/api/teams/{id}"),
    (Method::POST, "/api/secrets"),
    (Method::PUT, "/api/secrets/{id}"),
    (Method::POST, "/api/systems/{id}/terminals"),
    (Method::POST, "/api/platforms"),
    (Method::PUT, "/api/platforms/{id}"),
    (Method::POST, "/api/platforms/{id}/sizes"),
];

#[test]
fn only_the_routes_that_take_a_body_have_room_for_one() {
    let mut listed = 0;
    for route in table() {
        let takes_one = WITH_A_BODY.contains(&(route.method.clone(), route.path));
        let expected = if takes_one { JSON_BODY } else { NO_BODY };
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
