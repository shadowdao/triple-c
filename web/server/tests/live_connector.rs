//! A terminal through everything there is between a browser and a system: the
//! service's own program, HAProxy with TLS as the README sets it up, the
//! connector's static binary, and the workspace image with its agent. It needs
//! Docker, 3 GB of memory and some minutes, so it runs only when asked for:
//!
//! ```sh
//! cargo test --locked --test live_connector -- --ignored --nocapture
//! ```
//!
//! The connector is in a container of its own, which shares the workspace's
//! network: so it is outside the workspace, as on a VM. The proxy is reached at
//! its address on Docker's default bridge, and reaches the service at this
//! machine's, so the test must run on Linux, on the Docker host or in a
//! container of its default bridge.
//!
//! A run that is killed leaves its containers and its network behind. List
//! them, and remove those that no other run is using, by name:
//!
//! ```sh
//! docker ps -a --filter name=tcw-test-connector- --format '{{.Names}}  {{.Status}}'
//! docker rm -f -v tcw-test-connector-<run>-{connector,workspace,proxy}
//! docker network rm tcw-test-connector-<run>-network
//! ```

use std::cell::RefCell;
use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{header, Method};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_rustls::client::TlsStream;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{client_async, WebSocketStream};
use triple_c_web::auth::session;
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, new_token};
use common::{add_user, COOKIE};

const WORKSPACE_IMAGE: &str = "ghcr.io/shadowdao/triple-c-sandbox:latest";
const PROXY_IMAGE: &str = "haproxy:3.2";
/// Without anything the connector could need: it is one static file.
const PLAIN_IMAGE: &str = "debian:12-slim";
/// The host in the README's example.
const HOST: &str = "triple-c.example.com";
/// The proxy's `timeout tunnel`, instead of the README's hour.
const TUNNEL: Duration = Duration::from_secs(30);
/// How long the machine is without a network.
const CUT: Duration = Duration::from_secs(45);
/// How long anything may take but the first start of the workspace.
const PATIENCE: Duration = Duration::from_secs(90);
/// How long the whole test may take. It must end by itself, or its containers
/// stay.
const WHOLE: Duration = Duration::from_secs(12 * 60);

/// The names of the test's containers and network. Those that this run made
/// are removed when this is dropped, also by a panic.
struct Containers {
    connector: String,
    workspace: String,
    proxy: String,
    network: String,
    /// The names of those there are, each with the id Docker gave it. Only by
    /// that are they removed: others may use the same Docker.
    made: RefCell<Vec<(String, String)>>,
}

impl Containers {
    fn new() -> Containers {
        // Not the process id, which is the same in another container.
        let run = Uuid::new_v4().simple().to_string();
        let name = |part| format!("tcw-test-connector-{}-{part}", &run[..12]);
        Containers {
            connector: name("connector"),
            workspace: name("workspace"),
            proxy: name("proxy"),
            network: name("network"),
            made: RefCell::default(),
        }
    }

    fn make_network(&self) {
        let id = docker(&["network", "create", &self.network]);
        self.made.borrow_mut().push((self.network.clone(), id));
    }

    /// Makes a container, without starting it, with `memory` and no more.
    fn make(&self, name: &str, memory: &str, options: &[&str], image: &str, command: &[&str]) {
        let mut args = vec!["create", "--name", name];
        args.extend(["--memory", memory, "--memory-swap", memory]);
        args.extend(["--pids-limit", "1024"]);
        args.extend(options);
        args.push(image);
        args.extend(command);
        let id = docker(&args);
        self.made.borrow_mut().push((name.into(), id));
    }
}

impl Drop for Containers {
    fn drop(&mut self) {
        // The last one first: the network, which is the first, is in use.
        for (name, id) in self.made.get_mut().iter().rev() {
            if *name == self.network {
                remove(&["network", "rm", id]);
                continue;
            }
            if std::thread::panicking() {
                eprintln!("--- {name}\n{}", logs(id, "40"));
            }
            remove(&["rm", "-f", "-v", id]);
        }
    }
}

