//! Who gets through the HAProxy that `compose.tls.example.yml` puts in front of
//! the service, with `tls/haproxy.cfg` as it is, and with the README's examples
//! for the outer proxy. It needs Docker, so it runs only when asked for:
//!
//! ```sh
//! cargo test --locked --test live_tls -- --ignored --nocapture
//! ```
//!
//! As `live_connector`, it must run on Linux, on the Docker host or in a
//! container of its default bridge, or of the network in `TCW_TEST_NETWORK`. What a killed run leaves behind has names
//! that begin with `tcw-test-tls-`.

use std::net::SocketAddr;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, WebSocketUpgrade};
use axum::routing::{get, post};
use axum::Router;
use chrono::{Datelike, Utc};
use futures_util::{SinkExt, StreamExt};
use rcgen::{date_time_ymd, CertificateParams, DnType, KeyPair};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::sleep;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use tokio_rustls::rustls::{self, ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use triple_c_web::auth::session;
use triple_c_web::systems::SystemId;
use uuid::Uuid;

mod common;

use common::docker::{address, docker, own_address, put, Containers, Service};
use common::enrol::{add_system, new_credential, new_token, with_token};
use common::machine::{Machine, Socket};
use common::ports::{app, runs};
use common::terminals::Fake;
use common::{add_user, COOKIE};

const NGINX: &str = "nginx:1.30-alpine";
/// The host in the README's examples.
const HOST: &str = "triple-c.example.com";
/// The name in the certificate of the HAProxy beside the service.
const INNER: &str = "triple-c-web";
/// Longer than `timeout tunnel` of all proxies, which stays as it is.
const IDLE: Duration = Duration::from_secs(80);
/// An address that a client claims to have.
const FORGED: &str = "203.0.113.66";

/// A certificate that is its own authority, as the README makes them.
struct Identity {
    certificate: String,
    key: String,
}

impl Identity {
    fn new(name: &str, is_expired: bool) -> Identity {
        let mut parameters = CertificateParams::new([name.to_owned()]).unwrap();
        parameters
            .distinguished_name
            .push(DnType::CommonName, name.to_owned());
        if is_expired {
            parameters.not_before = date_time_ymd(2020, 1, 1);
            parameters.not_after = date_time_ymd(2022, 1, 1);
        }
        let key = KeyPair::generate().unwrap();
        Identity {
            certificate: parameters.self_signed(&key).unwrap().pem(),
            key: key.serialize_pem(),
        }
    }

    fn both(&self) -> String {
        format!("{}{}", self.certificate, self.key)
    }
}

/// A port of this machine that leads to `to` through TLS, so that everything
/// here can speak without it. Without a connection there it hangs up.
async fn tunnel(
    to: SocketAddr,
    name: &'static str,
    trusted: &Identity,
    own: Option<&Identity>,
) -> SocketAddr {
    let mut roots = RootCertStore::empty();
    let certificate = |of: &Identity| CertificateDer::from_pem_slice(of.certificate.as_bytes());
    roots.add(certificate(trusted).unwrap()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots);
    let config = match own {
        None => config.with_no_client_auth(),
        Some(own) => {
            let key = PrivateKeyDer::from_pem_slice(own.key.as_bytes()).unwrap();
            let chain = vec![certificate(own).unwrap()];
            config.with_client_auth_cert(chain, key).unwrap()
        }
    };
    let connector = TlsConnector::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let here = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut near, _) = listener.accept().await.unwrap();
            let connector = connector.clone();
            tokio::spawn(async move {
                let far = TcpStream::connect(to).await.unwrap();
                let name = ServerName::try_from(name).unwrap();
                match connector.connect(name, far).await {
                    Ok(mut far) => drop(tokio::io::copy_bidirectional(&mut near, &mut far).await),
                    Err(error) => eprintln!("no TLS to {to}: {error}"),
                }
            });
        }
    });
    here
}

fn http() -> reqwest::Client {
    let http = reqwest::Client::builder().no_proxy();
    http.timeout(Duration::from_secs(10)).build().unwrap()
}

/// The status of the health check, or `None` if there is no answer.
async fn health(at: SocketAddr) -> Option<u16> {
    let request = http().get(format!("http://{at}/healthz"));
    let answer = request.header("host", HOST).send().await.ok()?;
    Some(answer.status().as_u16())
}

