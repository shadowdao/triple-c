//! Starting, stopping and the health check.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::routing::{get, post};
use axum::Router;
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use triple_c_web::memory::{SOCKET, SOCKET_BUFFER};
use triple_c_web::serve::{health, serve};

/// Longer than any test here takes.
const HEADER_TIMEOUT: Duration = Duration::from_secs(60);

async fn listener() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

/// Waits until nobody can connect. A process that another test here is starting
/// has a copy of the listener for a moment.
async fn refuses(address: SocketAddr) {
    let refused = async {
        while TcpStream::connect(address).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), refused)
        .await
        .expect("it still takes connections");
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
    tokio::task::JoinHandle<()>,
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
    let server = tokio::spawn(serve(
        listener,
        router,
        stopped,
        std::future::ready(()),
        HEADER_TIMEOUT,
        grace,
    ));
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

    refuses(address).await;
    assert!(!server.is_finished());
    assert!(running.await.unwrap().ends_with("finished"));
    server.await.unwrap();
}

/// The time for the running requests starts after what closes the WebSockets,
/// and nobody gets a new one meanwhile.
#[tokio::test]
async fn closing_comes_before_the_grace_period() {
    let (listener, address) = listener().await;
    let grace = Duration::from_millis(200);
    let (closing, was_closing) = oneshot::channel();
    let (go_on, may_go_on) = oneshot::channel::<()>();
    let closing = async move {
        closing.send(()).unwrap();
        let _ = may_go_on.await;
    };
    let (arrived, mut arrivals) = mpsc::unbounded_channel();
    let slow = get(async move || {
        arrived.send(()).unwrap();
        std::future::pending::<()>().await
    });
    let (stop, stopped) = oneshot::channel::<()>();
    let stopped = async move {
        let _ = stopped.await;
    };
    let router = Router::new().route("/slow", slow);
    let server = tokio::spawn(serve(
        listener,
        router,
        stopped,
        closing,
        HEADER_TIMEOUT,
        grace,
    ));
    let running = tokio::spawn(request(address, "/slow"));
    arrivals.recv().await.unwrap();

    stop.send(()).unwrap();
    was_closing.await.unwrap();
    refuses(address).await;
    tokio::time::sleep(grace * 2).await;
    assert!(!server.is_finished());

    let start = Instant::now();
    go_on.send(()).unwrap();
    server.await.unwrap();
    assert!(start.elapsed() >= grace);
    running.abort();
}

#[tokio::test]
async fn stopping_waits_only_so_long() {
    let grace = Duration::from_millis(200);
    let (address, mut arrivals, stop, server) = slow_server(Duration::from_secs(60), grace).await;
    let running = tokio::spawn(request(address, "/slow"));
    arrivals.recv().await.unwrap();
    let start = Instant::now();
    stop.send(()).unwrap();

    server.await.unwrap();
    assert!(start.elapsed() >= grace);
    assert!(start.elapsed() < Duration::from_secs(10));
    running.abort();
}

#[tokio::test]
async fn a_client_must_send_its_headers_in_time() {
    let header_timeout = Duration::from_millis(300);
    // The answer may take longer than that.
    let router = Router::new().route(
        "/",
        get(async move || {
            tokio::time::sleep(header_timeout * 2).await;
            "answered"
        }),
    );
    let (listener, address) = listener().await;
    let server = tokio::spawn(serve(
        listener,
        router,
        std::future::pending(),
        std::future::ready(()),
        header_timeout,
        Duration::ZERO,
    ));
    let whole = "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";

    for (sent, answers) in [
        ("", 0),
        ("GET / HTTP/1.1\r\nHost: local", 0),
        // One request is answered, and then no other comes, or half of one.
        (whole, 1),
        (&format!("{whole}GET / HT"), 1),
    ] {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let start = Instant::now();
        stream.write_all(sent.as_bytes()).await.unwrap();
        let mut answer = String::new();
        // To the end, which comes when the server closes the connection.
        let closed = stream.read_to_string(&mut answer);
        let closed = tokio::time::timeout(Duration::from_secs(5), closed).await;
        assert!(closed.is_ok(), "{sent:?} is still connected");
        assert!(start.elapsed() >= header_timeout, "{sent:?}");
        assert_eq!(answer.matches("answered").count(), answers, "{sent:?}");
    }
    server.abort();
}

