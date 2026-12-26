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
//! container of its default bridge, or of the network in `TCW_TEST_NETWORK`.
//!
//! A run that is killed leaves its containers and its network behind. List
//! them, and remove those that no other run is using, by name:
//!
//! ```sh
//! docker ps -a --filter name=tcw-test-connector- --format '{{.Names}}  {{.Status}}'
//! docker rm -f -v tcw-test-connector-<run>-{connector,workspace,proxy}
//! docker network rm tcw-test-connector-<run>-network
//! ```

use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{header, Method};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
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

use common::docker::{address, bridge, docker, logs, put, Containers, Service};
use common::enrol::{add_system, new_token};
use common::{add_user, COOKIE};

const WORKSPACE_IMAGE: &str = "ghcr.io/shadowdao/triple-c-sandbox:latest";
const PROXY_IMAGE: &str = "haproxy:3.2";
/// Without anything the connector could need: it is one static file.
const PLAIN_IMAGE: &str = "debian:12-slim";
/// The host in the README's example.
const HOST: &str = "triple-c.example.com";
/// The proxy's `timeout tunnel`, instead of the README's minute.
const TUNNEL: Duration = Duration::from_secs(30);
/// How long the machine is without a network.
const CUT: Duration = Duration::from_secs(45);
/// How long anything may take but the first start of the workspace.
const PATIENCE: Duration = Duration::from_secs(90);
/// How long the whole test may take. It must end by itself, or its containers
/// stay.
const WHOLE: Duration = Duration::from_secs(12 * 60);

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

/// The README's example with a rule for ports, but for the service's address.
fn proxy_config_with_ports(service: SocketAddr) -> String {
    let readme = concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md");
    let readme = std::fs::read_to_string(readme).unwrap();
    let mut examples = readme.split("```haproxy\n").skip(1);
    let mut example = |with: &str| {
        let found = examples.find(|rest| rest.split("```").next().unwrap().contains(with));
        found.unwrap().split("```").next().unwrap()
    };
    // As the README says: `defaults` stays, and all after it is another.
    let (defaults, _) = example("defaults\n").split_once("frontend https").unwrap();
    let config = format!("{defaults}{}", example("backend triple_c_ports").trim_end());
    assert_eq!(config.matches("127.0.0.1:8080").count(), 2);
    config.replace("127.0.0.1:8080", &service.to_string()) + "\n"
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
    let config = changed(example.into(), "timeout tunnel 60s", tunnel);
    changed(config, "127.0.0.1:8080", service.to_string())
}