/// Whether a WebSocket on which nothing happens stays open for [`IDLE`]. As a
/// browser does, this answers pings.
async fn stays(browser: &mut Socket) -> bool {
    let end = async { while let Some(Ok(_)) = browser.next().await {} };
    tokio::time::timeout(IDLE, end).await.is_err()
}

/// How many connections the HAProxy in this container has from outside, with
/// those of which only a half is left.
fn connections(container: &str) -> usize {
    let port = format!(":{:04X}", 8443);
    let table = docker(&["exec", container, "cat", "/proc/net/tcp", "/proc/net/tcp6"]);
    let lines = table.lines().filter(|line| line.contains(&port));
    let of_clients = lines.filter(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // Not the one that listens, nor those that are the kernel's alone.
        let is_listening = fields[3] == "0A";
        fields[1].ends_with(&port) && !is_listening && fields[9] != "0"
    });
    of_clients.count()
}

async fn until_healthy(at: SocketAddr) {
    for _ in 0..100 {
        if health(at).await == Some(200) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{at} is not there");
}

async fn websocket(at: SocketAddr, path: &str, headers: &[(&'static str, &str)]) -> Socket {
    let mut request = format!("ws://{HOST}{path}").into_client_request().unwrap();
    for (name, value) in headers {
        request.headers_mut().insert(*name, value.parse().unwrap());
    }
    let stream = TcpStream::connect(at).await.unwrap();
    client_async(request, stream).await.unwrap().0
}

/// Whether a terminal shows what is typed.
async fn shows(browser: &mut Socket, typed: &'static str) -> bool {
    if browser.send(Message::binary(typed)).await.is_err() {
        return false;
    }
    let shown = async {
        while let Some(Ok(message)) = browser.next().await {
            let text = String::from_utf8_lossy(&message.into_data()).into_owned();
            if text.contains(typed) {
                return true;
            }
        }
        false
    };
    let shown = tokio::time::timeout(Duration::from_secs(10), shown).await;
    shown.unwrap_or(false)
}

/// `text` with each of these replaced, which must be there `count` times.
fn changed(text: &str, changes: &[(&str, usize, &str)]) -> String {
    let mut text = text.to_owned();
    for (from, count, to) in changes {
        assert_eq!(text.matches(from).count(), *count, "{from}");
        text = text.replace(from, to);
    }
    text
}

fn file(path: &str) -> String {
    let path = format!("{}/../{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}

/// The README's only example in `language` that has `text` in it.
fn example(language: &str, text: &str) -> String {
    let readme = file("README.md");
    let start = format!("```{language}\n");
    let blocks = readme.split(&start).skip(1);
    // One in a list is indented, and so is the line that ends it.
    let blocks = blocks.map(|rest| rest.split("```").next().unwrap().trim_end().to_owned() + "\n");
    let mut blocks: Vec<_> = blocks.filter(|block| block.contains(text)).collect();
    assert_eq!(blocks.len(), 1, "{text}");
    blocks.remove(0)
}

/// The configurations of the outer proxies, as the README says how to make them,
/// for an inner one at `inner`.
fn outer_configs(inner: SocketAddr) -> (String, String) {
    let inner = inner.to_string();
    let whole = example("haproxy", "defaults\n");
    let backend = example("haproxy", "192.0.2.20:8443");
    let (front, _) = whole.split_once("backend triple_c\n").unwrap();
    let haproxy = changed(
        &format!("{front}{backend}"),
        &[
            ("timeout client 60s", 1, "timeout client 3s"),
            ("timeout server 60s", 1, "timeout server 3s"),
            ("192.0.2.20:8443", 1, &inner),
        ],
    );
    let whole = example("nginx", "limit_req_zone");
    let tls = example("nginx", "proxy_ssl_verify");
    let nginx = changed(
        &whole,
        &[
            (
                "proxy_pass http://127.0.0.1:8080;",
                2,
                &format!("proxy_pass https://{inner};"),
            ),
            (
                "    client_header_timeout 10s;\n",
                1,
                &format!("    client_header_timeout 10s;\n{tls}"),
            ),
        ],
    );
    (haproxy, format!("events {{}}\nhttp {{\n{nginx}}}\n"))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn only_the_proxys_certificate_gets_through() {
    let whole = Duration::from_secs(5 * 60);
    let done = tokio::time::timeout(whole, certificates()).await;
    done.expect("it took too long");
}

async fn certificates() {
    let pool = common::test_db().await;
    let mut service = Service::new(&pool, HOST).await;
    let containers = Containers::new("tls");

    let inner = Identity::new(INNER, false);
    let proxy = Identity::new("triple-c-proxy", false);
    // The same name, and not the same certificate.
    let wrong = Identity::new("triple-c-proxy", false);
    let expired = Identity::new("triple-c-proxy", true);
    let overlay = file("compose.tls.example.yml");
    let image = overlay.split_once("image: ").unwrap().1;
    let image = image.lines().next().unwrap();
    assert!(image.contains("@sha256:"), "{image}");
    let config = changed(
        &file("tls/haproxy.cfg"),
        &[
            ("timeout client 60s", 1, "timeout client 3s"),
            ("timeout server 60s", 1, "timeout server 3s"),
            ("web:8080", 2, &service.listen.to_string()),
        ],
    );
    let start = |part: &str, image: &str, files: &[(&str, &[u8])]| {
        containers.make(part, "256m", &[], image, &[]);
        let name = containers.name(part);
        put(&name, files);
        docker(&["start", &name]);
        address(&name)
    };
    // The expired one is known there too, so that only its age is against it.
    let known = format!("{}{}", expired.certificate, proxy.certificate);
    let inner_address = start(
        "inner",
        image,
        &[
            ("/usr/local/etc/haproxy/haproxy.cfg", config.as_bytes()),
            ("/run/secrets/tls_service", inner.both().as_bytes()),
            ("/run/secrets/tls_proxy_cert", known.as_bytes()),
        ],
    );
    service.start(&format!("{inner_address}/32"));
    let at_inner = SocketAddr::new(inner_address, 8443);

    let with_right = tunnel(at_inner, INNER, &inner, Some(&proxy)).await;
    until_healthy(with_right).await;
    for (what, own) in [
        ("none", None),
        ("a wrong one", Some(&wrong)),
        // It is known there, as its own.
        ("the service's", Some(&inner)),
        ("an expired one", Some(&expired)),
    ] {
        let through = tunnel(at_inner, INNER, &inner, own).await;
        assert_eq!(health(through).await, None, "{what}");
    }
    // Nor does anybody without TLS.
    assert_ne!(health(at_inner).await, Some(200));
    // And it was not that nobody gets in any more.
    assert_eq!(health(with_right).await, Some(200));

    // The outer proxies of the README.
    let site = Identity::new(HOST, false);
    let (known, own) = (inner.certificate.as_bytes(), proxy.both());
    let outer = |to: SocketAddr, parts: [&str; 2]| {
        let (haproxy, nginx) = outer_configs(to);
        let of_haproxy = start(
            parts[0],
            image,
            &[
                ("/usr/local/etc/haproxy/haproxy.cfg", haproxy.as_bytes()),
                ("/etc/haproxy/certs/triple-c.pem", site.both().as_bytes()),
                ("/etc/triple-c-proxy/service.crt", known),
                ("/etc/triple-c-proxy/proxy.pem", own.as_bytes()),
            ],
        );
        let of_nginx = start(
            parts[1],
            NGINX,
            &[
                ("/etc/nginx/nginx.conf", nginx.as_bytes()),
                ("/etc/nginx/tls/triple-c.crt", site.certificate.as_bytes()),
                ("/etc/nginx/tls/triple-c.key", site.key.as_bytes()),
                ("/etc/triple-c-proxy/service.crt", known),
                ("/etc/triple-c-proxy/proxy.pem", own.as_bytes()),
            ],
        );
        [("haproxy", of_haproxy), ("nginx", of_nginx)]
    };

    // Whoever takes the service's place, with a certificate for the same name,
    // gets no request.
    let impostor = Identity::new(INNER, false);
    let of_impostor = start(
        "impostor",
        image,
        &[
            ("/usr/local/etc/haproxy/haproxy.cfg", config.as_bytes()),
            ("/run/secrets/tls_service", impostor.both().as_bytes()),
            ("/run/secrets/tls_proxy_cert", proxy.certificate.as_bytes()),
        ],
    );
    let at_impostor = SocketAddr::new(of_impostor, 8443);
    let direct = tunnel(at_impostor, INNER, &impostor, Some(&proxy)).await;
    // It is there, though the service does not trust it as a proxy.
    until_healthy(direct).await;
    for (name, outer) in outer(at_impostor, ["haproxy-astray", "nginx-astray"]) {
        let through = tunnel(SocketAddr::new(outer, 443), HOST, &site, None).await;
        let mut status = None;
        for _ in 0..100 {
            status = health(through).await;
            if status.is_some() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert!(matches!(status, Some(502 | 503)), "{name}: {status:?}");
    }

    let admin = add_user(&pool, "root", true, &[]).await;
    let token = session::create(&pool, admin, Utc::now()).await.unwrap();
    let cookie = format!("{COOKIE}={}", token.expose());
    let mut idle = Vec::new();
    for (name, outer) in outer(at_inner, ["haproxy", "nginx"]) {
        let through = tunnel(SocketAddr::new(outer, 443), HOST, &site, None).await;
        until_healthy(through).await;

        // Whatever a client says, it is where the outer proxy sees it.
        let made = http()
            .post(format!("http://{through}/api/teams"))
            .header("host", HOST)
            .header("origin", format!("https://{HOST}"))
            .header("cookie", &cookie)
            .header("x-forwarded-for", FORGED)
            .header("content-type", "application/json")
            .body(json!({ "name": name, "oidc_group": name }).to_string())
            .send();
        let status = made.await.unwrap().status().as_u16();
        assert_eq!(status, 201, "{name}");
        let recorded: String = sqlx::query_scalar(
            "SELECT address FROM activity WHERE action = 'create_team' AND target_label = $1",
        )
        .bind(name)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(recorded, own_address().to_string(), "{name}");

        // A system connects without a certificate of its own, and a browser gets
        // to a terminal there. Both stay, though nothing happens for longer than
        // any proxy waits: they carry pings.
        let system = add_system(&pool, admin, name).await;
        let token = new_token(&pool, system).await;
        let authorization = with_token(&token, &new_credential());
        let fake = Fake::default();
        let terminal = Uuid::new_v4();
        fake.add(terminal);
        let machine = websocket(through, "/connect", &[("authorization", &authorization)]).await;
        let machine = Machine::on(machine, fake.agent()).await;
        let path = format!(
            "/api/systems/{}/terminals/{terminal}/attach?cols=80&rows=24",
            system.0
        );
        let origin = format!("https://{HOST}");
        let headers = [("cookie", &*cookie), ("origin", &*origin)];
        let mut browser = websocket(through, &path, &headers).await;
        assert!(shows(&mut browser, "before").await, "{name}");
        idle.push((name, machine, browser));
    }

    // Terminals that are not there, so that the service closes these. The client
    // does not, and what is left of them must not stay for long: there is room
    // for only so many.
    let inner_name = containers.name("inner");
    let before = connections(&inner_name);
    let ann = add_user(&pool, "ann", false, &[]).await;
    let token = session::create(&pool, ann, Utc::now()).await.unwrap();
    let cookie = format!("{COOKIE}={}", token.expose());
    let system = add_system(&pool, ann, "box").await;
    let mut halves = Vec::new();
    for _ in 0..10 {
        let path = format!(
            "/api/systems/{}/terminals/{}/attach?cols=80&rows=24",
            system.0,
            Uuid::new_v4()
        );
        let origin = format!("https://{HOST}");
        let headers = [("cookie", &*cookie), ("origin", &*origin)];
        halves.push(websocket(with_right, &path, &headers).await);
    }
    assert_eq!(connections(&inner_name), before + 10);
    let still = idle.iter_mut().map(|(_, _, browser)| stays(browser));
    let still = futures_util::future::join_all(still).await;
    let left = connections(&inner_name);
    assert!(left <= before, "{before} before, and now {left}");
    drop(halves);

    for ((name, machine, mut browser), stayed) in idle.into_iter().zip(still) {
        assert!(stayed, "{name}");
        assert!(shows(&mut browser, "after").await, "{name}");
        assert!(machine.is_connected(), "{name}");
    }

    drop((containers, service));
    common::drop_test_db(pool).await;
}

/// The same with a rule for ports, as the README says.
fn outer_configs_with_ports(inner: SocketAddr) -> (String, String) {
    let inner = inner.to_string();
    let whole = example("haproxy", "defaults\n");
    let (defaults, _) = whole.split_once("frontend https\n").unwrap();
    let backend = example("haproxy", "192.0.2.20:8443");
    let server = backend.lines().find(|line| line.contains("server web"));
    let server = changed(server.unwrap(), &[("192.0.2.20:8443", 1, &inner)]);
    let ports = example("haproxy", "backend triple_c_ports");
    let ports = changed(&ports, &[("server web 127.0.0.1:8080", 2, server.trim())]);
    let service = example("nginx", "limit_req_zone");
    let ports_of_nginx = example("nginx", "server_name *.triple-c.example.com;");
    let tls = example("nginx", "proxy_ssl_verify");
    let nginx = changed(
        &format!("{service}{ports_of_nginx}"),
        &[
            (
                "proxy_pass http://127.0.0.1:8080;",
                3,
                &format!("proxy_pass https://{inner};"),
            ),
            (
                "client_header_timeout 10s;\n",
                2,
                &format!("client_header_timeout 10s;\n{tls}"),
            ),
        ],
    );
    let nginx = format!("events {{}}\nhttp {{\n{nginx}}}\n");
    (format!("{defaults}{ports}"), nginx)
}

/// Ports through both outer proxies, and the one beside the service with its timeouts as
/// they are.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn ports_go_through_both_proxies() {
    let whole = Duration::from_secs(5 * 60);
    let done = tokio::time::timeout(whole, ports_through_both()).await;
    done.expect("it took too long");
}

async fn ports_through_both() {
    let pool = common::test_db().await;
    let mut service = Service::new(&pool, HOST).await;
    service.ports = Some(HOST.into());
    let containers = Containers::new("tls-ports");
    let inner = Identity::new(INNER, false);
    let proxy = Identity::new("triple-c-proxy", false);
    let overlay = file("compose.tls.example.yml");
    let image = overlay.split_once("image: ").unwrap().1;
    let image = image.lines().next().unwrap();
    let start = |part: &str, image: &str, files: &[(&str, &[u8])]| {
        containers.make(part, "256m", &[], image, &[]);
        let name = containers.name(part);
        put(&name, files);
        docker(&["start", &name]);
        address(&name)
    };
    let config = changed(
        &file("tls/haproxy.cfg"),
        &[("web:8080", 2, &service.listen.to_string())],
    );
    let inner_address = start(
        "inner",
        image,
        &[
            ("/usr/local/etc/haproxy/haproxy.cfg", config.as_bytes()),
            ("/run/secrets/tls_service", inner.both().as_bytes()),
            ("/run/secrets/tls_proxy_cert", proxy.certificate.as_bytes()),
        ],
    );
    service.start(&format!("{inner_address}/32"));
    let at_inner = SocketAddr::new(inner_address, 8443);
    until_healthy(tunnel(at_inner, INNER, &inner, Some(&proxy)).await).await;

    let site = Identity::new(HOST, false);
    let own = proxy.both();
    let (haproxy, nginx) = outer_configs_with_ports(at_inner);
    let outer = [
        start(
            "haproxy",
            image,
            &[
                ("/usr/local/etc/haproxy/haproxy.cfg", haproxy.as_bytes()),
                ("/etc/haproxy/certs/triple-c.pem", site.both().as_bytes()),
                (
                    "/etc/triple-c-proxy/service.crt",
                    inner.certificate.as_bytes(),
                ),
                ("/etc/triple-c-proxy/proxy.pem", own.as_bytes()),
            ],
        ),
        start(
            "nginx",
            NGINX,
            &[
                ("/etc/nginx/nginx.conf", nginx.as_bytes()),
                ("/etc/nginx/tls/triple-c.crt", site.certificate.as_bytes()),
                ("/etc/nginx/tls/triple-c.key", site.key.as_bytes()),
                (
                    "/etc/triple-c-proxy/service.crt",
                    inner.certificate.as_bytes(),
                ),
                ("/etc/triple-c-proxy/proxy.pem", own.as_bytes()),
            ],
        ),
    ];

    let ann = add_user(&pool, "ann", false, &[]).await;
    let token = session::create(&pool, ann, Utc::now()).await.unwrap();
    let cookie = format!("{COOKIE}={}", token.expose());
    let mut checks = Vec::new();
    for (name, outer) in ["haproxy", "nginx"].into_iter().zip(outer) {
        let through = tunnel(SocketAddr::new(outer, 443), HOST, &site, None).await;
        until_healthy(through).await;
        let system = add_system(&pool, ann, name).await;
        let token = new_token(&pool, system).await;
        let authorization = with_token(&token, &new_credential());
        let fake = Fake::default();
        runs(&fake, 3000, app(program()));
        let machine = websocket(through, "/connect", &[("authorization", &authorization)]).await;
        let machine = Machine::on(machine, fake.agent()).await;
        let (host, port_cookie) = enters(through, system, &cookie).await;
        let container = containers.name(name);
        checks.push(async move {
            tokio::join!(
                uses(name, through, &host, &port_cookie),
                asks_whether_clients_are_there(&container),
            );
            drop(machine);
        });
    }
    futures_util::future::join_all(checks).await;
    drop((containers, service));
    common::drop_test_db(pool).await;
}

/// Waits until the kernel has a timer to ask a silent client of this proxy whether it is
/// still there. Nothing else ends the WebSocket of one that has vanished.
async fn asks_whether_clients_are_there(container: &str) {
    const KEEPALIVE: &str = "02:";
    let is_asked = |line: &str| {
        let fields: Vec<_> = line.split_whitespace().collect();
        // Its own address with port 443, established, and the timer.
        fields[1].ends_with(":01BB") && fields[3] == "01" && fields[5].starts_with(KEEPALIVE)
    };
    for _ in 0..100 {
        let connections = docker(&["exec", container, "cat", "/proc/net/tcp"]);
        if connections.lines().skip(1).any(is_asked) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("{container} never asks");
}

/// What runs on the port.
fn program() -> Router {
    let events = async || {
        let events = futures_util::stream::iter([Duration::ZERO, IDLE]);
        let events = events.then(async |wait| {
            sleep(wait).await;
            Ok::<_, std::convert::Infallible>("data: x\n\n")
        });
        let kind = [("content-type", "text/event-stream")];
        (kind, axum::body::Body::from_stream(events))
    };
    let socket = async |upgrade: WebSocketUpgrade| {
        upgrade.on_upgrade(async |mut socket| {
            // Only once the client has said something, after a long silence.
            while let Some(Ok(message)) = socket.recv().await {
                if socket.send(message).await.is_err() {
                    break;
                }
            }
        })
    };
    let up = async |body: axum::body::Body| {
        let size = async |size, piece: Result<_, _>| {
            let piece: axum::body::Bytes = piece.unwrap();
            size + piece.len()
        };
        let size = body.into_data_stream().fold(0, size).await;
        size.to_string()
    };
    let headers = async |headers: axum::http::HeaderMap| {
        // More than nginx takes by itself.
        let long = [("x-long", "a".repeat(12 * 1024))];
        (long, headers["host"].to_str().unwrap().to_owned())
    };
    Router::new()
        .route("/events", get(events))
        .route("/socket", get(socket))
        .route("/up", post(up).layer(DefaultBodyLimit::disable()))
        .fallback(headers)
}

/// Gives port 3000 an address and goes in there: its host, and the cookie that opens it.
async fn enters(through: SocketAddr, system: SystemId, cookie: &str) -> (String, String) {
    let http = reqwest::Client::builder().no_proxy();
    let http = http.redirect(reqwest::redirect::Policy::none());
    let http = http.build().unwrap();
    let asks = async |host: &str, path: &str, cookie: &str, body: String| {
        let request = http
            .post(format!("http://{through}{path}"))
            .header("host", host)
            .header("origin", format!("https://{host}"))
            .header("sec-fetch-site", "same-origin")
            .header("cookie", cookie)
            .header("content-type", "application/json");
        let answer = request.body(body).send().await.unwrap();
        assert!(answer.status().is_success(), "{path}: {answer:?}");
        answer
    };
    let set = |answer: &reqwest::Response| {
        let set = answer.headers()["set-cookie"].to_str().unwrap();
        set.split(';').next().unwrap().to_owned()
    };
    let path = format!("/api/systems/{}/ports", system.0);
    let made = asks(HOST, &path, cookie, json!({ "port": 3000 }).to_string()).await;
    let made: serde_json::Value = serde_json::from_str(&made.text().await.unwrap()).unwrap();
    let name = made["name"].as_str().unwrap();
    let host = format!("{name}.{HOST}");
    let begun = http
        .get(format!("http://{through}/.triple-c/open"))
        .header("host", &host)
        .header("sec-fetch-site", "same-site")
        .header("sec-fetch-dest", "document");
    let begun = begun.send().await.unwrap();
    assert_eq!(begun.status(), 303);
    let to = begun.headers()["location"].to_str().unwrap();
    let start = format!("https://{HOST}/port#{name}.");
    let hash = to.strip_prefix(&start).unwrap().strip_suffix('/').unwrap();
    let body = json!({ "asked": hash, "path": "/" }).to_string();
    let let_in = asks(HOST, &format!("/api/ports/{name}/enter"), cookie, body).await;
    let let_in: serde_json::Value = serde_json::from_str(&let_in.text().await.unwrap()).unwrap();
    let code = let_in["to"].as_str().unwrap().split_once('#').unwrap().1;
    let code = code.strip_suffix('/').unwrap().to_owned();
    let entered = asks(&host, "/.triple-c/enter", &set(&begun), code).await;
    let cookie = set(&entered);
    (host, cookie)
}

/// What a page does at a port through this proxy.
async fn uses(name: &str, through: SocketAddr, host: &str, cookie: &str) {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let asks = |method: reqwest::Method, path: &str| {
        http.request(method, format!("http://{through}{path}"))
            .header("host", host)
            .header("origin", format!("https://{host}"))
            .header("sec-fetch-site", "same-origin")
            .header("sec-fetch-dest", "empty")
            .header("cookie", cookie)
    };
    let get = |path: &str| asks(reqwest::Method::GET, path);
    // More than each address can have at the service's `/auth/`.
    for _ in 0..60 {
        let answer = get("/auth/x").send().await.unwrap();
        assert_eq!(answer.status(), 200, "{name}");
        assert_eq!(answer.headers()["x-long"].len(), 12 * 1024);
        assert_eq!(answer.text().await.unwrap(), "localhost:3000");
    }
    // More than nginx takes by itself.
    let size = 3 << 20;
    let sent = asks(reqwest::Method::POST, "/up").body(vec![b'x'; size]);
    let took = sent.send().await.unwrap().text().await.unwrap();
    assert_eq!(took, size.to_string(), "{name}");

    let events = async {
        let mut answer = get("/events").send().await.unwrap();
        let start = Instant::now();
        assert_eq!(answer.chunk().await.unwrap().unwrap(), "data: x\n\n");
        assert!(start.elapsed() < IDLE / 2, "{name} holds events back");
        let second = answer.chunk().await;
        let second = second.unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(second.unwrap(), "data: x\n\n");
    };
    let socket = async {
        let origin = format!("https://{host}");
        let mut request = format!("ws://{host}/socket").into_client_request().unwrap();
        for (name, value) in [("cookie", cookie), ("origin", &origin)] {
            request.headers_mut().insert(name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(through).await.unwrap();
        let mut socket = client_async(request, stream).await.unwrap().0;
        assert!(shows(&mut socket, "before").await, "{name}");
        assert!(stays(&mut socket).await, "{name}");
        assert!(shows(&mut socket, "after").await, "{name}");
    };
    tokio::join!(events, socket);
}

/// The service leaves such orders out as far as it knows them. This is for the others.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn the_example_for_nginx_obeys_no_program() {
    const SECRET: &str = "a file of the proxy";
    let program = Router::new().fallback(async || {
        let orders = [("x-accel-redirect", "/internal/file"), ("x-kept", "1")];
        (orders, "what the program says")
    });
    let listener = TcpListener::bind((own_address(), 0)).await.unwrap();
    let at = listener.local_addr().unwrap();
    let serving = tokio::spawn(async move { axum::serve(listener, program).await });
    let ports = example("nginx", "server_name *.triple-c.example.com;");
    let line = ports
        .lines()
        .find(|line| line.contains("proxy_ignore_headers"));
    let site = Identity::new(HOST, false);
    let containers = Containers::new("tls-orders");
    // Without the line it does obey: so this looks at the right thing.
    for (part, line, says) in [
        ("with", None, "what the program says"),
        ("without", line, SECRET),
    ] {
        let ports = ports.replace(line.unwrap_or("no such line"), "");
        let config = changed(
            &format!("{}{ports}", example("nginx", "limit_req_zone")),
            &[
                ("http://127.0.0.1:8080", 3, &format!("http://{at}")),
                (
                    "client_max_body_size 0;",
                    1,
                    "location /internal/ { internal; root /srv; }\nclient_max_body_size 0;",
                ),
            ],
        );
        let config = format!("events {{}}\nhttp {{\n{config}}}\n");
        containers.make(part, "256m", &[], NGINX, &[]);
        let name = containers.name(part);
        put(
            &name,
            &[
                ("/etc/nginx/nginx.conf", config.as_bytes()),
                ("/etc/nginx/tls/triple-c.crt", site.certificate.as_bytes()),
                ("/etc/nginx/tls/triple-c.key", site.key.as_bytes()),
                ("/srv/internal/file", SECRET.as_bytes()),
            ],
        );
        docker(&["start", &name]);
        let through = tunnel(SocketAddr::new(address(&name), 443), HOST, &site, None).await;
        let host = format!("{}.{HOST}", "a".repeat(26));
        let mut said = None;
        for _ in 0..100 {
            let asked = http()
                .get(format!("http://{through}/"))
                .header("host", &host);
            if let Ok(answer) = asked.send().await {
                said = Some(answer.text().await.unwrap());
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(said.as_deref(), Some(says), "{part}");
    }
    serving.abort();
}

/// The README has a machine run this every day.
#[test]
#[ignore = "needs openssl"]
fn the_daily_check_looks_at_every_certificate() {
    let ends = |day: chrono::NaiveDate| {
        let mut parameters = CertificateParams::new(["x".to_owned()]).unwrap();
        parameters.not_before = date_time_ymd(2020, 1, 1);
        let (month, of_month) = (day.month() as u8, day.day() as u8);
        parameters.not_after = date_time_ymd(day.year(), month, of_month);
        let key = KeyPair::generate().unwrap();
        let certificate = parameters.self_signed(&key).unwrap().pem();
        format!("{certificate}{}", key.serialize_pem())
    };
    let directory = tempfile::tempdir().unwrap();
    let passes = |files: &[&str]| {
        let mut check = Command::new("sh");
        check.arg(format!(
            "{}/../tls/check-certificates.sh",
            env!("CARGO_MANIFEST_DIR")
        ));
        for (n, content) in files.iter().enumerate() {
            let path = directory.path().join(n.to_string());
            std::fs::write(&path, content).unwrap();
            check.arg(path);
        }
        check.status().unwrap().success()
    };
    let today = Utc::now().date_naive();
    let good = &*ends(today + chrono::Days::new(40));
    let bad = &*ends(today + chrono::Days::new(20));

    assert!(passes(&[good]));
    assert!(passes(&[good, &format!("{good}{good}")]));
    for (what, files) in [
        ("the only one", vec![bad]),
        ("the second file", vec![good, bad]),
        ("the first file", vec![bad, good]),
        ("the second in a file", vec![&*format!("{good}{bad}")]),
        ("the first in a file", vec![&*format!("{bad}{good}")]),
        ("a file without any", vec![good, "nothing"]),
        ("no file", vec![]),
    ] {
        assert!(!passes(&files), "{what}");
    }
}

/// These files as Compose reads them, with these settings in `.env`.
fn composed(files: &[&str], settings: &[(&str, &str)]) -> serde_json::Value {
    let done = Command::new("docker")
        .arg("compose")
        .args(files.iter().flat_map(|file| ["-f", file]))
        .args(["config", "--format=json"])
        .current_dir(format!("{}/..", env!("CARGO_MANIFEST_DIR")))
        .env("TCW_PUBLIC_URL", format!("https://{HOST}"))
        .env("TCW_OIDC_ISSUER", "https://id.example.com")
        .env("TCW_OIDC_CLIENT_ID", "triple-c")
        .env("TCW_TRUSTED_PROXIES", "0.0.0.0/0")
        .envs(settings.iter().copied())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{error}");
    serde_json::from_slice(&done.stdout).unwrap()
}

/// What the overlay makes of the example, as Compose sees it.
#[test]
#[ignore = "needs Docker Compose"]
fn only_the_proxy_beside_the_service_is_published() {
    // Both are there, as when somebody comes from a proxy without TLS.
    let settings = [
        ("TCW_BIND_ADDRESS", "192.0.2.20"),
        ("TCW_TLS_BIND_ADDRESS", "192.0.2.21"),
    ];
    let config = composed(
        &["compose.example.yml", "compose.tls.example.yml"],
        &settings,
    );
    let services = &config["services"];
    assert!(services["web"]["ports"]
        .as_array()
        .is_none_or(Vec::is_empty));
    assert!(services["db"]["ports"].as_array().is_none_or(Vec::is_empty));
    let published = &services["tls"]["ports"][0];
    assert_eq!(published["host_ip"], "192.0.2.21");
    assert_eq!(published["target"], 8443);
    let tls = &services["tls"]["networks"];
    assert_eq!(tls.as_object().unwrap().len(), 1, "it reaches the database");
    let address = tls["proxy"]["ipv4_address"].as_str().unwrap();
    let trusted = &services["web"]["environment"]["TCW_TRUSTED_PROXIES"];
    assert_eq!(*trusted, format!("{address}/32"));

    // Whoever forgets the overlay publishes nothing without TLS.
    let config = composed(&["compose.example.yml"], &settings[1..]);
    let published = &config["services"]["web"]["ports"][0];
    assert_eq!(published["host_ip"], "127.0.0.1");
}