#[tokio::test]
async fn a_client_that_trickles_its_headers_is_cut_off() {
    let header_timeout = Duration::from_millis(300);
    let (listener, address) = listener().await;
    let server = tokio::spawn(serve(
        listener,
        Router::new(),
        std::future::pending(),
        std::future::ready(()),
        header_timeout,
        Duration::ZERO,
    ));
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
    let trickle = async {
        // Fails once the server has closed the connection.
        while stream.write_all(b"X-More: 1\r\n").await.is_ok() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let cut_off = tokio::time::timeout(Duration::from_secs(5), trickle).await;
    assert!(cut_off.is_ok(), "still connected");
    server.abort();
}

#[tokio::test]
async fn the_health_check_asks_a_running_service() {
    let router = Router::new().route("/healthz", get(|| async { "ok" }));
    let (listener, address) = listener().await;
    let server = tokio::spawn(serve(
        listener,
        router,
        std::future::pending(),
        std::future::ready(()),
        HEADER_TIMEOUT,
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
        std::future::ready(()),
        HEADER_TIMEOUT,
        Duration::ZERO,
    ));
    let error = health(address).await.unwrap_err();
    assert!(error.contains("404"), "{error}");
    server.abort();
}

#[cfg(unix)]
mod binary {
    use std::process::{Child, Command, Stdio};

    use triple_c_web::jobs::{self, JobKind};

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

    /// The URL that leads to the schema of `pool`.
    async fn url_of(pool: &sqlx::PgPool) -> url::Url {
        let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
            .fetch_one(pool)
            .await
            .unwrap();
        let mut url = url::Url::parse(&common::database_url()).unwrap();
        url.query_pairs_mut()
            .append_pair("options[search_path]", &schema);
        url
    }

    #[tokio::test]
    async fn what_has_expired_is_removed_at_start() {
        let pool = common::test_db().await;
        let user = common::add_user(&pool, "ann", false, &[]).await;
        for (minutes, kept) in [(9, "new"), (11, "old")] {
            sqlx::query(
                "INSERT INTO sign_in_attempts
                     (state_hash, nonce, pkce_verifier, return_to, browser_hash, created_at)
                 VALUES (convert_to($1, 'UTF8'), $1, '', '/', '', now() - make_interval(mins => $2))",
            )
            .bind(kept)
            .bind(minutes)
            .execute(&pool)
            .await
            .unwrap();
        }
        // In use, but 25 hours old, which is over the default maximum.
        for hours in [23, 25] {
            sqlx::query(
                "INSERT INTO sessions (token_hash, user_id, created_at)
                 VALUES (int4send($2), $1, now() - make_interval(hours => $2))",
            )
            .bind(user)
            .bind(hours)
            .execute(&pool)
            .await
            .unwrap();
        }

        let address = free_address().await;
        let url = url_of(&pool).await;
        let service = Service(command(address, url.as_str()).spawn().unwrap());

        let pruned = async {
            loop {
                let attempts: Vec<String> =
                    sqlx::query_scalar("SELECT nonce FROM sign_in_attempts")
                        .fetch_all(&pool)
                        .await
                        .unwrap();
                let sessions = common::sign_in::count(&pool, "sessions").await;
                if attempts == ["new"] && sessions == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), pruned)
            .await
            .expect("not everything that has expired was removed");
        service.stop("-TERM").await;
        common::drop_test_db(pool).await;
    }

    /// One that cannot come to much: its system has no machine.
    #[tokio::test]
    async fn jobs_are_worked_on() {
        let pool = common::test_db().await;
        let ann = common::add_user(&pool, "ann", false, &[]).await;
        let system = common::enrol::add_system(&pool, ann, "box").await;
        let mut tx = pool.begin().await.unwrap();
        let (kind, actor) = (JobKind::Create, common::jobs::actor());
        let job = jobs::enqueue(&mut tx, system, kind, serde_json::json!({}), actor);
        job.await.unwrap();
        tx.commit().await.unwrap();

        let address = free_address().await;
        let url = url_of(&pool).await;
        let service = Service(command(address, url.as_str()).spawn().unwrap());

        let (state, error) = common::jobs::ended(&pool, system).await;
        assert_eq!(state, "failed");
        assert_eq!(error.as_deref(), Some("the system has no machine"));
        service.stop("-TERM").await;
        common::drop_test_db(pool).await;
    }

    #[tokio::test]
    async fn a_signal_stops_the_service_with_success() {
        let pool = common::test_db().await;
        let url = url_of(&pool).await;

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

const MIB: usize = 1 << 20;

/// What the kernel holds for the service's end of its one connection: bytes to
/// send, and bytes received that nobody has read. It counts as the service's
/// memory too.
fn queued(service: SocketAddr) -> (usize, usize) {
    const ESTABLISHED: &str = "01";
    let port = format!(":{:04X}", service.port());
    let sockets = std::fs::read_to_string("/proc/net/tcp").unwrap();
    let ours = sockets.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let is_ours = fields[1].ends_with(&port) && fields[3] == ESTABLISHED;
        is_ours.then(|| fields[4].split_once(':').unwrap())
    });
    let (to_send, unread) = ours.expect("there is no connection");
    let number = |hex| usize::from_str_radix(hex, 16).unwrap();
    (number(to_send), number(unread))
}

/// Without a limit it would be 4 MiB: as long as the client reads, the kernel
/// makes more and more room.
#[tokio::test(flavor = "multi_thread")]
async fn little_waits_for_a_client_that_stops_reading() {
    let endless = get(async || {
        let piece = || Ok::<_, Infallible>(Bytes::from_static(&[b'x'; 16 * 1024]));
        Body::from_stream(futures_util::stream::repeat_with(piece))
    });
    let (listener, address) = listener().await;
    let server = tokio::spawn(serve(
        listener,
        Router::new().route("/endless", endless),
        std::future::pending(),
        std::future::ready(()),
        HEADER_TIMEOUT,
        HEADER_TIMEOUT,
    ));
    let mut client = TcpStream::connect(address).await.unwrap();
    let request = b"GET /endless HTTP/1.1\r\nHost: localhost\r\n\r\n";
    client.write_all(request).await.unwrap();

    let mut read = 0;
    let mut piece = vec![0; 64 * 1024];
    while read < 64 * MIB {
        read += client.read(&mut piece).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let (to_send, _) = queued(address);
    assert!((1..=SOCKET).contains(&to_send), "{} KiB", to_send / 1024);
    server.abort();
}

/// The same, the other way round.
#[tokio::test(flavor = "multi_thread")]
async fn little_waits_for_a_handler_that_stops_reading() {
    let take = post(async |mut body: Body| {
        let mut taken = 0;
        while taken < 64 * MIB {
            let frame = body.frame().await.unwrap().unwrap();
            taken += frame.data_ref().unwrap().len();
        }
        std::future::pending::<()>().await
    });
    let (listener, address) = listener().await;
    let server = tokio::spawn(serve(
        listener,
        Router::new().route("/take", take),
        std::future::pending(),
        std::future::ready(()),
        HEADER_TIMEOUT,
        HEADER_TIMEOUT,
    ));
    let mut client = TcpStream::connect(address).await.unwrap();
    let head = b"POST /take HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1000000000\r\n\r\n";
    client.write_all(head).await.unwrap();

    let piece = [b'x'; 64 * 1024];
    let half_a_second = Duration::from_millis(500);
    while let Ok(written) = tokio::time::timeout(half_a_second, client.write(&piece)).await {
        written.unwrap();
    }

    let (_, unread) = queued(address);
    assert!(
        (1..=2 * SOCKET_BUFFER).contains(&unread),
        "{} KiB",
        unread / 1024
    );
    server.abort();
}

/// They are read into memory before anybody knows whose request it is.
#[tokio::test]
async fn headers_have_a_largest_size() {
    let (address, _arrivals, _stop, server) =
        slow_server(Duration::ZERO, Duration::from_secs(1)).await;
    for (size, expected) in [(32, "200"), (200, "431")] {
        let header = "x".repeat(size * 1024);
        let mut client = TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET /slow HTTP/1.1\r\nHost: localhost\r\nX: {header}\r\nConnection: close\r\n\r\n"
        );
        // It may answer, and close, before it has everything.
        let _ = client.write_all(request.as_bytes()).await;
        let mut answer = [0; 12];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer[9..], expected.as_bytes(), "{size} KiB");
    }
    server.abort();
}