/// A certificate for [`HOST`] with its key, and the authority it is from.
fn certificates() -> (String, String) {
    let mut authority = CertificateParams::new([]).unwrap();
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    // Or OpenSSL takes a certificate that has the same one for its own issuer.
    let name = "the authority of this test";
    authority.distinguished_name.push(DnType::CommonName, name);
    let authority = CertifiedIssuer::self_signed(authority, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new([HOST.to_owned(), format!("*.{HOST}")]).unwrap();
    let certificate = certificate.signed_by(&key, &authority).unwrap();
    (certificate.pem() + &key.serialize_pem(), authority.pem())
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
        Setup::behind(proxy_config, false).await
    }

    /// Behind a proxy with this configuration, and with addresses for ports or without.
    async fn behind(proxy_config: fn(SocketAddr) -> String, has_ports: bool) -> Setup {
        let connector = build_connector();
        let pool = common::test_db().await;
        let mut service = Service::new(&pool, HOST).await;
        service.ports = has_ports.then(|| HOST.to_owned());
        let containers = Containers::new("connector");
        let names = ["connector", "workspace", "proxy", "network"];
        let [outside, workspace, proxy, network] = &names.map(|part| containers.name(part));
        let (certificate, authority) = certificates();

        containers.make_network("network");
        containers.make("proxy", "256m", &[], PROXY_IMAGE, &[]);
        let config = proxy_config(service.listen);
        put(
            proxy,
            &[
                ("/usr/local/etc/haproxy/haproxy.cfg", config.as_bytes()),
                ("/etc/haproxy/certs/triple-c.pem", certificate.as_bytes()),
            ],
        );
        docker(&["network", "connect", "--alias", HOST, network, proxy]);
        service.start(&bridge("Subnet"));
        docker(&["start", proxy]);

        let user = add_user(&pool, "ann", false, &[]).await;
        let token = session::create(&pool, user, Utc::now()).await.unwrap();
        let cookie = format!("{COOKIE}={}", token.expose());
        let system = add_system(&pool, user, "box").await;

        let agent_token = [Uuid::new_v4(), Uuid::new_v4()].map(|id| id.simple().to_string());
        let agent_token = agent_token.concat();
        let given = format!("TRIPLEC_AGENT_TOKEN={agent_token}");
        let options = ["--network", network, "--env", &given];
        containers.make("workspace", "2g", &options, WORKSPACE_IMAGE, &[]);
        docker(&["start", workspace]);

        let beside = format!("container:{workspace}");
        let program = "/usr/local/bin/triple-c-connector";
        containers.make(
            "connector",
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
        SocketAddr::new(address(&self.containers.name("proxy")), 443)
    }

    /// What asks at `host`, which leads to the proxy, and follows no redirect.
    fn http(&self, host: &str) -> reqwest::Client {
        let authority = reqwest::Certificate::from_pem(self.authority.as_bytes()).unwrap();
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(150))
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only([authority])
            .resolve(host, self.proxy())
            .build()
            .unwrap()
    }

    /// A request as the page makes it: the status and the answer, or `None` if
    /// there was none.
    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Option<(u16, Value)> {
        let mut request = self
            .http(HOST)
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
        let path = format!("{terminal}/attach?cols=100&rows=30");
        let socket = self.socket(HOST, &path, &self.cookie).await?;
        Some(Browser { socket, shown: 0 })
    }

    /// A WebSocket at `host`, opened by a page there.
    async fn socket(&self, host: &str, path: &str, cookie: &str) -> Option<Socket> {
        let mut trusted = RootCertStore::empty();
        let authority = CertificateDer::from_pem_slice(self.authority.as_bytes());
        trusted.add(authority.unwrap()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(trusted)
            .with_no_client_auth();
        let mut request = format!("wss://{host}{path}").into_client_request().unwrap();
        let origin = format!("https://{host}").parse().unwrap();
        request.headers_mut().insert(header::ORIGIN, origin);
        let cookie = cookie.parse().unwrap();
        request.headers_mut().insert(header::COOKIE, cookie);
        let open = async {
            let stream = TcpStream::connect(self.proxy()).await.ok()?;
            stream.set_nodelay(true).ok()?;
            let host = ServerName::try_from(host.to_owned()).unwrap();
            let tls = TlsConnector::from(Arc::new(tls));
            let stream = tls.connect(host, stream).await.ok()?;
            client_async(request, stream).await.ok()
        };
        Some(timeout(Duration::from_secs(10), open).await.ok()??.0)
    }

    /// Gives a port an address and goes in there as a browser does: its host, and the
    /// cookie that opens it.
    async fn open_port(&self, port: u16) -> (String, String) {
        let path = format!("/api/systems/{}/ports", self.system.0);
        let made = self.ask(Method::POST, &path, Some(json!({ "port": port })));
        let (_, made) = made.await.unwrap();
        let name = made["name"].as_str().unwrap();
        let host = format!("{name}.{HOST}");
        let http = self.http(&host);
        let cookie = |answer: &reqwest::Response| {
            let set = answer.headers()[header::SET_COOKIE].to_str().unwrap();
            set.split(';').next().unwrap().to_owned()
        };

        let begin = http
            .get(format!("https://{host}/.triple-c/open"))
            .header("sec-fetch-site", "same-site")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-dest", "document");
        let begun = begin.send().await.unwrap();
        assert_eq!(begun.status(), 303);
        let to = begun.headers()[header::LOCATION].to_str().unwrap();
        let start = format!("https://{HOST}/port#{name}.");
        let hash = to.strip_prefix(&start).unwrap().strip_suffix('/').unwrap();
        let body = json!({ "asked": hash, "path": "/" });
        let enter = format!("/api/ports/{name}/enter");
        let (status, let_in) = self.ask(Method::POST, &enter, Some(body)).await.unwrap();
        assert_eq!(status, 200, "{let_in}");
        let to = let_in["to"].as_str().unwrap();
        let code = to.split_once('#').unwrap().1.strip_suffix('/').unwrap();
        let enter = http
            .post(format!("https://{host}/.triple-c/enter"))
            .header(header::ORIGIN, format!("https://{host}"))
            .header("sec-fetch-site", "same-origin")
            .header(header::COOKIE, cookie(&begun))
            .body(code.to_owned());
        let entered = enter.send().await.unwrap();
        assert_eq!(entered.status(), 204);
        let cookie = cookie(&entered);
        (host, cookie)
    }

    /// The workspace fills its home folder first, and starts the agent last.
    async fn answers(&self) -> Duration {
        within(Duration::from_secs(240), "the agent answers", async || {
            let listing = self.ask(Method::GET, &self.terminals(), None).await;
            matches!(listing, Some((200, _)))
        })
        .await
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
        let log = logs(&self.containers.name("connector"), "all");
        log.matches("connected to").count()
    }

    async fn finish(self) {
        let pool = self.pool.clone();
        drop(self);
        common::drop_test_db(pool).await;
    }
}

type Socket = WebSocketStream<TlsStream<TcpStream>>;

/// A browser's end of an attached terminal.
struct Browser {
    socket: Socket,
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

    let took = setup.answers().await;
    eprintln!("the first terminal is possible after {took:.1?}");
    let connector = &setup.containers.name("connector");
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
    let [workspace, network] = &["workspace", "network"].map(|part| setup.containers.name(part));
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
    setup.service.start(&bridge("Subnet"));
    let (mut browser, shown, took) = setup.attach_again(&terminal, &shell).await;
    assert!(shown.contains("before-everything"), "{shown:?}");
    eprintln!("back {took:.1?} after a restart of the service");

    // So is the proxy, which cuts every connection without a word.
    docker(&["restart", "--time", "1", &setup.containers.name("proxy")]);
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
        logs(&setup.containers.name("connector"), "5").contains("refused (401)")
    })
    .await;
    assert!(!setup.is_connected().await);
    let mut browser = setup.try_attach(&terminal).await.unwrap();
    assert_eq!(browser.closed().await, Some(4503));
    setup.finish().await;
}

