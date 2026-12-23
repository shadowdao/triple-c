//! Signing in through a real Authentik, started for this test and removed
//! after it. It needs Docker, a few gigabytes of memory and some minutes, so
//! it runs only when asked for:
//!
//! ```sh
//! cargo test --locked --test live_authentik -- --ignored
//! ```
//!
//! The containers are on Docker's default bridge and are reached by their
//! addresses, so the test must run on Linux, on the Docker host or in a
//! container of its default bridge.
//!
//! A run that is killed leaves its containers behind. List them, and remove
//! those that no other run is using, by name, with their volumes:
//!
//! ```sh
//! docker ps -a --filter name=tcw-test-authentik- --format '{{.Names}}  {{.Status}}'
//! docker rm -f -v tcw-test-authentik-<process id>-{server,worker,db}
//! ```

use std::collections::BTreeMap;
use std::io::Write;
use std::net::SocketAddr;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::{header, StatusCode};
use reqwest::Response;
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use triple_c_web::routes::router;
use url::Url;
use uuid::Uuid;

mod common;

use common::sign_in::{entries, location, Browser};
use common::{CLIENT_ID, CLIENT_SECRET, COOKIE, ORIGIN};

const IMAGE: &str = "ghcr.io/goauthentik/server:2026.11.1";
const DATABASE_IMAGE: &str = "postgres:18-alpine";
const APPLICATION: &str = "tcw-test";
const GROUP: &str = "triple-c-users";
const MEMBER: &str = "tcw-member";
const OUTSIDER: &str = "tcw-outsider";
/// The first start of Authentik sets up its whole database.
const STARTS_WITHIN: Duration = Duration::from_secs(10 * 60);

/// How long one request to Authentik may take. It is slow while it starts.
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);

/// The test's containers, removed when this is dropped, also by a panic.
struct Containers {
    database: String,
    server: String,
    worker: String,
}

impl Containers {
    fn new() -> Containers {
        let name = |part| format!("tcw-test-authentik-{}-{part}", std::process::id());
        Containers {
            database: name("db"),
            server: name("server"),
            worker: name("worker"),
        }
    }
}