fn remove(args: &[&str]) {
    match Command::new("docker").args(args).output() {
        Ok(done) if done.status.success() => {}
        Ok(done) => eprintln!("{}", String::from_utf8_lossy(&done.stderr)),
        Err(error) => eprintln!("cannot run docker: {error}"),
    }
}

/// The last `lines` a container printed.
fn logs(container: &str, lines: &str) -> String {
    let args = ["logs", "--tail", lines, container];
    let done = Command::new("docker").args(args).output().unwrap();
    String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned()
}

/// Runs `docker` and returns what it printed.
fn docker(args: &[&str]) -> String {
    let done = Command::new("docker")
        .args(args)
        .output()
        .expect("cannot run docker");
    assert!(
        done.status.success(),
        "docker {}: {}",
        args[0],
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// Puts files into a container, by their paths in it. Not mounted: Docker may
/// run on another machine than this test.
fn put(container: &str, files: &[(&str, &[u8])]) {
    let from = tempfile::tempdir().unwrap();
    let paths = files.iter().map(|(path, _)| path.trim_start_matches('/'));
    for (path, (_, content)) in paths.clone().zip(files) {
        let file = from.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let archive = from.path().join("archive.tar");
    let packed = Command::new("tar")
        .args(["--owner=0", "--group=0", "--mode=0755", "-cf"])
        .arg(&archive)
        .arg("-C")
        .arg(from.path())
        .args(paths)
        .status()
        .unwrap();
    assert!(packed.success());
    let copied = Command::new("docker")
        .args(["cp", "-", &format!("{container}:/")])
        .stdin(std::fs::File::open(archive).unwrap())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&copied.stderr);
    assert!(copied.status.success(), "docker cp: {error}");
}

/// Something about Docker's default bridge.
fn bridge(what: &str) -> String {
    let format = format!("{{{{(index .IPAM.Config 0).{what}}}}}");
    docker(&["network", "inspect", "bridge", "--format", &format])
}

/// This machine's own address on that bridge.
fn own_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    // Sends nothing, and only chooses the way there.
    socket.connect((bridge("Gateway"), 9)).unwrap();
    socket.local_addr().unwrap().ip()
}

/// The connector as the README of `web/connector` says how to build it.
fn build_connector() -> Vec<u8> {
    let to = tempfile::tempdir().unwrap();
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let done = Command::new("docker")
        .args(["build", "-q", "-f", "connector/Dockerfile", "--output"])
        .arg(to.path())
        .arg(".")
        .current_dir(web)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{error}");
    std::fs::read(to.path().join("triple-c-connector")).unwrap()
}

/// The README's example, but for the service's address and `timeout tunnel`.
fn proxy_config(service: SocketAddr) -> String {
    let readme = concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md");
    let readme = std::fs::read_to_string(readme).unwrap();
    let example = readme.split("```haproxy\n").nth(1).unwrap();
    let example = example.split("```").next().unwrap();
    let changed = |config: String, from: &str, to: String| {
        assert_eq!(config.matches(from).count(), 1, "{from}");
        config.replace(from, &to)
    };
    let tunnel = format!("timeout tunnel {}s", TUNNEL.as_secs());
    let config = changed(example.into(), "timeout tunnel 1h", tunnel);
    changed(config, "127.0.0.1:8080", service.to_string())
}

/// A certificate for [`HOST`] with its key, and the authority it is from.
fn certificates() -> (String, String) {
    let mut authority = CertificateParams::new([]).unwrap();
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority = CertifiedIssuer::self_signed(authority, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new([HOST.to_owned()]).unwrap();
    let certificate = certificate.signed_by(&key, &authority).unwrap();
    (certificate.pem() + &key.serialize_pem(), authority.pem())
}

/// The service's own program. It ends when this is dropped.
struct Service {
    listen: SocketAddr,
    database: String,
    running: Option<Child>,
}

impl Service {
    async fn new(pool: &PgPool) -> Service {
        let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
            .fetch_one(pool)
            .await
            .unwrap();
        let mut database = url::Url::parse(&common::database_url()).unwrap();
        database
            .query_pairs_mut()
            .append_pair("options[search_path]", &schema);
        // One that is free now, and most likely stays so.
        let port = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = port.local_addr().unwrap().port();
        Service {
            listen: SocketAddr::new(own_address(), port),
            database: database.into(),
            running: None,
        }
    }

    fn start(&mut self) {
        let child = Command::new(env!("CARGO_BIN_EXE_triple-c-web"))
            .env_clear()
            .env("TCW_PUBLIC_URL", format!("https://{HOST}"))
            .env("TCW_LISTEN", self.listen.to_string())
            .env("TCW_DATABASE_URL", &self.database)
            .env("TCW_OIDC_ISSUER", "https://id.example.com")
            .env("TCW_OIDC_CLIENT_ID", "triple-c")
            .env("TCW_OIDC_CLIENT_SECRET", "unused")
            .env(
                "TCW_MASTER_KEY",
                "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
            )
            .env("TCW_ADMIN_GROUP", "admins")
            .env("TCW_TRUSTED_PROXIES", bridge("Subnet"))
            .stdout(Stdio::inherit())
            .spawn()
            .expect("cannot run the service");
        self.running = Some(child);
    }

    /// Stops it as `docker stop` does, and returns once it has ended.
    async fn stop(&mut self) {
        let mut child = self.running.take().unwrap();
        let id = child.id().to_string();
        let told = Command::new("kill").args(["-TERM", &id]).status();
        assert!(told.unwrap().success());
        until("the service ends", async || {
            child.try_wait().unwrap().is_some()
        })
        .await;
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(mut child) = self.running.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Waits until `condition` holds, and returns how long that took.
async fn until(what: &str, condition: impl AsyncFnMut() -> bool) -> Duration {
    within(PATIENCE, what, condition).await
}

async fn within(limit: Duration, what: &str, mut condition: impl AsyncFnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !condition().await {
        assert!(start.elapsed() < limit, "too long until {what}");
        sleep(Duration::from_millis(50)).await;
    }
    start.elapsed()
}

/// Everything, up and connected.
struct Setup {
    // Dropped in this order.
    containers: Containers,
    service: Service,
    pool: PgPool,
    system: SystemId,
    /// The authority of the proxy's certificate.
    authority: String,
    /// The cookie of a signed-in user, who owns the system.
    cookie: String,
}

impl Setup {
    async fn new() -> Setup {
        let connector = build_connector();
        let pool = common::test_db().await;
        let mut service = Service::new(&pool).await;
        let containers = Containers::new();
        let Containers {
            connector: outside,
            workspace,
            proxy,
            network,
            ..
        } = &containers;
        let (certificate, authority) = certificates();

        containers.make_network();
        containers.make(proxy, "256m", &[], PROXY_IMAGE, &[]);
        let config = proxy_config(service.listen);
        put(
            proxy,
            &[
                ("/usr/local/etc/haproxy/haproxy.cfg", config.as_bytes()),
                ("/etc/haproxy/certs/triple-c.pem", certificate.as_bytes()),
            ],
        );
        docker(&["network", "connect", "--alias", HOST, network, proxy]);
        service.start();
        docker(&["start", proxy]);

        let user = add_user(&pool, "ann", false, &[]).await;
        let token = session::create(&pool, user, Utc::now()).await.unwrap();
        let cookie = format!("{COOKIE}={}", token.expose());
        let system = add_system(&pool, user, "box").await;

        let agent_token = [Uuid::new_v4(), Uuid::new_v4()].map(|id| id.simple().to_string());
        let agent_token = agent_token.concat();
        let given = format!("TRIPLEC_AGENT_TOKEN={agent_token}");
        let options = ["--network", network, "--env", &given];
        containers.make(workspace, "2g", &options, WORKSPACE_IMAGE, &[]);
        docker(&["start", workspace]);

        let beside = format!("container:{workspace}");
        let program = "/usr/local/bin/triple-c-connector";
        containers.make(
            outside,
            "128m",
            &["--network", &beside],
            PLAIN_IMAGE,
            &[program],
        );
        let config = json!({
            "url": format!("wss://{HOST}/connect"),
            "ca": authority,
            "agent": "127.0.0.1:47900",
        });
        let enrolment = new_token(&pool, system).await;
        put(
            outside,
            &[
                (program, &connector),
                (
                    "/var/lib/triple-c/config.json",
                    config.to_string().as_bytes(),
                ),
                ("/var/lib/triple-c/agent-token", agent_token.as_bytes()),
                ("/run/triple-c/token", enrolment.as_bytes()),
            ],
        );
        docker(&["start", outside]);
        Setup {
            containers,
            service,
            pool,
            system,
            authority,
            cookie,
        }
    }

    /// Where the proxy is. It may be elsewhere after a restart.
    fn proxy(&self) -> SocketAddr {
        let format = "{{.NetworkSettings.Networks.bridge.IPAddress}}";
        let address = docker(&["inspect", "--format", format, &self.containers.proxy]);
        SocketAddr::new(address.parse().expect("the proxy has no address"), 443)
    }

    /// A request as the page makes it: the status and the answer, or `None` if
    /// there was none.
    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Option<(u16, Value)> {
        let authority = reqwest::Certificate::from_pem(self.authority.as_bytes()).unwrap();
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .tls_certs_only([authority])
            .resolve(HOST, self.proxy())
            .build()
            .unwrap();
        let mut request = http
            .request(method, format!("https://{HOST}{path}"))
            .header(header::ORIGIN, format!("https://{HOST}"))
            .header(header::COOKIE, &self.cookie);
        if let Some(body) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let answer = request.send().await.ok()?;
        let status = answer.status().as_u16();
        let body = answer.bytes().await.ok()?;
        Some((status, serde_json::from_slice(&body).unwrap_or_default()))
    }

    async fn is_connected(&self) -> bool {
        match self.ask(Method::GET, "/api/systems", None).await {
            Some((200, systems)) => systems[0]["connected"] == true,
            _ => false,
        }
    }

    fn terminals(&self) -> String {
        format!("/api/systems/{}/terminals", self.system.0)
    }

    /// Makes a terminal and returns its path.
    async fn terminal(&self, name: &str) -> String {
        let body = json!({ "kind": "bash", "name": name });
        let made = self.ask(Method::POST, &self.terminals(), Some(body)).await;
        let (status, made) = made.unwrap();
        assert_eq!(status, 201, "{made}");
        format!("{}/{}", self.terminals(), made["id"].as_str().unwrap())
    }

    /// Opens a terminal as the page does. `None` if the way there is broken.
    async fn try_attach(&self, terminal: &str) -> Option<Browser> {
        let mut trusted = RootCertStore::empty();
        let authority = CertificateDer::from_pem_slice(self.authority.as_bytes());
        trusted.add(authority.unwrap()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(trusted)
            .with_no_client_auth();
        let url = format!("wss://{HOST}{terminal}/attach?cols=100&rows=30");
        let mut request = url.into_client_request().unwrap();
        let origin = format!("https://{HOST}").parse().unwrap();
        request.headers_mut().insert(header::ORIGIN, origin);
        let cookie = self.cookie.parse().unwrap();
        request.headers_mut().insert(header::COOKIE, cookie);
        let open = async {
            let stream = TcpStream::connect(self.proxy()).await.ok()?;
            stream.set_nodelay(true).ok()?;
            let host = ServerName::try_from(HOST).unwrap();
            let tls = TlsConnector::from(Arc::new(tls));
            let stream = tls.connect(host, stream).await.ok()?;
            client_async(request, stream).await.ok()
        };
        let (socket, _) = timeout(Duration::from_secs(10), open).await.ok()??;
        Some(Browser { socket, shown: 0 })
    }

    /// Opens a terminal again as often as it takes to get to `shell`, as the
    /// page does. Returns also what it shows of before, and how long it took.
    async fn attach_again(&self, terminal: &str, shell: &str) -> (Browser, String, Duration) {
        let start = Instant::now();
        loop {
            assert!(
                start.elapsed() < PATIENCE,
                "the terminal does not come back"
            );
            if let Some(mut browser) = self.try_attach(terminal).await {
                if let Ok((found, shown)) = browser.shell().await {
                    assert_eq!(found, shell, "another shell");
                    return (browser, shown, start.elapsed());
                }
            }
            sleep(Duration::from_millis(500)).await;
        }
    }

    /// How often the connector has got in since it was started.
    fn connections(&self) -> usize {
        let log = logs(&self.containers.connector, "all");
        log.matches("connected to").count()
    }

    async fn finish(self) {
        let pool = self.pool.clone();
        drop(self);
        common::drop_test_db(pool).await;
    }
}

/// A browser's end of an attached terminal.
struct Browser {
    socket: WebSocketStream<TlsStream<TcpStream>>,
    /// How much output it has read.
    shown: usize,
}

/// The code a connection was closed with, if there was one.
type Closed = Option<u16>;

impl Browser {
    async fn types(&mut self, text: &str) {
        // If the connection is broken, reading says so.
        let _ = self.socket.send(Message::binary(text.to_owned())).await;
    }

    /// What is shown next.
    async fn next(&mut self) -> Result<String, Closed> {
        loop {
            match self.socket.next().await {
                Some(Ok(Message::Binary(bytes))) => {
                    self.shown += bytes.len();
                    // As the page: without it, no more comes after 256 KiB.
                    let shown = json!({ "type": "shown", "bytes": self.shown });
                    let _ = self.socket.send(Message::text(shown.to_string())).await;
                    return Ok(String::from_utf8_lossy(&bytes).into_owned());
                }
                Some(Ok(Message::Close(frame))) => return Err(frame.map(|f| f.code.into())),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return Err(None),
            }
        }
    }

    /// Reads until `text` was shown, and returns everything up to then.
    async fn shows(&mut self, text: &str) -> Result<String, Closed> {
        let mut shown = String::new();
        let reading = async {
            while !shown.contains(text) {
                shown += &self.next().await?;
            }
            Ok::<_, Closed>(())
        };
        let done = timeout(PATIENCE, reading).await;
        done.unwrap_or_else(|_| panic!("no {text:?} in {shown:?}"))?;
        Ok(shown)
    }

    /// Asks the shell which it is. Returns also all that was shown until then.
    async fn shell(&mut self) -> Result<(String, String), Closed> {
        // Not to be mistaken for the answer to an earlier question.
        let question = Uuid::new_v4().simple().to_string();
        let question = format!("{}:", &question[..8]);
        self.types(&format!("echo {question}$$:\r")).await;
        let id = |shown: &str| {
            let mut after = shown.split(&question).skip(1);
            // First comes what was typed, with the dollar signs.
            after.find_map(|rest| {
                let (id, _) = rest.split_once(':')?;
                id.parse::<u32>().ok().map(|id| id.to_string())
            })
        };
        let mut shown = String::new();
        loop {
            shown += &timeout(PATIENCE, self.next()).await.expect("no answer")?;
            if let Some(id) = id(&shown) {
                return Ok((id, shown));
            }
        }
    }

    /// Reads for as long as `time`, and returns early only if it is closed.
    async fn stays(&mut self, time: Duration) -> Result<(), Closed> {
        let reading = async {
            loop {
                if let Err(closed) = self.next().await {
                    return closed;
                }
            }
        };
        match timeout(time, reading).await {
            Err(_) => Ok(()),
            Ok(closed) => Err(closed),
        }
    }

    /// Waits for the end, and says how it came.
    async fn closed(&mut self) -> Closed {
        self.stays(PATIENCE).await.expect_err("it goes on")
    }

    /// How long it takes from a key to what it shows, in the median.
    async fn typing_delay(&mut self) -> Duration {
        let mut delays = Vec::new();
        for _ in 0..100 {
            let start = Instant::now();
            self.types("x").await;
            self.shows("x").await.unwrap();
            delays.push(start.elapsed());
            sleep(Duration::from_millis(30)).await;
        }
        // Takes the line away.
        self.types("\u{15}").await;
        delays.sort();
        delays[delays.len() / 2]
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and takes minutes"]
async fn a_terminal_through_everything() {
    let done = timeout(WHOLE, through_everything()).await;
    done.expect("it took too long");
}

async fn through_everything() {
    let mut setup = Setup::new().await;

    // The workspace fills its home folder first, and starts the agent last.
    let took = within(Duration::from_secs(240), "the agent answers", async || {
        let listing = setup.ask(Method::GET, &setup.terminals(), None).await;
        matches!(listing, Some((200, _)))
    })
    .await;
    eprintln!("the first terminal is possible after {took:.1?}");
    let connector = &setup.containers.connector;
    let files = "ls /run/triple-c; stat -c '%n %a' /var/lib/triple-c/credential";
    let files = docker(&["exec", connector, "sh", "-c", files]);
    // The token is used up and gone.
    assert_eq!(files, "/var/lib/triple-c/credential 600");

    let terminal = setup.terminal("work").await;
    let mut browser = setup.try_attach(&terminal).await.unwrap();
    let (shell, _) = browser.shell().await.unwrap();
    // The marks are written so that what is typed does not contain them.
    browser.types("echo before-'every'thing; pwd\r").await;
    browser.shows("before-everything").await.unwrap();
    let delay = browser.typing_delay().await;
    eprintln!("from a key to what it shows: {delay:.1?} (median)");

    // Nobody types, and nothing is shown. Both connections stay.
    browser.stays(3 * TUNNEL).await.expect("closed while idle");
    browser.types("echo still-'the're\r").await;
    browser.shows("still-there").await.unwrap();
    assert_eq!(setup.connections(), 1);

    // The machine loses its network, while something runs in the terminal.
    browser.types("sleep 20; echo done-'mean'while\r").await;
    browser.stays(Duration::from_secs(1)).await.unwrap();
    let Containers {
        workspace, network, ..
    } = &setup.containers;
    docker(&["network", "disconnect", network, workspace]);
    let cut = Instant::now();
    assert_eq!(browser.closed().await, Some(4503));
    eprintln!("the browser hears of a cut after {:.1?}", cut.elapsed());
    sleep(CUT.saturating_sub(cut.elapsed())).await;
    docker(&["network", "connect", network, workspace]);
    let (mut browser, shown, took) = setup.attach_again(&terminal, &shell).await;
    for text in ["before-everything", "still-there", "done-meanwhile"] {
        assert!(shown.contains(text), "{text:?} is not in {shown:?}");
    }
    eprintln!("back {took:.1?} after the machine's network");

    // The service is restarted.
    setup.service.stop().await;
    assert_eq!(browser.closed().await, Some(1001));
    setup.service.start();
    let (mut browser, shown, took) = setup.attach_again(&terminal, &shell).await;
    assert!(shown.contains("before-everything"), "{shown:?}");
    eprintln!("back {took:.1?} after a restart of the service");

    // So is the proxy, which cuts every connection without a word.
    docker(&["restart", "--time", "1", &setup.containers.proxy]);
    assert_eq!(browser.closed().await, None);
    let (mut browser, shown, took) = setup.attach_again(&terminal, &shell).await;
    assert!(shown.contains("before-everything"), "{shown:?}");
    eprintln!("back {took:.1?} after a restart of the proxy");

    // The owner shuts the system out.
    let path = format!("/api/systems/{}/disconnect", setup.system.0);
    let start = Instant::now();
    let done = setup.ask(Method::POST, &path, None).await.unwrap();
    assert_eq!(done.0, 204, "{}", done.1);
    assert_eq!(browser.closed().await, Some(4503));
    eprintln!(
        "closed {:.1?} after the credential was revoked",
        start.elapsed()
    );
    until("the connector is refused", async || {
        logs(&setup.containers.connector, "5").contains("refused (401)")
    })
    .await;
    assert!(!setup.is_connected().await);
    let mut browser = setup.try_attach(&terminal).await.unwrap();
    assert_eq!(browser.closed().await, Some(4503));
    setup.finish().await;
}
