//! Whose address a request has, and what happens to plain HTTP.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::{Extension, Router};
use ipnet::IpNet;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use triple_c_web::client_address;
use triple_c_web::routes::router;
use triple_c_web::serve::{serve, Peer};

use common::provider::Provider;
use common::sign_in::{count, entries, Browser};
use common::{send, Client, Reply, COOKIE, ORIGIN};

mod common;

const PROXY: &str = "10.0.0.5";

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

fn trusted() -> Vec<IpNet> {
    vec!["10.0.0.0/8".parse().unwrap(), "fd00::/8".parse().unwrap()]
}

/// The address of a request from `peer` with these `X-Forwarded-For` headers.
fn address(peer: &str, forwarded: &[&[u8]]) -> IpAddr {
    let mut headers = HeaderMap::new();
    for value in forwarded {
        let value = HeaderValue::from_bytes(value).unwrap();
        headers.append("x-forwarded-for", value);
    }
    client_address::of(ip(peer), &headers, &trusted())
}

#[test]
fn untrusted_peer_cannot_set_its_address() {
    for peer in ["192.0.2.1", "2001:db8::1"] {
        assert_eq!(address(peer, &[b"1.1.1.1"]), ip(peer));
    }
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-for", HeaderValue::from_static("1.1.1.1"));
    assert_eq!(client_address::of(ip(PROXY), &headers, &[]), ip(PROXY));
}

#[test]
fn rightmost_untrusted_address_wins() {
    assert_eq!(
        address(PROXY, &[b"1.1.1.1, 2.2.2.2, 10.0.0.5"]),
        ip("2.2.2.2")
    );
    // Several headers count as one list, in their order.
    assert_eq!(
        address(PROXY, &[b"1.1.1.1", b"2.2.2.2", b"10.0.0.7"]),
        ip("2.2.2.2")
    );
    assert_eq!(address("fd00::5", &[b"2001:db8::7"]), ip("2001:db8::7"));
    // All of them proxies: the furthest one. None at all: the peer.
    assert_eq!(address(PROXY, &[b"10.0.0.9, 10.0.0.7"]), ip("10.0.0.9"));
    assert_eq!(address(PROXY, &[]), ip(PROXY));
}

#[test]
fn garbage_does_not_become_an_address() {
    let garbage: [&[u8]; 6] = [b"unknown", b"", b"3.3.3.3:80", b"[::1]", b"\xff", b"a b"];
    for entry in garbage {
        assert_eq!(address(PROXY, &[entry]), ip(PROXY), "{entry:?}");
        // The search ends at the last good address, and goes no further left.
        assert_eq!(
            address(PROXY, &[b"1.1.1.1", entry, b"10.0.0.7"]),
            ip("10.0.0.7"),
            "{entry:?}"
        );
        // What is left of the answer does not matter.
        assert_eq!(
            address(PROXY, &[entry, b"2.2.2.2"]),
            ip("2.2.2.2"),
            "{entry:?}"
        );
    }
}

#[test]
fn an_ipv4_mapped_address_matches_ipv4_entries() {
    assert_eq!(
        address("::ffff:10.0.0.5", &[b"2.2.2.2, ::ffff:10.0.0.7"]),
        ip("2.2.2.2")
    );
    assert_eq!(address("::ffff:192.0.2.1", &[b"2.2.2.2"]), ip("192.0.2.1"));
}

/// The service with [`PROXY`]'s network trusted, for requests from `peer`.
fn service(pool: &PgPool, peer: &str, public_url: &str) -> Router {
    let state = common::state_with(
        pool.clone(),
        &[
            ("TCW_TRUSTED_PROXIES", "10.0.0.0/8"),
            ("TCW_PUBLIC_URL", public_url),
        ],
    );
    router(state).layer(Extension(Peer(SocketAddr::new(ip(peer), 40000))))
}

async fn plain(router: &Router, method: Method, path: &str, token: Option<&str>) -> Reply {
    forwarded_as(&["http"], router, method, path, token).await
}