/// How long nothing passes on a port. Longer than what the proxy's `defaults` allow.
const SILENT: Duration = Duration::from_secs(90);
/// How many files the page has.
const FILES: usize = 300;

/// What runs in the workspace, on 127.0.0.1 and on ::1.
const PROGRAM: &str = r##"
import base64, hashlib, http.server, socket, sys, threading, time

class Program(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *_): pass
    def do_GET(self):
        silent = float(sys.argv[1])
        if self.path == "/events":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b"data: first\n\n")
            time.sleep(silent)
            self.wfile.write(b"data: second\n\n")
            self.close_connection = True
        elif self.path == "/endless":
            self.send_response(200)
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b"part")
            time.sleep(1000)
        elif self.path == "/socket":
            key = self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            self.send_response(101)
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            accept = base64.b64encode(hashlib.sha1(key.encode()).digest()).decode()
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.wfile.write(b"\x81\x04here")
            if self.rfile.read(1): self.wfile.write(b"\x81\x05heard")
            self.close_connection = True
        else:
            body = f"{self.path} {self.headers['Host']} ".encode() + b"x" * 20000
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

class Server(http.server.ThreadingHTTPServer):
    request_queue_size = 100
class V6(Server):
    address_family = socket.AF_INET6
threading.Thread(target=V6(("::1", 3001), Program).serve_forever).start()
Server(("127.0.0.1", 3000), Program).serve_forever()
"##;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and takes minutes"]
async fn a_port_through_haproxy() {
    let done = timeout(WHOLE, port_through_haproxy()).await;
    done.expect("it took too long");
}

