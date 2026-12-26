//! That nothing secret of a port is in the log, whatever is logged. In a test binary of its
//! own, which has the whole process's log to itself.

use axum::http::{Method, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::Level;
use triple_c_web::serve::serve;

mod common;

use common::log::Log;
use common::machine::soon;
use common::ports::*;
use common::terminals::Fake;

#[tokio::test(flavor = "multi_thread")]
async fn no_code_cookie_name_or_path_is_in_the_log() {
    // Everything, also what the service's own filter would leave out.
    let log = Log::capture(Level::TRACE);
    let world = World::new().await;
    let name = world.open(3000).await;
    let mut browser = world.browser();
    let reply = browser.asks(&name, "/s3cret-path?s3cret-query", "document");
    let reply = reply.await;
    browser.keep(&reply);
    let (_, hash, _) = leads_to(&reply);
    let ask = browser.cookies[0].clone();
    let code = code(&world.client, &name, &hash).await;
    let to_enter = ask_to_enter(&world.client, &name, &hash, "/s3cret-path").await;
    assert_eq!(to_enter.status, StatusCode::OK);
    let entered = browser.enters(&name, &code).await;
    assert_eq!(entered.status, StatusCode::NO_CONTENT);
    browser.keep(&entered);
    browser.asks(&name, "/s3cret-path", "document").await;
    let state = &world.state;
    let parsed = triple_c_web::hosts::PortName::parse(&name).unwrap();
    let mut headers = axum::http::HeaderMap::new();
    let cookie = format!("__Host-tcw-port={}; s3cret-cookie=1", browser.token());
    headers.insert("cookie", cookie.parse().unwrap());
    let admitted = state.ports.admit(state, &parsed, &headers, None).await;
    tracing::info!("{admitted:?} {parsed:?}");

    // Something is there, and answers with what nobody else may read either.
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let answer = "HTTP/1.1 200 OK\r\nX-S3cret: s3cret\r\nSet-Cookie: s3cret=s3cret\r\n\
                  Content-Length: 6\r\n\r\ns3cret";
    fake.listen(false, 3000, answer);

    // Over the network too, with what the server itself logs of a request.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let hour = std::time::Duration::from_secs(3600);
    let router = world.router.clone();
    let forever = std::future::pending();
    let server = tokio::spawn(serve(listener, router, forever, async {}, hour, hour));
    for (method, path, body) in [
        ("GET", "/s3cret-path?s3cret-query", ""),
        ("POST", "/s3cret-path?s3cret-query", "s3cret-body"),
        ("GET", "/.triple-c/open", ""),
        ("GET", "/.triple-c/enter", ""),
        ("POST", "/.triple-c/enter", &*code),
    ] {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: {name}.example.com\r\norigin: \
             https://{name}.example.com\r\ncookie: {}={}; {cookie}\r\nx-s3cret: s3cret\r\n\
             sec-fetch-site: same-origin\r\n\
             connection: close\r\ncontent-length: {}\r\n\r\n{body}",
            ask.0,
            ask.1,
            body.len(),
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        soon(stream.read_to_string(&mut answer)).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 "), "{answer}");
        if path.starts_with("/s3cret-path") {
            assert!(answer.ends_with("s3cret"), "{answer}");
        }
    }
    // Nor of an answer that makes no sense.
    fake.listen(false, 3000, "s3cret answer\r\n\r\n");
    let failed = browser.asks(&name, "/s3cret-path", "script").await;
    assert_eq!(failed.status, StatusCode::BAD_GATEWAY);

    // Failures are logged with their cause, and that is no reason to say more.
    let stranger = world.browser().with_token(&"s".repeat(43));
    let rename = "ALTER TABLE port_sessions RENAME TO away";
    sqlx::query(rename).execute(&world.pool).await.unwrap();
    let failed = stranger.asks(&name, "/s3cret-path", "script").await;
    assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    let other = common::ports::code(&world.client, &name, &hash).await;
    let failed = browser.enters(&name, &other).await;
    assert!(failed.status.is_server_error());
    let rename = "ALTER TABLE port_codes RENAME TO away_too";
    sqlx::query(rename).execute(&world.pool).await.unwrap();
    let failed = ask_to_enter(&world.client, &name, &hash, "/s3cret-path").await;
    assert!(failed.status.is_server_error());
    let rename = "ALTER TABLE ports RENAME TO away_as_well";
    sqlx::query(rename).execute(&world.pool).await.unwrap();
    let path = format!("{}/3000", world.path());
    let failed = world.client.send(Method::DELETE, &path, None).await;
    assert!(failed.status.is_server_error());
    assert!(world.try_open(3001).await.status.is_server_error());

    let text = log.take();
    assert!(text.contains("DEBUG"));
    assert!(
        text.contains("INSERT INTO port_codes"),
        "no statement was logged"
    );
    assert!(text.contains("nobody can say who may see a port"));
    assert!(text.contains("internal error"));
    let session = world.client.token.as_deref().unwrap();
    let stranger = "s".repeat(43);
    for secret in [
        "s3cret",
        &*name,
        &hash,
        &ask.0,
        &ask.1,
        &code,
        &other,
        browser.token(),
        session,
        &stranger,
    ] {
        let line = text.lines().find(|line| line.contains(secret));
        assert_eq!(line, None);
    }
    server.abort();
    world.finish().await;
}
