//! Starting, stopping and the health check.

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::Request;
use axum::routing::{any, get, post};
use axum::{Extension, Router};
use http_body_util::BodyExt;
use rustix::process::{getrlimit, setrlimit, Resource};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use triple_c_web::hub::Hub;
use triple_c_web::memory::{
    MORE_FROM_HERE, MOST_PLAIN, MOST_PLAIN_PER_ADDRESS, MOST_PORT_REQUESTS_PER_USER, SOCKET,
    SOCKET_BUFFER,
};
use triple_c_web::serve::{health, serve, Limits, Place};

/// Longer than any test here takes, and than any waits for something.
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
    tokio::time::timeout(common::machine::HANGS, refused)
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
        let closed = tokio::time::timeout(Duration::from_secs(20), closed).await;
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
    let cut_off = tokio::time::timeout(Duration::from_secs(20), trickle).await;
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
        common::ends_with_the_test(&mut command)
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
        tokio::time::timeout(common::machine::HANGS, pruned)
            .await
            .expect("not everything that has expired was removed");
        service.stop("-TERM").await;
        common::drop_test_db(pool).await;
    }

    /// With the setting, not everybody behind the proxy is one client.
    #[tokio::test]
    async fn the_proxies_of_the_setting_are_believed() {
        let pool = common::test_db().await;
        let url = url_of(&pool).await;
        // How many of these get an answer, each from another client.
        let answered = async |proxies: Option<&str>| {
            let address = SocketAddr::new(outer_address(), free_address().await.port());
            let mut command = command(address, url.as_str());
            command.envs(proxies.map(|proxies| ("TCW_TRUSTED_PROXIES", proxies)));
            let service = Service(command.spawn().unwrap());
            for _ in 0..500 {
                if TcpStream::connect(address).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let mut open = Vec::new();
            for n in 0..2 * MOST_PLAIN_PER_ADDRESS {
                let client = format!("198.51.100.{n}");
                let (stream, status) = asks(address, &client, "/healthz").await;
                if status == 200 {
                    open.push(stream);
                }
            }
            let count = open.len();
            drop(open);
            service.stop("-TERM").await;
            count
        };
        let here = format!("{}/32", outer_address());
        assert_eq!(answered(Some(&here)).await, 2 * MOST_PLAIN_PER_ADDRESS);
        assert_eq!(answered(None).await, MOST_PLAIN_PER_ADDRESS);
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
            tokio::time::timeout(common::machine::HANGS, started)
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

/// Waits until the kernel holds something of what `which` says. A machine that is busy may
/// not run the service for longer than a test waits otherwise.
async fn until_queued(service: SocketAddr, which: fn((usize, usize)) -> usize) {
    let something = async {
        while which(queued(service)) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), something)
        .await
        .expect("nothing waits");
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
    until_queued(address, |(to_send, _)| to_send).await;
    // So that more could come.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let (to_send, _) = queued(address);
    assert!(to_send <= SOCKET, "{} KiB", to_send / 1024);
    server.abort();
}

/// The same, the other way round.
#[tokio::test(flavor = "multi_thread")]
async fn little_waits_for_a_handler_that_stops_reading() {
    let (stops, mut stopped) = mpsc::channel(1);
    let take = post(async move |mut body: Body| {
        let mut taken = 0;
        while taken < 64 * MIB {
            let frame = body.frame().await.unwrap().unwrap();
            taken += frame.data_ref().unwrap().len();
        }
        stops.send(()).await.unwrap();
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
    let fill = async {
        let mut has_stopped = false;
        loop {
            has_stopped = has_stopped || stopped.try_recv().is_ok();
            match tokio::time::timeout(half_a_second, client.write(&piece)).await {
                Ok(written) => drop(written.unwrap()),
                // Before that the handler was only slow.
                Err(_) if has_stopped => break,
                Err(_) => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(60), fill)
        .await
        .expect("the handler did not get what it takes");
    until_queued(address, |(_, unread)| unread).await;

    let (_, unread) = queued(address);
    assert!(unread <= 2 * SOCKET_BUFFER, "{} KiB", unread / 1024);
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

/// A server that takes connections at every address of this machine, believes
/// proxies at 127.0.0.0/8 if `is_proxied`, and allows `header_timeout` for
/// headers. `/endless` never comes to its end, and `/ws` is a WebSocket, which
/// keeps its place if it is asked to with `/ws/keep`.
async fn guarded_server(is_proxied: bool, header_timeout: Duration) -> (SocketAddr, Server) {
    let trusted = is_proxied.then(|| "127.0.0.0/8".parse().unwrap());
    limited_server(Limits {
        trusted: trusted.into_iter().collect(),
        ..header_timeout.into()
    })
    .await
}

/// The same with these limits. `/much` is more than the kernel sends by itself,
/// and `/ws/over` is closed by the service at once.
async fn limited_server(limits: Limits) -> (SocketAddr, Server) {
    allow_many_files();
    let endless = async || {
        let piece = || Ok::<_, Infallible>(Bytes::from_static(&[b'x'; 16 * 1024]));
        Body::from_stream(futures_util::stream::repeat_with(piece))
    };
    let over = async |upgrade: WebSocketUpgrade| upgrade.on_upgrade(async |_| {});
    let socket = |is_kept: bool| {
        any(
            async move |Extension(place): Extension<Place>, upgrade: WebSocketUpgrade| {
                upgrade.on_upgrade(async move |mut socket| {
                    if !is_kept {
                        place.becomes(());
                    }
                    while let Some(Ok(_)) = socket.recv().await {}
                })
            },
        )
    };
    let router = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/connect", get(|| async { "a system" }))
        .route("/endless", get(endless))
        // Fits into the kernel's buffers, so that the service is done with it.
        .route("/part", get(async || vec![b'x'; SOCKET_BUFFER]))
        .route("/much", get(async || vec![b'x'; MUCH]))
        .route("/ws/over", any(over))
        .route("/ws", socket(false))
        .route("/ws/keep", socket(true));
    let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(serve(
        listener,
        router,
        std::future::pending(),
        std::future::ready(()),
        limits,
        Duration::ZERO,
    ));
    (SocketAddr::from(([127, 0, 0, 1], port)), Server(server))
}

/// Both ends of every connection are open in this process, and in others of its
/// tests at the same time: more than the 1024 files that are usual.
fn allow_many_files() {
    let mut limit = getrlimit(Resource::Nofile);
    let enough = 8192.min(limit.maximum.unwrap_or(u64::MAX));
    if limit.current.is_some_and(|current| current < enough) {
        limit.current = Some(enough);
        setrlimit(Resource::Nofile, limit).unwrap();
    }
}

/// Ends with the test.
struct Server(tokio::task::JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// An address of this machine that is not the loopback one.
fn outer_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    // Sends nothing, and only chooses the way there.
    socket.connect("192.0.2.1:9").unwrap();
    socket.local_addr().unwrap().ip()
}

/// Connects, sends `head` with the end of the headers if there is any, and
/// returns the connection and the status it gets: 0 if nothing comes soon.
async fn sends(address: SocketAddr, head: &str) -> (TcpStream, u16) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    if !head.is_empty() {
        let head = format!("{head}\r\nHost: localhost\r\n\r\n");
        // It may be refused before it was read.
        let _ = stream.write_all(head.as_bytes()).await;
    }
    let mut answer = [0; 12];
    let read = stream.read_exact(&mut answer);
    let read = tokio::time::timeout(Duration::from_secs(2), read).await;
    let status = match read {
        Ok(Ok(_)) => std::str::from_utf8(&answer[9..]).unwrap().parse().unwrap(),
        _ => 0,
    };
    (stream, status)
}

/// As a proxy passes on what `client` asks for.
async fn asks(proxied: SocketAddr, client: &str, path: &str) -> (TcpStream, u16) {
    let head = format!("GET {path} HTTP/1.1\r\nX-Forwarded-For: 203.0.113.9, {client}");
    sends(proxied, &head).await
}

/// Asks until the answer has this status: the service takes a moment to see that
/// a connection is gone, or whom it serves now.
async fn until_answered(proxied: SocketAddr, client: &str, status: u16) {
    let start = Instant::now();
    while asks(proxied, client, "/healthz").await.1 != status {
        assert!(start.elapsed() < common::machine::HANGS, "never {status}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Opens `count` connections that say nothing.
async fn silent(address: SocketAddr, count: usize) -> Vec<TcpStream> {
    let mut silent = Vec::new();
    for _ in 0..count {
        silent.push(TcpStream::connect(address).await.unwrap());
    }
    // Until the service has seen them all.
    tokio::time::sleep(Duration::from_millis(200)).await;
    silent
}

#[tokio::test]
async fn one_address_cannot_use_up_the_connections() {
    let (here, _server) = guarded_server(false, HEADER_TIMEOUT).await;
    let outside = SocketAddr::new(outer_address(), here.port());
    let slow = silent(outside, MOST_PLAIN * 2).await;

    let (_, status) = sends(outside, "GET /healthz HTTP/1.1").await;
    assert_eq!(status, 503);
    // Others have all that is left, which is most of it.
    let others = MOST_PLAIN - MOST_PLAIN_PER_ADDRESS;
    let mut open = silent(here, others - 1).await;
    let (last, status) = sends(here, "GET /healthz HTTP/1.1").await;
    assert_eq!(status, 200);
    open.push(last);

    // Those that were refused were closed, and nothing else is.
    let mut refused = 0;
    for mut stream in slow {
        let mut text = String::new();
        let read = stream.read_to_string(&mut text);
        if tokio::time::timeout(Duration::from_millis(20), read)
            .await
            .is_ok()
        {
            assert!(text.starts_with("HTTP/1.1 503 "), "{text}");
            assert!(text.contains("the service is full"), "{text}");
            refused += 1;
        }
    }
    assert_eq!(refused, MOST_PLAIN * 2 - MOST_PLAIN_PER_ADDRESS);
}

#[tokio::test]
async fn the_health_check_gets_through_when_the_service_is_full() {
    let (here, _server) = guarded_server(false, HEADER_TIMEOUT).await;
    let _slow = silent(here, MOST_PLAIN).await;
    health(here).await.unwrap();
    // It has only a few places of its own.
    let _more = silent(here, MORE_FROM_HERE).await;
    assert!(health(here).await.is_err());
}

#[tokio::test]
async fn slow_connections_make_room_in_time() {
    let header_timeout = Duration::from_secs(1);
    let (here, _server) = guarded_server(true, header_timeout).await;
    let start = Instant::now();
    let _slow = silent(here, MOST_PLAIN).await;
    assert_eq!(asks(here, "198.51.100.1", "/healthz").await.1, 503);
    tokio::time::sleep_until((start + header_timeout * 2).into()).await;
    assert_eq!(asks(here, "198.51.100.1", "/healthz").await.1, 200);
}

/// Behind a proxy all connections are from one address, and only the request
/// says whose it is.
#[tokio::test]
async fn one_client_of_a_proxy_cannot_use_up_the_connections() {
    let (proxied, _server) = guarded_server(true, HEADER_TIMEOUT).await;
    let mut open = Vec::new();
    // They ask, and do not read the answer.
    for _ in 0..MOST_PLAIN_PER_ADDRESS {
        let (stream, status) = asks(proxied, "198.51.100.1", "/endless").await;
        assert_eq!(status, 200);
        open.push(stream);
    }
    assert_eq!(asks(proxied, "198.51.100.1", "/healthz").await.1, 429);
    // Its systems are not kept out: `/connect` has limits of its own.
    assert_eq!(asks(proxied, "198.51.100.1", "/connect").await.1, 200);
    // Others are not concerned. Whoever has one /64 of IPv6 may have 256.
    assert_eq!(asks(proxied, "198.51.100.2", "/healthz").await.1, 200);
    for n in 0..MOST_PLAIN_PER_ADDRESS {
        let client = format!("2001:db8:0:{n:x}::1");
        let (stream, status) = asks(proxied, &client, "/endless").await;
        assert_eq!(status, 200);
        open.push(stream);
    }
    assert_eq!(asks(proxied, "2001:db8:0:ff::1", "/healthz").await.1, 429);
    assert_eq!(asks(proxied, "2001:db8:0:100::1", "/healthz").await.1, 200);

    // There is room again once they are gone.
    drop(open);
    until_answered(proxied, "198.51.100.1", 200).await;
}

/// The next request on a connection may be somebody else's.
#[tokio::test]
async fn a_connection_counts_for_whom_it_serves() {
    let (proxied, _server) = guarded_server(true, HEADER_TIMEOUT).await;
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN_PER_ADDRESS {
        let (stream, status) = asks(proxied, "198.51.100.1", "/healthz").await;
        assert_eq!(status, 200);
        open.push(stream);
    }
    assert_eq!(asks(proxied, "198.51.100.1", "/healthz").await.1, 429);
    // Those it has go on, and are not in their own way.
    let again = "GET /healthz HTTP/1.1\r\nHost: localhost\r\nX-Forwarded-For: 198.51.100.1\r\n\r\n";
    open[0].write_all(again.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let first = tokio::time::timeout(common::machine::HANGS, open[0].read_buf(&mut answer));
    assert!(first.await.expect("no answer").unwrap() > 0);
    let read = async { while open[0].read_buf(&mut answer).await.unwrap() > 0 {} };
    let read = tokio::time::timeout(Duration::from_millis(300), read).await;
    assert!(read.is_err(), "it was closed");
    let answer = String::from_utf8(answer).unwrap();
    assert!(answer.contains("HTTP/1.1 200 "), "{answer}");
    assert_eq!(asks(proxied, "198.51.100.1", "/healthz").await.1, 429);
    for stream in &mut open {
        let head =
            "GET /healthz HTTP/1.1\r\nHost: localhost\r\nX-Forwarded-For: 198.51.100.2\r\n\r\n";
        stream.write_all(head.as_bytes()).await.unwrap();
    }
    until_answered(proxied, "198.51.100.2", 429).await;
    until_answered(proxied, "198.51.100.1", 200).await;
}

/// The end of a request for a WebSocket that a proxy passes on.
const UPGRADE: &str = " HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
     Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\
     X-Forwarded-For: 198.51.100.1";
/// More than one socket holds.
const MUCH: usize = 1 << 20;

/// Reads what there is, and says how much and whether it came to a good end.
async fn rest(stream: &mut TcpStream) -> (usize, bool) {
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut rest));
    let read = read.await.expect("it goes on");
    (rest.len(), read.is_ok())
}

/// The service is done with it, and the client is not: neither its memory nor
/// what a proxy holds for it is free yet.
#[tokio::test]
async fn a_websocket_counts_until_both_have_closed_it() {
    let closing = Duration::from_secs(8);
    let (proxied, _server) = limited_server(Limits {
        closing,
        trusted: vec!["127.0.0.0/8".parse().unwrap()],
        ..HEADER_TIMEOUT.into()
    })
    .await;
    let start = Instant::now();
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN_PER_ADDRESS {
        let (stream, status) = sends(proxied, &format!("GET /ws/over{UPGRADE}")).await;
        assert_eq!(status, 101);
        open.push(stream);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(asks(proxied, "198.51.100.1", "/healthz").await.1, 429);
    // One that is closed on both sides makes room.
    drop(open.pop());
    until_answered(proxied, "198.51.100.1", 200).await;
    assert!(
        start.elapsed() < closing,
        "the machine is too slow for this"
    );

    // The others are not waited for without end, and nothing is left of them:
    // with a mere end a proxy would wait for the client too.
    tokio::time::sleep(closing).await;
    until_answered(proxied, "198.51.100.1", 200).await;
    let mut stream = open.pop().unwrap();
    assert!(
        stream.write_all(b"x").await.is_err(),
        "it is not broken off"
    );
}

/// An answer that is written is in the kernel, and counts as long as it is.
#[tokio::test]
async fn an_answer_that_nobody_reads_counts_for_a_time() {
    let unread = Duration::from_secs(2);
    let (proxied, _server) = limited_server(Limits {
        unread,
        trusted: vec!["127.0.0.0/8".parse().unwrap()],
        ..HEADER_TIMEOUT.into()
    })
    .await;
    // One has been written, and the service closes; of the other there is more.
    for (path, more) in [("/part", "\r\nConnection: close"), ("/endless", "")] {
        let start = Instant::now();
        let mut open = Vec::new();
        for _ in 0..MOST_PLAIN_PER_ADDRESS {
            let head = format!("GET {path} HTTP/1.1\r\nX-Forwarded-For: 198.51.100.1{more}");
            let (stream, status) = sends(proxied, &head).await;
            assert_eq!(status, 200, "{path}");
            open.push(stream);
        }
        tokio::time::sleep(unread / 4).await;
        assert_eq!(
            asks(proxied, "198.51.100.1", "/healthz").await.1,
            429,
            "{path}"
        );
        assert!(start.elapsed() < unread, "the machine is too slow for this");
        // The kernel looks only from time to time, at longer and longer waits.
        tokio::time::sleep(unread * 3).await;
        assert_eq!(
            asks(proxied, "198.51.100.1", "/healthz").await.1,
            200,
            "{path}"
        );
        // What the client has already is all of the first.
        let is_whole = rest(&mut open[0]).await.1;
        assert_eq!(is_whole, path == "/part", "{path}");
    }
}

/// Whoever is slow is not cut off, as long as they take something.
#[tokio::test]
async fn a_slow_client_gets_all_of_its_answer() {
    let unread = Duration::from_secs(1);
    let (address, _server) = limited_server(Limits {
        unread,
        ..HEADER_TIMEOUT.into()
    })
    .await;
    let start = Instant::now();
    let head = "GET /much HTTP/1.1\r\nConnection: close";
    let (mut stream, status) = sends(address, head).await;
    assert_eq!(status, 200);
    let mut read = 0;
    let mut piece = vec![0; 128 * 1024];
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        match stream.read(&mut piece).await.unwrap() {
            0 => break,
            count => read += count,
        }
    }
    assert!(read > MUCH, "{read}");
    assert!(start.elapsed() > unread * 2, "it was not slow");
}

/// It has room of its own from then on: see `memory`.
#[tokio::test]
async fn a_websocket_gives_up_its_place_once_it_may() {
    let (proxied, _server) = guarded_server(true, HEADER_TIMEOUT).await;
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN_PER_ADDRESS * 2 {
        let (stream, status) = sends(proxied, &format!("GET /ws{UPGRADE}")).await;
        assert_eq!(status, 101);
        open.push(stream);
    }
    for _ in 0..MOST_PLAIN_PER_ADDRESS {
        let (stream, status) = sends(proxied, &format!("GET /ws/keep{UPGRADE}")).await;
        assert_eq!(status, 101);
        open.push(stream);
    }
    assert_eq!(asks(proxied, "198.51.100.1", "/healthz").await.1, 429);
}

/// Nobody can have an answer for ever, however slowly they read it.
#[tokio::test]
async fn a_connection_has_only_so_long() {
    let endless = get(async || {
        let piece = async || {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok::<_, Infallible>(Bytes::from_static(b"x"))
        };
        Body::from_stream(futures_util::stream::unfold((), move |()| async move {
            Some((piece().await, ()))
        }))
    });
    let longest = Duration::from_millis(300);
    let (listener, address) = listener().await;
    let limits = Limits {
        longest,
        ..HEADER_TIMEOUT.into()
    };
    let server = Server(tokio::spawn(serve(
        listener,
        Router::new()
            .route("/endless", endless)
            .route("/", get(|| async { "ok" })),
        std::future::pending(),
        std::future::ready(()),
        limits,
        Duration::ZERO,
    )));
    // What runs has as long again.
    for (path, least, most) in [("/", 1, 2), ("/endless", 2, 4)] {
        let start = Instant::now();
        let (mut stream, status) = sends(address, &format!("GET {path} HTTP/1.1")).await;
        assert_eq!(status, 200, "{path}");
        let mut rest = Vec::new();
        let read = stream.read_to_end(&mut rest);
        let read = tokio::time::timeout(Duration::from_secs(20), read).await;
        assert!(read.is_ok(), "{path} goes on");
        let took = start.elapsed();
        assert!(took >= longest * least, "{path}: {took:?}");
        assert!(took < longest * (most + 1), "{path}: {took:?}");
    }
    drop(server);
}

/// A server with the usual limits, but for `longest`. `/port` is passed on to a port, and
/// goes on for as long as its client is there; `/late` is let in only after the first
/// `longest`; `/service` is the same as `/port`, for the service itself; `/ws` repeats what
/// it gets. The rooms are those of the first three.
async fn lasting_server(
    longest: Duration,
    grace: Duration,
) -> (
    SocketAddr,
    Hub,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let hub = Hub::default();
    let slowly = || {
        Body::from_stream(futures_util::stream::unfold((), |()| async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Some((Ok::<_, Infallible>(Bytes::from_static(b"x")), ()))
        }))
    };
    let port = |wait: Duration| {
        let hub = hub.clone();
        any(async move |Extension(place): Extension<Place>| {
            tokio::time::sleep(wait).await;
            place.lasts(hub.ports().request(uuid::Uuid::nil()).unwrap());
            slowly()
        })
    };
    let of_others = hub.clone();
    let others = async move |Extension(place): Extension<Place>| {
        place.lasts(of_others.ports().request(uuid::Uuid::new_v4()).unwrap());
        slowly()
    };
    let of_quiet = hub.clone();
    let quiet = async move |Extension(place): Extension<Place>, request: Request| {
        place.lasts(of_quiet.ports().request(uuid::Uuid::nil()).unwrap());
        // As a program that says nothing and takes nothing.
        Body::from_stream(futures_util::stream::once(async move {
            let _held = request;
            std::future::pending::<Result<Bytes, Infallible>>().await
        }))
    };
    let of_after = hub.clone();
    let after = async move |Extension(place): Extension<Place>| {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            place.lasts(of_after.ports().request(uuid::Uuid::nil()).unwrap());
        });
        "ok"
    };
    let of_socket = hub.clone();
    let socket = any(
        async move |Extension(place): Extension<Place>, upgrade: WebSocketUpgrade| {
            // As late as somebody may come who had to wait for room.
            tokio::time::sleep(longest * 3 / 2).await;
            place.lasts(of_socket.ports().request(uuid::Uuid::nil()).unwrap());
            upgrade.on_upgrade(async |mut socket| {
                while let Some(Ok(message)) = socket.recv().await {
                    let _ = socket.send(message).await;
                }
            })
        },
    );
    let router = Router::new()
        .route("/port", port(Duration::ZERO))
        .route("/late", port(longest * 3 / 2))
        .route("/others", any(others))
        .route("/quiet", any(quiet))
        .route("/after", any(after))
        .route("/service", any(async move || slowly()))
        .route("/", get(|| async { "ok" }))
        .route("/ws", socket);
    let (listener, address) = listener().await;
    let (stop, stopped) = oneshot::channel::<()>();
    let limits = Limits {
        longest,
        ..HEADER_TIMEOUT.into()
    };
    let server = tokio::spawn(serve(
        listener,
        router,
        async move { drop(stopped.await) },
        std::future::ready(()),
        limits,
        grace,
    ));
    (address, hub, stop, server)
}

/// How many requests to ports have room.
fn port_requests(hub: &Hub) -> usize {
    let mut free = Vec::new();
    while let Ok(room) = hub.ports().request(uuid::Uuid::nil()) {
        free.push(room);
    }
    MOST_PORT_REQUESTS_PER_USER - free.len()
}

async fn until_free(hub: &Hub) {
    let start = Instant::now();
    while port_requests(hub) > 0 {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "it is still there"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_port_connection_outlives_the_limit() {
    let longest = Duration::from_secs(2);
    let grace = Duration::from_millis(500);
    let (address, hub, stop, server) = lasting_server(longest, grace).await;
    let runs = |path: &'static str| async move {
        let start = Instant::now();
        let (mut stream, status) = sends(address, &format!("GET {path} HTTP/1.1")).await;
        // The answer to one that is late takes longer than `sends` waits.
        assert!([200, 0].contains(&status), "{path}");
        let mut piece = [0; 1024];
        let end = async { while let Ok(1..) = stream.read(&mut piece).await {} };
        let is_over = tokio::time::timeout(longest * 5, end).await.is_ok();
        (stream, is_over, start.elapsed())
    };
    let (port, late, service) = tokio::join!(runs("/port"), runs("/late"), runs("/service"));
    assert!(!port.1 && !late.1, "{:?} {:?}", port.2, late.2);
    // An ordinary one has as long as before.
    assert!(service.1);
    assert!(
        (longest * 2..longest * 4).contains(&service.2),
        "{:?}",
        service.2
    );

    assert_eq!(port_requests(&hub), 2);
    // The browser just goes away.
    drop(port);
    let start = Instant::now();
    while port_requests(&hub) > 1 {
        assert!(start.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let start = Instant::now();
    stop.send(()).unwrap();
    tokio::time::timeout(common::machine::HANGS, server)
        .await
        .expect("it does not stop")
        .unwrap();
    assert!(start.elapsed() >= grace);
    drop(late);
    until_free(&hub).await;
}

/// It says so, and takes nothing more: what is asked next could be for the service itself,
/// and would go on without an end.
#[tokio::test]
async fn a_connection_that_lasts_has_one_request() {
    let (address, hub, _stop, server) =
        lasting_server(HEADER_TIMEOUT, Duration::from_secs(1)).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    let two = "GET /port HTTP/1.1\r\nHost: a\r\n\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n";
    stream.write_all(two.as_bytes()).await.unwrap();
    let mut answer = vec![0; 2048];
    let count = stream.read(&mut answer).await.unwrap();
    let head = String::from_utf8_lossy(&answer[..count]).to_lowercase();
    assert!(head.starts_with("http/1.1 200 ok"), "{head}");
    assert_eq!(head.matches("connection: close").count(), 1, "{head}");
    drop(stream);
    until_free(&hub).await;

    // Others go on being used again.
    let mut stream = TcpStream::connect(address).await.unwrap();
    for _ in 0..2 {
        let one = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
        stream.write_all(one).await.unwrap();
        let count = stream.read(&mut answer).await.unwrap();
        let head = String::from_utf8_lossy(&answer[..count]).to_lowercase();
        assert!(head.starts_with("http/1.1 200 ok") && !head.contains("connection:"));
    }
    server.abort();
}

/// Nor if that was said only after its answer.
#[tokio::test]
async fn a_connection_that_lasts_takes_no_other_request() {
    let (address, hub, _stop, server) =
        lasting_server(HEADER_TIMEOUT, Duration::from_secs(1)).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    let mut answer = vec![0; 2048];
    for (path, expected) in [("/after", "200"), ("/", "403")] {
        let request = format!("GET {path} HTTP/1.1\r\nHost: a\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let count = stream.read(&mut answer).await.unwrap();
        let head = String::from_utf8_lossy(&answer[..count]).to_lowercase();
        assert!(head.starts_with(&format!("http/1.1 {expected}")), "{head}");
        if path == "/after" {
            let start = Instant::now();
            while port_requests(&hub) == 0 {
                assert!(start.elapsed() < common::machine::HANGS);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    }
    assert!(rest(&mut stream).await.1, "it was not closed");
    until_free(&hub).await;
    server.abort();
}

/// More of them than there are places for all others.
#[tokio::test]
async fn connections_to_ports_take_no_place_from_others() {
    let (address, _hub, _stop, server) =
        lasting_server(HEADER_TIMEOUT, Duration::from_secs(1)).await;
    allow_many_files();
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN + MORE_FROM_HERE + 10 {
        let (stream, status) = sends(address, "GET /others HTTP/1.1").await;
        assert_eq!(status, 200);
        open.push(stream);
    }
    assert_eq!(sends(address, "GET / HTTP/1.1").await.1, 200);
    server.abort();
}

/// Also if it had to wait so long for room that the connection is already to end.
#[tokio::test]
async fn a_websocket_to_a_port_can_begin_late() {
    let longest = Duration::from_secs(2);
    let (address, hub, _stop, server) = lasting_server(longest, longest).await;
    let request = format!("ws://{address}/ws");
    let connecting = tokio_tungstenite::connect_async(request);
    let connected = tokio::time::timeout(common::machine::HANGS, connecting).await;
    let (mut socket, _) = connected.unwrap().unwrap();
    use futures_util::{SinkExt, StreamExt};
    tokio::time::sleep(longest * 3).await;
    let message = tokio_tungstenite::tungstenite::Message::text("still there");
    socket.send(message.clone()).await.unwrap();
    assert_eq!(socket.next().await.unwrap().unwrap(), message);
    assert_eq!(port_requests(&hub), 1);
    // The other end is gone without a word.
    drop(socket);
    until_free(&hub).await;
    server.abort();
}

/// Also if it has sent something that nobody reads, behind which hyper does not look.
#[tokio::test]
async fn a_client_that_has_gone_leaves_its_place() {
    let (address, hub, _stop, server) =
        lasting_server(HEADER_TIMEOUT, Duration::from_secs(1)).await;
    let get = "GET /quiet HTTP/1.1\r\nHost: a\r\n";
    for (case, sent) in [
        ("nothing more", format!("{get}\r\n")),
        ("one byte", format!("{get}\r\nx")),
        ("another request", format!("{get}\r\n{get}\r\n")),
        (
            "half a body",
            format!("{get}Content-Length: 100000\r\n\r\n{}", "x".repeat(50_000)),
        ),
    ] {
        for is_reset in [false, true] {
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream.write_all(sent.as_bytes()).await.unwrap();
            let mut answer = [0; 12];
            stream.read_exact(&mut answer).await.unwrap();
            assert_eq!(&answer, b"HTTP/1.1 200", "{case}");
            // It stays for as long as somebody is there.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert_eq!(port_requests(&hub), 1, "{case}");
            if is_reset {
                let linger = Some(Duration::ZERO);
                socket2::SockRef::from(&stream).set_linger(linger).unwrap();
            } else {
                // Or the kernel sends a reset for what was not read.
                let mut rest = [0; 4096];
                while let Ok(1..) = stream.try_read(&mut rest) {}
            }
            drop(stream);
            until_free(&hub).await;
        }
    }
    server.abort();
}

/// Nobody else notices one that has vanished without closing anything, as when a laptop
/// is shut: the kernel has to ask.
#[tokio::test(flavor = "multi_thread")]
async fn the_kernel_asks_who_is_still_there() {
    let (address, _hub, _stop, server) =
        lasting_server(HEADER_TIMEOUT, Duration::from_secs(1)).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = b"GET / HTTP/1.1\r\nHost: a\r\n\r\n";
    stream.write_all(request).await.unwrap();
    stream.read_u8().await.unwrap();
    let port = format!(":{:04X}", address.port());
    let start = Instant::now();
    loop {
        let sockets = std::fs::read_to_string("/proc/net/tcp").unwrap();
        // The fields: the timer that runs, and in how many 100ths of a second it does.
        let timer = sockets.lines().find_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            (fields[1].ends_with(&port) && fields[3] == "01").then(|| fields[5].to_owned())
        });
        let timer = timer.expect("there is no connection");
        if let Some(when) = timer.strip_prefix("02:") {
            let when = u64::from_str_radix(when, 16).unwrap();
            assert!(when <= 3000, "only after {when}");
            break;
        }
        assert!(
            start.elapsed() < common::machine::HANGS,
            "it never asks: {timer}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    server.abort();
}

#[tokio::test]
async fn only_a_known_cookie_goes_past_the_limit_of_an_address() {
    let known: triple_c_web::serve::Known =
        std::sync::Arc::new(|request| request.headers().contains_key("x-known"));
    let (proxied, _server) = limited_server(Limits {
        trusted: vec!["127.0.0.0/8".parse().unwrap()],
        known: Some(known.clone()),
        ..HEADER_TIMEOUT.into()
    })
    .await;
    let client = "X-Forwarded-For: 198.51.100.1";
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN_PER_ADDRESS {
        let head = format!("GET /endless HTTP/1.1\r\n{client}");
        let (stream, status) = sends(proxied, &head).await;
        assert_eq!(status, 200);
        open.push(stream);
    }
    assert_eq!(asks(proxied, "198.51.100.1", "/healthz").await.1, 429);
    for _ in 0..MOST_PLAIN_PER_ADDRESS {
        let head = format!("GET /endless HTTP/1.1\r\nX-Known: yes\r\n{client}");
        let (stream, status) = sends(proxied, &head).await;
        assert_eq!(status, 200);
        open.push(stream);
    }
    // They take nobody else's.
    assert_eq!(asks(proxied, "198.51.100.1", "/healthz").await.1, 429);
    assert_eq!(asks(proxied, "198.51.100.2", "/healthz").await.1, 200);
    // Nor do they go on as others that count for nobody.
    let head = format!("GET /healthz HTTP/1.1\r\nX-Known: yes\r\n{client}");
    let (mut stream, status) = sends(proxied, &head).await;
    assert_eq!(status, 200);
    assert!(rest(&mut stream).await.1, "it was not closed");
    // Of all there are only so many for them too.
    let mut last = 0;
    for _ in 0..MOST_PLAIN {
        let head = format!("GET /endless HTTP/1.1\r\nX-Known: yes\r\n{client}");
        let (stream, status) = sends(proxied, &head).await;
        last = status;
        if status != 200 {
            break;
        }
        open.push(stream);
    }
    assert_ne!(last, 200);
    assert!(open.len() <= MOST_PLAIN);
    drop(open);

    // Without a proxy the place of the address is free again once the request is read.
    let (address, _server) = limited_server(Limits {
        known: Some(known),
        ..HEADER_TIMEOUT.into()
    })
    .await;
    let address = SocketAddr::new(outer_address(), address.port());
    let mut open = Vec::new();
    for _ in 0..MOST_PLAIN_PER_ADDRESS + 5 {
        let (stream, status) = sends(address, "GET /endless HTTP/1.1\r\nX-Known: yes").await;
        assert_eq!(status, 200);
        open.push(stream);
    }
    drop(open);
}