impl Drop for Containers {
    fn drop(&mut self) {
        let names = [&self.server, &self.worker, &self.database];
        if std::thread::panicking() {
            for name in names {
                let logs = Command::new("docker")
                    .args(["logs", "--tail", "40", name])
                    .output();
                if let Ok(logs) = logs {
                    eprintln!("--- {name}");
                    eprintln!("{}", String::from_utf8_lossy(&logs.stdout));
                    eprintln!("{}", String::from_utf8_lossy(&logs.stderr));
                }
            }
        }
        // One at a time: a container that was never made must not keep the
        // others. `-v` removes the volumes their images declare.
        for name in names {
            match Command::new("docker")
                .args(["rm", "-f", "-v", name])
                .output()
            {
                Ok(done) if done.status.success() => {}
                Ok(done) => eprintln!("{}", String::from_utf8_lossy(&done.stderr)),
                Err(error) => eprintln!("cannot remove {name}: {error}"),
            }
        }
    }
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

/// Makes a container, without starting it, with `memory` and no more.
fn create(name: &str, memory: &str, env: &[(&str, &str)], image: &str, command: &[&str]) {
    let env: Vec<String> = env.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut args = vec!["create", "--name", name];
    args.extend(["--memory", memory, "--memory-swap", memory]);
    for variable in &env {
        args.extend(["--env", variable]);
    }
    args.push(image);
    args.extend(command);
    docker(&args);
}

fn address(container: &str) -> String {
    let format = "{{.NetworkSettings.Networks.bridge.IPAddress}}";
    let address = docker(&["inspect", "--format", format, container]);
    assert!(!address.is_empty(), "{container} has no address");
    address
}

/// A password or key for this run only.
fn random() -> String {
    Uuid::new_v4().simple().to_string()
}

/// What Authentik is to hold: one user in [`GROUP`], one in no group, and an
/// application for this service, set up as the README describes.
fn blueprint(password: &str) -> String {
    format!(
        r#"version: 1
metadata:
  name: {APPLICATION}
entries:
  # What the entries below look up must be there first.
  - model: authentik_blueprints.metaapplyblueprint
    attrs:
      identifiers: {{name: Default - Authentication flow}}
      required: true
  - model: authentik_blueprints.metaapplyblueprint
    attrs:
      identifiers: {{name: Default - Provider authorization flow (implicit consent)}}
      required: true
  - model: authentik_blueprints.metaapplyblueprint
    attrs:
      identifiers: {{name: Default - Invalidation flow}}
      required: false
  - model: authentik_blueprints.metaapplyblueprint
    attrs:
      identifiers: {{name: Default - Provider invalidation flow}}
      required: true
  - model: authentik_blueprints.metaapplyblueprint
    attrs:
      identifiers: {{name: System - OAuth2 Provider - Scopes}}
      required: true

  - model: authentik_core.group
    id: group
    identifiers: {{name: {GROUP}}}
  - model: authentik_core.user
    identifiers: {{username: {MEMBER}}}
    attrs:
      name: Test Member
      email: member@example.com
      password: "{password}"
      groups: [!KeyOf group]
  - model: authentik_core.user
    identifiers: {{username: {OUTSIDER}}}
    attrs:
      name: Test Outsider
      email: outsider@example.com
      password: "{password}"

  - model: authentik_providers_oauth2.oauth2provider
    id: provider
    identifiers: {{name: {APPLICATION}}}
    attrs:
      authorization_flow: !Find [authentik_flows.flow, [slug, default-provider-authorization-implicit-consent]]
      invalidation_flow: !Find [authentik_flows.flow, [slug, default-provider-invalidation-flow]]
      client_type: confidential
      client_id: "{CLIENT_ID}"
      client_secret: "{CLIENT_SECRET}"
      grant_types: [authorization_code]
      redirect_uris:
        - matching_mode: strict
          url: "{ORIGIN}/auth/callback"
      signing_key: !Find [authentik_crypto.certificatekeypair, [name, authentik Self-signed Certificate]]
      issuer_mode: per_provider
      sub_mode: hashed_user_id
      property_mappings:
        - !Find [authentik_providers_oauth2.scopemapping, [managed, goauthentik.io/providers/oauth2/scope-openid]]
        - !Find [authentik_providers_oauth2.scopemapping, [managed, goauthentik.io/providers/oauth2/scope-email]]
        - !Find [authentik_providers_oauth2.scopemapping, [managed, goauthentik.io/providers/oauth2/scope-profile]]
  - model: authentik_core.application
    identifiers: {{slug: {APPLICATION}}}
    attrs:
      name: {APPLICATION}
      provider: !KeyOf provider
"#
    )
}

/// Starts Authentik and returns its server's address.
async fn start_authentik(containers: &Containers, password: &str) -> SocketAddr {
    let database_password = random();
    create(
        &containers.database,
        "512m",
        &[
            ("POSTGRES_USER", "authentik"),
            ("POSTGRES_DB", "authentik"),
            ("POSTGRES_PASSWORD", &database_password),
        ],
        DATABASE_IMAGE,
        &[],
    );
    docker(&["start", &containers.database]);
    let database = address(&containers.database);
    let ready = async {
        loop {
            let asked = Command::new("docker")
                .args(["exec", &containers.database, "pg_isready", "-q"])
                .args(["-h", "127.0.0.1", "-U", "authentik"])
                .status()
                .expect("cannot run docker");
            if asked.success() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), ready)
        .await
        .expect("the database did not start");

    let secret_key = format!("{}{}", random(), random());
    let env = [
        ("AUTHENTIK_SECRET_KEY", secret_key.as_str()),
        ("AUTHENTIK_POSTGRESQL__HOST", &database),
        ("AUTHENTIK_POSTGRESQL__USER", "authentik"),
        ("AUTHENTIK_POSTGRESQL__NAME", "authentik"),
        ("AUTHENTIK_POSTGRESQL__PASSWORD", &database_password),
        ("AUTHENTIK_ERROR_REPORTING__ENABLED", "false"),
        ("AUTHENTIK_DISABLE_UPDATE_CHECK", "true"),
        ("AUTHENTIK_DISABLE_STARTUP_ANALYTICS", "true"),
        ("AUTHENTIK_AVATARS", "initials"),
        ("AUTHENTIK_WEB__WORKERS", "1"),
    ];
    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(blueprint(password).as_bytes()).unwrap();
    // `docker cp` keeps the mode, and Authentik does not run as its owner.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o644))
            .unwrap();
    }
    create(&containers.worker, "1536m", &env, IMAGE, &["worker"]);
    let target = format!("{}:/blueprints/{APPLICATION}.yaml", containers.worker);
    docker(&["cp", file.path().to_str().unwrap(), &target]);
    docker(&["start", &containers.worker]);
    create(&containers.server, "1536m", &env, IMAGE, &["server"]);
    docker(&["start", &containers.server]);
    SocketAddr::new(address(&containers.server).parse().unwrap(), 9000)
}

/// Forwards a port of 127.0.0.1 to `to`, and returns it. The service takes an
/// issuer without HTTPS only on this machine.
async fn forward(to: SocketAddr) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut from, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                if let Ok(mut to) = TcpStream::connect(to).await {
                    let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
                }
            });
        }
    });
    port
}

