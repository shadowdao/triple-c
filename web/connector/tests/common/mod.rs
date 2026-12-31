//! The service, an agent, and between the connector and the service a relay
//! that does to a connection what a network can do.

// Each test binary compiles its own copy and uses only some of it.
#![allow(dead_code)]

use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::pki_types::PrivateKeyDer;
use sqlx::{Connection, PgConnection, PgPool};
use tempfile::TempDir;
use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio_rustls::TlsAcceptor;
use triple_c_connector::backoff::Delays;
use triple_c_connector::config::Config;
use triple_c_connector::link;
pub use triple_c_connector::link::Timing;
use triple_c_connector::store::Store;
use triple_c_web::serve::serve;
use triple_c_web::systems::{self, SystemId};
use triple_c_web::AppState;
use uuid::Uuid;

pub const AGENT_TOKEN: &str = "stand-in-agent-token-0123456789abcdef";

/// Longer than anything takes, unless it hangs, also on a slow and busy machine.
pub async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), what)
        .await
        .expect("it hangs")
}

/// Waits until `condition` holds.
pub async fn until(mut condition: impl FnMut() -> bool) {
    soon(async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

pub const fn millis(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

/// Everything short, except that nothing is ever settled.
pub fn quick() -> Timing {
    Timing {
        step: Duration::from_secs(5),
        delays: Delays {
            lost: (millis(20), millis(80)),
            refused: (millis(20), millis(80)),
            outdated: millis(20),
            settled: Duration::from_secs(3600),
        },
        mux: Default::default(),
    }
}

/// The service on a schema of its own in the test database, with one system.
pub struct Service {
    pub pool: PgPool,
    pub system: SystemId,
    schema: String,
    running: Mutex<Option<Running>>,
}

struct Running {
    state: AppState,
    address: SocketAddr,
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Service {
    pub async fn start() -> Service {
        let base = std::env::var("TCW_TEST_DATABASE_URL")
            .ok()
            .filter(|url| !url.is_empty())
            .expect("TCW_TEST_DATABASE_URL is not set: these tests need a PostgreSQL server");
        let schema = format!("tcw_test_{}", Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&base).await.unwrap();
        let create = sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}"));
        sqlx::query(create).execute(&mut admin).await.unwrap();
        admin.close().await.unwrap();
        let mut url = url::Url::parse(&base).unwrap();
        url.query_pairs_mut()
            .append_pair("options[search_path]", &schema);
        let pool = triple_c_web::db::connect(url.as_str()).await.unwrap();

        let owner = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO users (id, issuer, subject, email, is_admin, groups)
             VALUES ($1, 'https://id.example.com', 'ann', 'ann@example.com', false, '{}')",
        )
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let system = systems::create(&mut tx, owner, "box").await.unwrap().id;
        tx.commit().await.unwrap();
        let service = Service {
            pool,
            system,
            schema,
            running: Mutex::default(),
        };
        service.run(triple_c_mux::Timing::default()).await;
        service
    }

    /// Starts the program, on a port of its own.
    pub async fn run(&self, mux: triple_c_mux::Timing) {
        let config = triple_c_web::config::Config::from_vars(|name| {
            let value = match name {
                "TCW_PUBLIC_URL" => "https://tcw.example.com",
                "TCW_DATABASE_URL" => "postgres://unused",
                "TCW_OIDC_ISSUER" => "https://id.example.com",
                "TCW_OIDC_CLIENT_ID" => "triple-c",
                "TCW_OIDC_CLIENT_SECRET" => "unused",
                "TCW_MASTER_KEY" => "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
                "TCW_ADMIN_GROUP" => "admins",
                _ => return None,
            };
            Some(value.into())
        });
        let mut state = AppState::new(self.pool.clone(), config.unwrap()).unwrap();
        state.connect_timing.mux = mux;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, mut stopped) = watch::channel(false);
        let task = tokio::spawn({
            let state = state.clone();
            async move {
                let stop = async move { drop(stopped.wait_for(|stop| *stop).await) };
                let app = triple_c_web::app(state.clone());
                let limit = Duration::from_secs(5);
                serve(listener, app, stop, state.close_sockets(), limit, limit).await;
            }
        });
        *self.running.lock().unwrap() = Some(Running {
            state,
            address,
            stop,
            task,
        });
    }

    /// Stops the program as SIGTERM does.
    pub async fn stop(&self) {
        let running = self.running.lock().unwrap().take().unwrap();
        running.stop.send_replace(true);
        soon(running.task).await.unwrap();
    }

    pub fn state(&self) -> AppState {
        self.running.lock().unwrap().as_ref().unwrap().state.clone()
    }

    pub fn address(&self) -> SocketAddr {
        self.running.lock().unwrap().as_ref().unwrap().address
    }

    pub async fn new_token(&self) -> String {
        let mut tx = self.pool.begin().await.unwrap();
        let token = systems::new_enrolment(&mut tx, self.system).await.unwrap();
        tx.commit().await.unwrap();
        token.expose().into()
    }

    pub fn is_connected(&self) -> bool {
        self.state().hub.is_connected(self.system)
    }

    pub async fn connected(&self) {
        until(|| self.is_connected()).await;
    }

    /// Whether the agent answers the service.
    pub async fn reaches_the_agent(&self) -> bool {
        match self.state().hub.agent(self.system) {
            Ok(agent) => soon(agent.health()).await.is_ok(),
            Err(_) => false,
        }
    }

    /// How many credentials the system has.
    pub async fn credentials(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM credentials")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Removes the schema. A failed test leaves it behind to be looked at.
    pub async fn remove(self) {
        self.stop().await;
        // What the service still reads may stand in the way (40P01, a deadlock); it is over
        // a moment later.
        for tries_left in (0..10).rev() {
            let drop = sqlx::AssertSqlSafe(format!("DROP SCHEMA {} CASCADE", self.schema));
            match sqlx::query(drop).execute(&self.pool).await {
                Ok(_) => break,
                Err(sqlx::Error::Database(error))
                    if tries_left > 0 && error.code().as_deref() == Some("40P01") => {}
                Err(error) => panic!("cannot drop the test schema: {error:?}"),
            }
        }
        self.pool.close().await;
    }
}

/// An agent that only knows its health. Dropped, it is gone.
pub struct Agent {
    pub address: SocketAddr,
    task: JoinHandle<()>,
}

impl Agent {
    /// Each has an address of its own: a port that one gives back could go to the agent of
    /// another test, which would answer in its place.
    pub async fn start() -> Agent {
        static STARTED: AtomicU8 = AtomicU8::new(1);
        let own = STARTED.fetch_add(1, Ordering::Relaxed);
        Agent::at(SocketAddr::from(([127, 0, 1, own], 0))).await
    }

    pub async fn at(address: SocketAddr) -> Agent {
        let listener = TcpListener::bind(address).await.unwrap();
        let address = listener.local_addr().unwrap();
        let health = async |headers: HeaderMap| {
            let expected = format!("Bearer {AGENT_TOKEN}");
            let given = headers.get(header::AUTHORIZATION);
            match given.is_some_and(|given| given.as_bytes() == expected.as_bytes()) {
                true => Ok(Json(serde_json::json!({
                    "agent": "stand-in", "version": "1", "protocol": 1
                }))),
                false => Err(StatusCode::UNAUTHORIZED),
            }
        };
        let router = Router::new().route("/v1/health", get(health));
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Agent { address, task }
    }

    pub async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// What the relay does with the connections that come from now on.
#[derive(Clone)]
pub enum Mode {
    Pass,
    /// Sends the request on, and cuts the connection when the answer is there.
    LoseTheAnswer,
    /// Answers itself: these bytes, or nothing at all if there are none.
    Answer(String),
    /// Accepts, and then does nothing, not even TLS.
    Silent,
}

pub struct Attempt {
    pub at: Instant,
    pub authorization: String,
}

struct Shared {
    mode: Mode,
    service: SocketAddr,
    attempts: Vec<Attempt>,
    /// Connections accepted, with or without a request.
    accepted: usize,
}

/// A TLS proxy for `localhost`, whose certificate is from a CA of its own.
pub struct Relay {
    pub port: u16,
    pub ca: String,
    shared: Arc<Mutex<Shared>>,
    /// Counts the stalls. A connection stalls when it changes.
    stall: watch::Sender<u32>,
    /// Counts the cuts, likewise.
    cut: watch::Sender<u32>,
    task: JoinHandle<()>,
}

impl Relay {
    pub async fn start(service: SocketAddr) -> Relay {
        Relay::named(service, "localhost").await
    }

    /// With a certificate for `name`.
    pub async fn named(service: SocketAddr, name: &str) -> Relay {
        let mut authority = CertificateParams::new([]).unwrap();
        authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let authority =
            CertifiedIssuer::self_signed(authority, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let certificate = CertificateParams::new([name.to_owned()]).unwrap();
        let certificate = certificate.signed_by(&key, &authority).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![certificate.der().clone()],
                PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Arc::new(Mutex::new(Shared {
            mode: Mode::Pass,
            service,
            attempts: Vec::new(),
            accepted: 0,
        }));
        let (stall, cut) = (watch::Sender::new(0), watch::Sender::new(0));
        let task = tokio::spawn({
            let (shared, stall, cut) = (shared.clone(), stall.clone(), cut.clone());
            let tls = TlsAcceptor::from(Arc::new(tls));
            async move {
                let mut relayed = JoinSet::new();
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    shared.lock().unwrap().accepted += 1;
                    let relaying = relay(stream, tls.clone(), shared.clone(), stall.subscribe());
                    let mut cut = cut.subscribe();
                    relayed.spawn(async move {
                        tokio::select! {
                            _ = relaying => {}
                            _ = cut.changed() => {}
                        }
                    });
                }
            }
        });
        Relay {
            port,
            ca: authority.pem(),
            shared,
            stall,
            cut,
            task,
        }
    }

    pub fn set(&self, mode: Mode) {
        self.shared.lock().unwrap().mode = mode;
    }

    /// Answers every request with this status and these headers.
    pub fn answer(&self, status: u16, headers: &str) {
        self.set(Mode::Answer(format!(
            "HTTP/1.1 {status} No\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
        )));
    }

    pub fn lead_to(&self, service: SocketAddr) {
        self.shared.lock().unwrap().service = service;
    }

    /// Cuts every connection.
    pub fn cut(&self) {
        self.cut.send_modify(|count| *count += 1);
    }

    /// Lets nothing more through the connections there are, and keeps them.
    pub fn stall(&self) {
        self.stall.send_modify(|count| *count += 1);
    }

    pub fn accepted(&self) -> usize {
        self.shared.lock().unwrap().accepted
    }

    /// The `Authorization` headers that came, in order.
    pub fn seen(&self) -> Vec<String> {
        let shared = self.shared.lock().unwrap();
        let attempts = shared.attempts.iter();
        attempts.map(|a| a.authorization.clone()).collect()
    }

    /// How long it was from each request to the next.
    pub fn gaps(&self) -> Vec<Duration> {
        let shared = self.shared.lock().unwrap();
        let attempts = shared.attempts.windows(2);
        attempts.map(|two| two[1].at - two[0].at).collect()
    }

    pub async fn attempts(&self, count: usize) {
        until(|| self.shared.lock().unwrap().attempts.len() >= count).await;
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn relay(
    stream: TcpStream,
    tls: TlsAcceptor,
    shared: Arc<Mutex<Shared>>,
    mut stall: watch::Receiver<u32>,
) -> std::io::Result<()> {
    if matches!(shared.lock().unwrap().mode, Mode::Silent) {
        return std::future::pending().await;
    }
    let mut connector = tls.accept(stream).await?;
    let head = head(&mut connector).await?;
    let text = String::from_utf8(head.clone()).unwrap();
    let authorization = text
        .lines()
        .find_map(|line| line.strip_prefix("authorization: "));
    let attempt = Attempt {
        at: Instant::now(),
        authorization: authorization.expect("no credential").into(),
    };
    let (mode, address) = {
        let mut shared = shared.lock().unwrap();
        shared.attempts.push(attempt);
        (shared.mode.clone(), shared.service)
    };
    if let Mode::Answer(answer) = &mode {
        if answer.is_empty() {
            return std::future::pending().await;
        }
        connector.write_all(answer.as_bytes()).await?;
        return connector.shutdown().await;
    }
    let mut service = TcpStream::connect(address).await?;
    service.write_all(&head).await?;
    if let Mode::LoseTheAnswer = mode {
        self::head(&mut service).await?;
        return Ok(());
    }
    tokio::select! {
        done = copy_bidirectional(&mut connector, &mut service) => done.map(drop),
        _ = stall.changed() => std::future::pending().await,
    }
}

/// Reads up to where the headers of a request or an answer end.
async fn head(stream: &mut (impl AsyncReadExt + Unpin)) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await?);
    }
    Ok(head)
}

/// A system's directories.
pub struct Machine {
    directory: TempDir,
}

impl Machine {
    /// One that knows the service as `url`, and has the token to enrol there.
    pub fn new(url: &str, ca: Option<&str>, agent: SocketAddr, token: &str) -> Machine {
        let machine = Machine {
            directory: tempfile::tempdir().unwrap(),
        };
        fs::create_dir(machine.state()).unwrap();
        fs::create_dir(machine.run_directory()).unwrap();
        let config = serde_json::json!({ "url": url, "ca": ca, "agent": agent.to_string() });
        fs::write(machine.state().join("config.json"), config.to_string()).unwrap();
        fs::write(machine.state().join("agent-token"), AGENT_TOKEN).unwrap();
        fs::write(machine.token(), token).unwrap();
        machine
    }

    pub fn state(&self) -> PathBuf {
        self.directory.path().join("state")
    }

    pub fn run_directory(&self) -> PathBuf {
        self.directory.path().join("run")
    }

    pub fn token(&self) -> PathBuf {
        self.run_directory().join("token")
    }

    pub fn credential(&self) -> String {
        fs::read_to_string(self.state().join("credential")).unwrap()
    }

    /// Runs a connector, until what this returns is dropped.
    pub fn start(&self, timing: Timing) -> Connector {
        let store = Store::new(self.state(), self.run_directory());
        let config = Config::load(&store.config()).unwrap_or_else(|error| panic!("{error}"));
        Connector(tokio::spawn(async move {
            match link::run(config, store, timing).await {}
        }))
    }
}

pub struct Connector(JoinHandle<()>);

impl Connector {
    pub fn is_running(&self) -> bool {
        !self.0.is_finished()
    }
}

impl Drop for Connector {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// All of it, not started yet.
pub struct Setup {
    pub service: Service,
    pub relay: Relay,
    pub agent: Agent,
    pub token: String,
    pub machine: Machine,
}

pub async fn setup() -> Setup {
    let service = Service::start().await;
    let relay = Relay::start(service.address()).await;
    let agent = Agent::start().await;
    let token = service.new_token().await;
    let url = format!("wss://localhost:{}/connect", relay.port);
    let machine = Machine::new(&url, Some(&relay.ca), agent.address, &token);
    Setup {
        service,
        relay,
        agent,
        token,
        machine,
    }
}