async fn port_through_haproxy() {
    let setup = Setup::behind(proxy_config_with_ports, true).await;
    setup.answers().await;
    let workspace = &setup.containers.name("workspace");
    put(workspace, &[("/opt/program.py", PROGRAM.as_bytes())]);
    let silent = SILENT.as_secs().to_string();
    docker(&[
        "exec",
        "-d",
        "-u",
        "claude",
        workspace,
        "python3",
        "/opt/program.py",
        &silent,
    ]);
    let path = format!("/api/systems/{}/ports", setup.system.0);
    until("the program listens", async || {
        let listed = setup.ask(Method::GET, &path, None).await;
        matches!(listed, Some((200, found)) if found["ports"] == json!([3000, 3001]))
    })
    .await;
    // The README says how to find out whether the proxy passes `Host` on.
    let nobody = format!("{}.{HOST}", "a".repeat(26));
    let health = format!("https://{nobody}/healthz");
    let asked = setup
        .http(&nobody)
        .get(health)
        .header("sec-fetch-site", "none");
    let answer = asked.send().await.unwrap();
    assert_eq!(answer.status(), 303);
    let to = answer.headers()[header::LOCATION].to_str().unwrap();
    assert!(to.starts_with(&format!("https://{HOST}/port#")), "{to}");
    assert_eq!(
        setup.ask(Method::GET, "/healthz", None).await.unwrap().0,
        200
    );

    // What it takes to be a browser with HTTP/2.
    let network = &setup.containers.name("network");
    let options = ["--network", network, "--entrypoint", "sleep"];
    let containers = &setup.containers;
    containers.make("browser", "512m", &options, WORKSPACE_IMAGE, &["infinity"]);
    let browser = &containers.name("browser");
    docker(&["start", browser]);

    let mut endless = Vec::new();
    for port in [3000, 3001] {
        let (host, cookie) = &setup.open_port(port).await;
        let http = setup.http(host);
        // First the page itself. Until then nobody knows whose the rest would be.
        let page = http
            .get(format!("https://{host}/"))
            .header(header::COOKIE, cookie)
            .header("sec-fetch-site", "none")
            .header("sec-fetch-dest", "document");
        let page = page.send().await.unwrap().text().await.unwrap();
        assert!(page.starts_with(&format!("/ localhost:{port} ")), "{page}");
        // More than the proxy allows each address at the service's `/auth/`.
        let files: String = (0..FILES)
            .map(|n| format!("url = \"https://{host}/auth/{n}\"\noutput = \"/dev/null\"\n"))
            .collect();
        put(
            browser,
            &[
                ("/ca.pem", setup.authority.as_bytes()),
                ("/files", files.as_bytes()),
            ],
        );
        let to_proxy = format!("::{HOST}:443");
        let start = Instant::now();
        let got = docker(&[
            "exec",
            browser,
            "curl",
            "-sS",
            "--http2",
            "--parallel",
            "--parallel-max",
            "100",
            "--cacert",
            "/ca.pem",
            "--connect-to",
            &to_proxy,
            "-H",
            &format!("cookie: {cookie}"),
            "-H",
            "sec-fetch-site: same-origin",
            "-H",
            "sec-fetch-dest: script",
            "-w",
            "%{http_code} %{http_version} %{size_download}\\n",
            "-K",
            "/files",
        ]);
        let took = start.elapsed();
        let whole = got.lines().filter(|line| {
            let size = line
                .strip_prefix("200 2 ")
                .map(|size| size.parse::<usize>());
            matches!(size, Some(Ok(20_000..)))
        });
        assert_eq!(whole.count(), FILES, "{got}");
        eprintln!("a page of {FILES} files from port {port}: {took:.1?}");

        // Nothing passes for longer than the proxy's `defaults` allow.
        let events = async {
            let asked = http
                .get(format!("https://{host}/events"))
                .header(header::COOKIE, cookie)
                .header("sec-fetch-site", "same-origin")
                .header("sec-fetch-dest", "empty");
            let mut answer = asked.send().await.unwrap();
            assert_eq!(answer.status(), 200);
            let start = Instant::now();
            let first = answer.chunk().await.unwrap().unwrap();
            assert_eq!(first, "data: first\n\n");
            let at = start.elapsed();
            assert!(at < SILENT / 2, "it came after {at:?}");
            let second = answer.chunk().await.unwrap().unwrap();
            assert_eq!(second, "data: second\n\n");
            // Nothing said how long it is, and it is whole: the real agent says so.
            assert_eq!(answer.chunk().await.unwrap(), None);
        };
        let socket = async {
            let mut socket = setup.socket(host, "/socket", cookie).await.unwrap();
            let next = async |socket: &mut Socket| {
                let next = timeout(PATIENCE, socket.next())
                    .await
                    .expect("nothing comes");
                next.unwrap().unwrap().into_text().unwrap().to_string()
            };
            assert_eq!(next(&mut socket).await, "here");
            sleep(SILENT).await;
            socket.send(Message::text("x")).await.unwrap();
            assert_eq!(next(&mut socket).await, "heard");
        };
        tokio::join!(events, socket);

        let asked = http
            .get(format!("https://{host}/endless"))
            .header(header::COOKIE, cookie)
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-dest", "empty");
        let mut answer = asked.send().await.unwrap();
        assert_eq!(answer.chunk().await.unwrap().unwrap(), "part");
        endless.push((port, answer));
    }
    // Nothing says how long these are. They are not whole when the system is cut off.
    docker(&["kill", &setup.containers.name("connector")]);
    for (port, mut answer) in endless {
        let end = timeout(PATIENCE, answer.chunk()).await.expect("it stays");
        assert!(end.is_err(), "from port {port}: {end:?}");
    }

    // The limit of the service's own `/auth/` has not begun, and is still there.
    let mut answers = Vec::new();
    for _ in 0..60 {
        let answer = setup.ask(Method::GET, "/auth/nothing", None).await;
        answers.push(answer.unwrap().0);
    }
    assert_eq!(answers[..50], [404; 50]);
    assert_eq!(answers.last(), Some(&429));
    setup.finish().await;
}
