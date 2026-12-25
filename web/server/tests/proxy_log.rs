//! What the log says when connections are refused, and when the reverse proxy
//! is not named in `TCW_TRUSTED_PROXIES`. In a test binary of its own, which
//! has the whole process's log to itself.

use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

use axum::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::Level;
use triple_c_web::memory::{MOST_PLAIN, MOST_PLAIN_PER_ADDRESS};
use triple_c_web::serve::{serve, Limits};

mod common;

use common::log::Log;

/// The service on this machine's own address, where nobody counts as local.
async fn start(trusted: &str) -> SocketAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    // Sends nothing.
    socket.connect("192.0.2.1:9").unwrap();
    let here = socket.local_addr().unwrap().ip();
    let listener = TcpListener::bind((here, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let minute = Duration::from_secs(60);
    let limits = Limits {
        trusted: match trusted {
            "" => Vec::new(),
            _ => vec![format!("{here}/32").parse().unwrap()],
        },
        ..minute.into()
    };
    let router = Router::new().route("/", axum::routing::get(async || "here"));
    let (forever, done) = (std::future::pending(), std::future::ready(()));
    tokio::spawn(serve(listener, router, forever, done, limits, minute));
    address
}

/// Sends a request for `client`, if there is one, and keeps the connection.
async fn ask(service: SocketAddr, client: Option<String>) -> TcpStream {
    let mut stream = TcpStream::connect(service).await.unwrap();
    if let Some(client) = client {
        let request = format!("GET / HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: {client}\r\n\r\n");
        // It may be refused before it was read.
        let _ = stream.write_all(request.as_bytes()).await;
        let _ = stream.read(&mut [0; 1024]).await;
    }
    stream
}

#[tokio::test]
async fn a_proxy_that_is_not_trusted_can_be_found_in_the_log() {
    let log = Log::capture(Level::WARN);
    let said = async |parts: &[&str]| {
        let start = std::time::Instant::now();
        let mut text = String::new();
        while text.is_empty() && start.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(10)).await;
            text = log.take();
        }
        // Another line would come now.
        tokio::time::sleep(Duration::from_millis(200)).await;
        text += &log.take();
        assert_eq!(text.lines().count(), 1, "{text}");
        for part in parts {
            assert!(text.contains(part), "{part}: {text}");
        }
    };

    // It speaks for others, and nobody listens. Once is enough.
    let service = start("").await;
    let peer = service.ip().to_string();
    let mut open = Vec::new();
    for n in 0..5 {
        open.push(ask(service, Some(format!("198.51.100.{n}"))).await);
    }
    let setting = "TCW_TRUSTED_PROXIES";
    said(&[&peer, "X-Forwarded-For", setting]).await;
    // So all of them are one client, which has too many.
    while open.len() < MOST_PLAIN_PER_ADDRESS + 5 {
        open.push(ask(service, None).await);
    }
    said(&[&peer, "already has 32 connections", setting]).await;
    drop(open);

    // Whom a proxy speaks for can have too many as well.
    let service = start("here").await;
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN_PER_ADDRESS + 5 {
        open.push(ask(service, Some("198.51.100.77".into())).await);
    }
    said(&["198.51.100.77 already has 32 connections"]).await;
    drop(open);

    // And all of them together.
    let service = start("here").await;
    let mut open = Vec::new();
    for n in 0..MOST_PLAIN + 5 {
        open.push(ask(service, Some(format!("198.51.100.{n}"))).await);
    }
    said(&["the service is full", "too many HTTP connections"]).await;
}