/// Waits until the application's discovery document and keys are served.
async fn wait_for(issuer: &str) {
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(ANSWERS_WITHIN)
        .build()
        .unwrap();
    let json = async |url: String| -> Option<Value> {
        let answer = http.get(url).send().await.ok()?;
        if !answer.status().is_success() {
            return None;
        }
        serde_json::from_slice(&answer.bytes().await.ok()?).ok()
    };
    let start = Instant::now();
    loop {
        if let Some(document) = json(format!("{issuer}.well-known/openid-configuration")).await {
            let keys = document["jwks_uri"].as_str().unwrap().to_owned();
            if json(keys).await.is_some_and(|keys| keys["keys"].is_array()) {
                assert_eq!(document["issuer"], issuer);
                return;
            }
        }
        assert!(start.elapsed() < STARTS_WITHIN, "Authentik did not start");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// A browser at Authentik: it follows redirects and fills in the sign-in
/// flow through the API that Authentik's own pages use.
struct AtAuthentik {
    http: reqwest::Client,
    cookies: BTreeMap<String, String>,
}

impl AtAuthentik {
    fn new() -> AtAuthentik {
        AtAuthentik {
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(ANSWERS_WITHIN)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            cookies: BTreeMap::new(),
        }
    }

    /// A GET, or a POST of `body`, with the cookies.
    async fn send(&mut self, url: Url, body: Option<Value>) -> Response {
        let mut request = match body {
            Some(body) => self
                .http
                .post(url)
                .header("content-type", "application/json")
                .body(body.to_string()),
            None => self.http.get(url),
        };
        let cookies: Vec<String> = self
            .cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        if !cookies.is_empty() {
            request = request.header("cookie", cookies.join("; "));
        }
        let answer = request.send().await.expect("cannot reach Authentik");
        for cookie in answer.headers().get_all("set-cookie") {
            let pair = cookie.to_str().unwrap().split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            self.cookies.insert(name.into(), value.into());
        }
        answer
    }

    /// Signs in as `user`, starting at `authorize`. Returns the path and
    /// query on this service that Authentik sends the browser back to.
    async fn sign_in(&mut self, authorize: &str, user: &str, password: &str) -> String {
        let mut answer = self.send(Url::parse(authorize).unwrap(), None).await;
        for _ in 0..30 {
            let url = answer.url().clone();
            if answer.status().is_redirection() {
                let location = answer.headers()["location"].to_str().unwrap();
                if let Some(callback) = location.strip_prefix(ORIGIN) {
                    return callback.to_owned();
                }
                answer = self.send(url.join(location).unwrap(), None).await;
                continue;
            }
            assert!(
                answer.status().is_success(),
                "{}: {}",
                url.path(),
                answer.status()
            );
            // A flow's page: ask the API behind it instead.
            if let Some(flow) = url.path().strip_prefix("/if/flow/") {
                let flow = flow.trim_end_matches('/');
                let mut executor = url
                    .join(&format!("/api/v3/flows/executor/{flow}/"))
                    .unwrap();
                executor
                    .query_pairs_mut()
                    .append_pair("query", url.query().unwrap_or_default());
                answer = self.send(executor, None).await;
                continue;
            }
            let challenge: Value = serde_json::from_slice(&answer.bytes().await.unwrap())
                .expect("Authentik's answer is not a challenge");
            let component = challenge["component"].as_str().unwrap_or_default();
            answer = match component {
                "xak-flow-redirect" => {
                    let to = challenge["to"].as_str().unwrap();
                    if let Some(callback) = to.strip_prefix(ORIGIN) {
                        return callback.to_owned();
                    }
                    self.send(url.join(to).unwrap(), None).await
                }
                "ak-stage-identification" => {
                    let body = json!({ "component": component, "uid_field": user });
                    self.send(url, Some(body)).await
                }
                "ak-stage-password" => {
                    let body = json!({ "component": component, "password": password });
                    self.send(url, Some(body)).await
                }
                other => panic!("an unexpected step in the sign-in: {other:?}"),
            };
        }
        panic!("the sign-in did not end");
    }
}

#[tokio::test]
#[ignore = "needs Docker and takes minutes"]
async fn signs_in_through_authentik() {
    let containers = Containers::new();
    let password = random();
    let server = start_authentik(&containers, &password).await;
    let port = forward(server).await;
    let issuer = format!("http://127.0.0.1:{port}/application/o/{APPLICATION}/");
    wait_for(&issuer).await;
    let pool = common::test_db().await;
    let state = common::state_with(
        pool.clone(),
        &[
            ("TCW_OIDC_ISSUER", &issuer),
            ("TCW_ALLOWED_GROUP", GROUP),
            ("TCW_ADMIN_GROUP", "triple-c-admins"),
        ],
    );
    let router = router(state);
    // Signs in `user` in a new browser, up to the answer to the callback.
    let sign_in = async |user: &str| {
        let mut browser = Browser::new(&router);
        let reply = browser.get("/auth/sign-in").await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
        let authorize = location(&reply).to_owned();
        let callback = AtAuthentik::new()
            .sign_in(&authorize, user, &password)
            .await;
        let reply = browser.get(&callback).await;
        (browser, reply)
    };

    let (mut member, reply) = sign_in(MEMBER).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
    assert_eq!(reply.headers[header::LOCATION], "/");
    let me = member.me().await;
    assert_eq!(me["groups"], json!([GROUP]));
    assert_eq!(me["email"], "member@example.com");
    assert_eq!(me["is_admin"], false);

    let (outsider, reply) = sign_in(OUTSIDER).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.text());
    assert!(!outsider.cookies.contains_key(COOKIE));
    let entries = entries(&pool).await;
    let refusal = entries.last().unwrap();
    assert_eq!(refusal.result, "refused");
    assert_eq!(refusal.detail["reason"], "not in TCW_ALLOWED_GROUP");

    common::drop_test_db(pool).await;
}