/// A request with these `X-Forwarded-Proto` headers.
async fn forwarded_as(
    protos: &[&str],
    router: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
) -> Reply {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "evil.example")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    for proto in protos {
        request = request.header("x-forwarded-proto", *proto);
    }
    if let Some(token) = token {
        request = request.header(header::COOKIE, format!("{COOKIE}={token}"));
    }
    let body = json!({ "name": "ops", "oidc_group": "ops" }).to_string();
    send(router, request.body(Body::from(body)).unwrap()).await
}

#[tokio::test]
async fn plain_http_get_goes_to_the_public_url() {
    let pool = common::test_db().await;
    let service = service(&pool, PROXY, ORIGIN);

    for method in [Method::GET, Method::HEAD] {
        for (path, to) in [
            ("/", "/"),
            ("/api/me?a=1&b=%2F", "/api/me?a=1&b=%2F"),
            ("/nowhere", "/nowhere"),
            ("//evil.example/x", "//evil.example/x"),
            ("http://evil.example/x?y", "/x?y"),
        ] {
            let reply = plain(&service, method.clone(), path, None).await;
            assert_eq!(reply.status, StatusCode::PERMANENT_REDIRECT, "{path}");
            assert_eq!(
                reply.headers[header::LOCATION],
                format!("{ORIGIN}{to}"),
                "{path}"
            );
            // Inside the security headers.
            assert!(reply.headers.contains_key(header::CONTENT_SECURITY_POLICY));
        }
    }
    // Asked by the health check, which has no proxy to speak of HTTPS.
    let reply = plain(&service, Method::GET, "/healthz", None).await;
    assert_eq!(reply.status, StatusCode::OK);

    // A public URL that is http has nowhere better to send anybody.
    let local = self::service(&pool, PROXY, "http://localhost:8080");
    let reply = plain(&local, Method::GET, "/", None).await;
    assert_eq!(reply.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn plain_http_post_is_refused() {
    let pool = common::test_db().await;
    let admin = common::add_user(&pool, "root", true, &[]).await;
    let service = service(&pool, PROXY, ORIGIN);
    let client = Client::signed_in(&service, &pool, admin).await;

    for (method, path) in [
        (Method::POST, "/api/teams"),
        (Method::POST, "/api/sign-out"),
        (Method::PUT, "/nowhere"),
        (Method::DELETE, "/healthz/x"),
        (Method::OPTIONS, "*"),
    ] {
        let reply = plain(&service, method.clone(), path, client.token.as_deref()).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {path}");
        assert!(!reply.headers.contains_key(header::LOCATION));
    }
    assert_eq!(count(&pool, "teams").await, 0);
    assert_eq!(count(&pool, "activity").await, 0);
    assert_eq!(count(&pool, "sessions").await, 1);

    common::drop_test_db(pool).await;
}

/// A client's own header must not outweigh the proxy's, whichever comes first.
#[tokio::test]
async fn any_forwarded_http_counts_as_plain_http() {
    let pool = common::test_db().await;
    let admin = common::add_user(&pool, "root", true, &[]).await;
    let service = service(&pool, PROXY, ORIGIN);
    let client = Client::signed_in(&service, &pool, admin).await;
    let token = client.token.as_deref();

    let plain: [&[&str]; 5] = [
        &["https", "http"],
        &["http", "https"],
        &["https, http"],
        &["http,https"],
        &["HTTP"],
    ];
    for protos in plain {
        let reply = forwarded_as(protos, &service, Method::GET, "/", None).await;
        assert_eq!(reply.status, StatusCode::PERMANENT_REDIRECT, "{protos:?}");
        let reply = forwarded_as(protos, &service, Method::POST, "/api/teams", token).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{protos:?}");
    }
    assert_eq!(count(&pool, "teams").await, 0);

    let protos = ["https", "HTTPS, https"];
    let reply = forwarded_as(&protos, &service, Method::GET, "/", None).await;
    assert_eq!(reply.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn untrusted_proto_header_is_ignored() {
    let pool = common::test_db().await;
    let admin = common::add_user(&pool, "root", true, &[]).await;
    let service = service(&pool, "192.0.2.1", ORIGIN);
    let client = Client::signed_in(&service, &pool, admin).await;

    let reply = plain(&service, Method::GET, "/", None).await;
    assert_eq!(reply.status, StatusCode::OK);
    let token = client.token.as_deref();
    let reply = plain(&service, Method::POST, "/api/teams", token).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());

    common::drop_test_db(pool).await;
}

/// Sends one request over a connection of its own and returns the status line
/// and the body.
async fn exchange(address: SocketAddr, head: &str, body: &str) -> (String, String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{head}\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    let status = answer.lines().next().unwrap().to_owned();
    let (_, body) = answer.split_once("\r\n\r\n").unwrap();
    (status, body.to_owned())
}

/// Through [`serve`], which is what knows the peer.
#[tokio::test]
async fn activity_records_the_address() {
    let pool = common::test_db().await;
    let admin = common::add_user(&pool, "root", true, &[]).await;

    for (proxies, forwarded, recorded) in [
        ("127.0.0.0/8", "1.1.1.1, 2.2.2.2", "2.2.2.2"),
        // Nobody is trusted to say: the connection's own address.
        ("", "2.2.2.2", "127.0.0.1"),
    ] {
        let state = common::state_with(pool.clone(), &[("TCW_TRUSTED_PROXIES", proxies)]);
        let service = router(state);
        let token = Client::signed_in(&service, &pool, admin)
            .await
            .token
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve(
            listener,
            service,
            std::future::pending(),
            std::future::ready(()),
            Duration::from_secs(60),
            Duration::ZERO,
        ));
        let head = |line: &str| {
            format!(
                "{line} HTTP/1.1\r\nOrigin: {ORIGIN}\r\nCookie: {COOKIE}={token}\r\n\
                 X-Forwarded-For: {forwarded}\r\nContent-Type: application/json"
            )
        };

        let team = json!({ "name": recorded, "oidc_group": recorded }).to_string();
        let (status, _) = exchange(address, &head("POST /api/teams"), &team).await;
        assert!(status.contains(" 201 "), "{status}");
        let (status, body) = exchange(address, &head("GET /api/activity?limit=1"), "").await;
        assert!(status.contains(" 200 "), "{status}");
        let entries: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(entries[0]["action"], "create_team");
        assert_eq!(entries[0]["address"], recorded);
        server.abort();
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn sign_ins_and_sign_outs_record_the_address() {
    let pool = common::test_db().await;
    let provider = Provider::authentik().await;
    let state = common::sign_in::state(&pool, &provider, &[]);
    let service = router(state).layer(Extension(Peer("192.0.2.7:40000".parse().unwrap())));

    let mut browser = Browser::new(&service);
    let reply = browser.sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
    let request = Request::post("/api/sign-out")
        .header(header::ORIGIN, ORIGIN)
        .header(
            header::COOKIE,
            format!("{COOKIE}={}", browser.cookies[COOKIE]),
        )
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&service, request).await.status, StatusCode::NO_CONTENT);
    // Refused, with a token that names somebody.
    provider.claim("groups", json!(["others"]));
    let reply = Browser::new(&service).sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    // Refused, with a token that cannot be believed: it names nobody.
    provider.behaviour().alg = "none";
    let reply = Browser::new(&service).sign_in(&provider).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

    let entries = entries(&pool).await;
    assert_eq!(entries.last().unwrap().actor_label, "unknown");
    let seen: Vec<_> = entries
        .iter()
        .map(|entry| (entry.action.as_str(), entry.address.as_deref()))
        .collect();
    let address = Some("192.0.2.7");
    assert_eq!(
        seen,
        [
            ("sign_in", address),
            ("sign_out", address),
            ("sign_in", address),
            ("sign_in", address)
        ]
    );

    common::drop_test_db(pool).await;
}
