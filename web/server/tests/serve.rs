//! Starting, stopping and the health check.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::routing::get;
use axum::Router;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use triple_c_web::serve::{health, serve};

async fn listener() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

/// Sends a GET and returns everything that comes back.
async fn request(address: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer).await;
    answer
}

/// A server whose `/slow` says when it has a request and answers after
/// `takes`. Returns its address, those arrivals, what stops it, and its task.
#[allow(clippy::type_complexity)]
async fn slow_server(
    takes: Duration,
    grace: Duration,
) -> (
    SocketAddr,
    mpsc::UnboundedReceiver<()>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (arrived, arrivals) = mpsc::unbounded_channel();
    let router = Router::new().route(
        "/slow",
        get(move || async move {
            arrived.send(()).unwrap();
            tokio::time::sleep(takes).await;
            "finished"
        }),
    );
    let (listener, address) = listener().await;
    let (stop, stopped) = oneshot::channel::<()>();
    let stopped = async move {
        let _ = stopped.await;
    };
    let server = tokio::spawn(serve(listener, router, stopped, grace));
    (address, arrivals, stop, server)
}

#[tokio::test]
async fn stopping_finishes_the_running_request_and_takes_no_new_one() {
    let takes = Duration::from_millis(500);
    let (address, mut arrivals, stop, server) = slow_server(takes, Duration::from_secs(10)).await;
    let running = tokio::spawn(request(address, "/slow"));
    arrivals.recv().await.unwrap();
    stop.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert!(TcpStream::connect(address).await.is_err());
    assert!(!server.is_finished());
    assert!(running.await.unwrap().ends_with("finished"));
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn stopping_waits_only_so_long() {
    let grace = Duration::from_millis(200);
    let (address, mut arrivals, stop, server) = slow_server(Duration::from_secs(60), grace).await;
    let running = tokio::spawn(request(address, "/slow"));
    arrivals.recv().await.unwrap();
    let start = Instant::now();
    stop.send(()).unwrap();

    server.await.unwrap().unwrap();
    assert!(start.elapsed() >= grace);
    assert!(start.elapsed() < Duration::from_secs(10));
    running.abort();
}

#[tokio::test]
async fn the_health_check_asks_a_running_service() {
    let router = Router::new().route("/healthz", get(|| async { "ok" }));
    let (listener, address) = listener().await;
    let server = tokio::spawn(serve(
        listener,
        router,
        std::future::pending(),
        Duration::ZERO,
    ));
    // As the container has it: listening everywhere, asked on this machine.
    let everywhere = SocketAddr::from(([0, 0, 0, 0], address.port()));
    for address in [address, everywhere] {
        health(address).await.unwrap();
    }
    server.abort();
    let _ = server.await;
    assert!(health(address).await.is_err());
}

#[tokio::test]
async fn the_health_check_refuses_another_answer() {
    let (listener, address) = listener().await;
    let server = tokio::spawn(serve(
        listener,
        Router::new(),
        std::future::pending(),
        Duration::ZERO,
    ));
    let error = health(address).await.unwrap_err();
    assert!(error.contains("404"), "{error}");
    server.abort();
}

#[cfg(unix)]
mod binary {
    use std::process::{Child, Command, Stdio};

    use super::*;

    /// The service's binary, set up to listen on `address`.
    fn command(address: SocketAddr, database_url: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_triple-c-web"));
        command
            .env_clear()
            .env("TCW_PUBLIC_URL", "http://localhost:8080")
            .env("TCW_LISTEN", address.to_string())
            .env("TCW_DATABASE_URL", database_url)
            .env("TCW_OIDC_ISSUER", "https://id.example.com")
            .env("TCW_OIDC_CLIENT_ID", "triple-c")
            .env("TCW_OIDC_CLIENT_SECRET", "unused")
            .env(
                "TCW_MASTER_KEY",
                "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            )
            .env("TCW_ADMIN_GROUP", "admins")
            .stdout(Stdio::null());
        command
    }

    /// Kills the service if the test fails.
    struct Service(Child);

    impl Drop for Service {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Service {
        async fn stop(mut self, signal: &str) {
            let sent = Command::new("kill")
                .args([signal, &self.0.id().to_string()])
                .status()
                .unwrap();
            assert!(sent.success());
            for _ in 0..1000 {
                if let Some(status) = self.0.try_wait().unwrap() {
                    assert_eq!(status.code(), Some(0), "{signal}: {status}");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("still running after {signal}");
        }
    }

    /// An address nobody listens on.
    async fn free_address() -> SocketAddr {
        listener().await.1
    }

    #[tokio::test]
    async fn a_signal_stops_the_service_with_success() {
        let pool = common::test_db().await;
        let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
            .fetch_one(&pool)
            .await
            .unwrap();
        let mut url = url::Url::parse(&common::database_url()).unwrap();
        url.query_pairs_mut()
            .append_pair("options[search_path]", &schema);

        for signal in ["-TERM", "-INT"] {
            let address = free_address().await;
            let service = Service(command(address, url.as_str()).spawn().unwrap());
            let started = async {
                while health(address).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(20), started)
                .await
                .expect("the service did not start");

            // `--health` asks the one that is running.
            let check = command(address, url.as_str())
                .arg("--health")
                .status()
                .unwrap();
            assert!(check.success());
            service.stop(signal).await;
            let check = command(address, url.as_str())
                .arg("--health")
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert_eq!(check.code(), Some(1));
        }
        common::drop_test_db(pool).await;
    }

    #[tokio::test]
    async fn a_signal_stops_a_service_that_is_still_starting() {
        // A database that takes the connection and never answers.
        let (database, address) = listener().await;
        let url = format!("postgres://tcw@{address}/tcw");
        let service = Service(command(free_address().await, &url).spawn().unwrap());
        let _connection = database.accept().await.unwrap();
        service.stop("-TERM").await;
    }

    #[test]
    fn unknown_arguments_are_refused() {
        let status = Command::new(env!("CARGO_BIN_EXE_triple-c-web"))
            .env_clear()
            .arg("--version")
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(1));
    }
}

mod common;
