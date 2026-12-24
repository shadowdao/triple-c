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
use std::time::Duration;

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
use uuid::Uuid;

mod common;

use common::docker::{address, docker, own_address, put, Containers, Service};
use common::enrol::{add_system, new_credential, new_token, with_token};
use common::machine::{Machine, Socket};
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

/// The README's examples in `language`, in their order.
fn examples(language: &str) -> Vec<String> {
    let readme = file("README.md");
    let start = format!("```{language}\n");
    let blocks = readme.split(&start).skip(1);
    // One in a list is indented, and so is the line that ends it.
    let blocks = blocks.map(|rest| rest.split("```").next().unwrap().trim_end().to_owned() + "\n");
    blocks.collect()
}

/// The configurations of the outer proxies, as the README says how to make them,
/// for an inner one at `inner`.
fn outer_configs(inner: SocketAddr) -> (String, String) {
    let inner = inner.to_string();
    let [whole, backend] = examples("haproxy").try_into().unwrap();
    let (front, _) = whole.split_once("backend triple_c\n").unwrap();
    let haproxy = changed(
        &format!("{front}{backend}"),
        &[
            ("timeout client 60s", 1, "timeout client 3s"),
            ("timeout server 60s", 1, "timeout server 3s"),
            ("192.0.2.20:8443", 1, &inner),
        ],
    );
    let [whole, tls] = examples("nginx").try_into().unwrap();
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
            ("web:8080", 1, &service.listen.to_string()),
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
