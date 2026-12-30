//! The page in a real browser, driven by a script in Node.js.

use std::process::{Command, Stdio};
use std::time::Duration;

use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use rcgen::{CertificateParams, KeyPair};
use serde_json::json;
use sqlx::{AssertSqlSafe, PgPool};
use tokio::io::copy_bidirectional;
use tokio::net::{UnixListener, UnixStream};
use triple_c_web::editor::{pinned::RELEASES, EDITOR_PORT};
use triple_c_web::{reconcile, reports};

use super::cloud::{self, Cloud};
use super::creation::Site;
use super::files::Tree;
use super::jobs::Worker;
use super::ports::{runs, talk, BASE};
use super::provider::Provider;
use super::terminals::Setup;
use super::{add_user, Client};

/// Runs `script` of `web/` with Node.js, for which `ann` has two secrets and may
/// create systems. It has to end well, and by itself.
pub async fn in_browser(site: &Site, script: &str, arguments: &[&str]) {
    in_browser_with(site, script, arguments, &[]).await;
}

/// The same, for which `more` is in the script's environment too.
async fn in_browser_with(site: &Site, script: &str, arguments: &[&str], more: &[(&str, String)]) {
    // Long enough for the page to show the steps, and no longer.
    site.proxmox.tasks_take(Duration::from_millis(150));
    // What an admin would enter for the Proxmox that is not real.
    let platform = ("PLATFORM", site.proxmox.platform("Second").to_string());
    let more = [&[platform], more].concat();
    let script = (script, arguments);
    in_browser_of(&site.setup, &site.admin, site.worker(), script, &more).await;
}

/// Does what is called `name` in `files.mjs`, on systems that have real folders and the real
/// program. The script has their root as `ROOT`, and does there what somebody in the system would.
pub async fn with_files(name: &str) {
    let look = Duration::from_millis(20);
    let site = Site::with(|_| {}, |timing| timing.look = look).await;
    let tree = Tree::whole();
    let root = tree.path("").display().to_string();
    site.setup.fake.tmux().tree = Some(tree);
    in_browser_with(&site, "e2e/page/files.mjs", &[name], &[("ROOT", root)]).await;
    site.finish().await;
}

/// The same with an AWS that is not real.
pub async fn in_browser_at_aws(cloud: &Cloud, script: &str, arguments: &[&str]) {
    cloud.ec2.changes_take(Duration::from_millis(400));
    let platform = ("PLATFORM", cloud::fields().to_string());
    let script = (script, arguments);
    in_browser_of(
        &cloud.setup,
        &cloud.admin,
        cloud.worker(),
        script,
        &[platform],
    )
    .await;
}

async fn in_browser_of(
    setup: &Setup,
    admin: &Client,
    worker: Worker,
    (script, arguments): (&str, &[&str]),
    more: &[(&str, String)],
) {
    let ann = setup.ann().await;
    for name in ["First", "Second"] {
        let value = json!({ "env": { "variable": name, "value": "x" } });
        let secret = json!({ "scope": "user", "name": name, "value": value });
        let reply = ann.send(Method::POST, "/api/secrets", Some(secret)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    let state = setup.state.clone();
    let looks = tokio::spawn(async move {
        loop {
            reconcile::once(&state).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let stopping = setup.state.stopping.clone();
    let reports = tokio::spawn(reports::run(setup.state.clone(), stopping));

    let again = setup.ann().await;
    // The script ends by itself in time, if it gets any of the processor. Some
    // desktops let programs called "node" run only when nothing else does.
    // The longest gives itself 400 s, and says what it waited for.
    let mut node = Command::new("timeout");
    node.args(["-k", "5", "450", "node"]);
    node.arg(format!("{}/../{script}", env!("CARGO_MANIFEST_DIR")))
        .args(arguments)
        .env("SERVICE_PORT", setup.address.port().to_string())
        .env("SESSION", ann.token.unwrap())
        .env("NEXT_SESSION", again.token.unwrap())
        .env("ADMIN_SESSION", admin.token.clone().unwrap())
        .envs(more.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null());
    let done = tokio::task::spawn_blocking(move || node.output()).await;
    let done = done.unwrap().expect("cannot start node");
    let said = [done.stdout, done.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    let is_late = matches!(done.status.code(), Some(124 | 137));
    assert!(!is_late, "{script} {arguments:?} had no end:\n{said}");
    assert!(done.status.success(), "{script} {arguments:?}:\n{said}");
    println!("{said}");

    looks.abort();
    reports.abort();
    worker.stop().await;
}

/// The ports on which programs of the script's own listen.
const PORTS: [u16; 3] = [3000, 3001, EDITOR_PORT];

/// Does what is called `name` in `ports.mjs`, on a service where ports have addresses, or not.
/// The browser calls all of them by their real names, over TLS. What asks a program on one of
/// [`PORTS`] is led to a socket of the script's, and another socket answers what is in the
/// database, and at `/editor` takes what the script for the editor prints from then on, and says
/// what that was asked to do. No agent listens while the script has a file `absent` beside them.
pub async fn at_ports(name: &str, has_ports: bool) {
    let provider = Provider::authentik().await;
    let mut settings = vec![
        ("TCW_OIDC_ISSUER", provider.issuer()),
        ("TCW_ALLOWED_GROUP", "staff"),
    ];
    if has_ports {
        settings.push(BASE);
    }
    let look = Duration::from_millis(20);
    let site = Site::with_settings(|_| {}, |timing| timing.look = look, &settings).await;
    let (pool, fake) = (site.pool().clone(), &site.setup.fake);
    // Whoever signs in at the provider is Ann.
    let subject = provider.behaviour().claims["sub"].clone();
    sqlx::query("UPDATE users SET issuer = $1, subject = $2, groups = '{staff}' WHERE id = $3")
        .bind(provider.issuer())
        .bind(subject.as_str().unwrap())
        .bind(site.setup.ann)
        .execute(&pool)
        .await
        .unwrap();
    let bob = add_user(&pool, "bob", false, &["staff"]).await;
    let bob = site.setup.client(bob).await;

    let sockets = tempfile::tempdir().unwrap();
    for port in PORTS {
        let path = sockets.path().join(port.to_string());
        let leads = talk(move |mut stream| {
            let path = path.clone();
            async move {
                // Without one it is a program that breaks off.
                if let Ok(mut script) = UnixStream::connect(path).await {
                    let _ = copy_bidirectional(&mut stream, &mut script).await;
                }
            }
        });
        runs(fake, port, leads);
    }
    fake.tmux().absent = Some(sockets.path().join("absent"));
    let database = UnixListener::bind(sockets.path().join("database")).unwrap();
    let of_editor = fake.clone();
    let editor = move |prints: String| async move {
        let mut tmux = of_editor.tmux();
        if !prints.is_empty() {
            tmux.editor.0 = prints;
        }
        Json(tmux.editor.2.clone())
    };
    let answers = Router::new().route("/editor", post(editor));
    let answers = answers.fallback(query).with_state(pool);
    let database = tokio::spawn(async move { axum::serve(database, answers).await });

    let names = ["tcw.example.com".into(), "*.example.com".into()];
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(names).unwrap();
    let certificate = certificate.self_signed(&key).unwrap();
    let more = [
        ("SOCKETS", sockets.path().to_str().unwrap().to_owned()),
        ("BOB_SESSION", bob.token.unwrap()),
        ("CERTIFICATE", certificate.pem()),
        ("KEY", key.serialize_pem()),
        ("EDITOR_COMMIT", RELEASES[0].commit.to_owned()),
    ];
    in_browser_with(&site, "e2e/page/ports.mjs", &[name], &more).await;
    database.abort();
    site.finish().await;
}

/// The rows of a `SELECT` as JSON. Of anything else, only that it was done.
async fn query(State(pool): State<PgPool>, sql: String) -> String {
    if !sql.starts_with("SELECT") {
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&pool)
            .await
            .unwrap();
        return "null".into();
    }
    let rows = format!("SELECT coalesce(json_agg(r), '[]')::text FROM ({sql}) r");
    let rows = sqlx::query_scalar(AssertSqlSafe(rows)).fetch_one(&pool);
    rows.await.unwrap()
}

/// Programs on the systems that wait for a sign-in to be finished.
pub fn programs(site: &Site) {
    let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Fake</title>\
                <p>Signed in &lt;img src=x onerror=alert(1)&gt;";
    site.setup.fake.listen(false, 8250, page);
    site.setup.fake.listen(false, 8300, "garbage\r\n\r\n");
    let refusal = "HTTP/1.1 400 Bad Request\r\n\r\nInvalid state parameter";
    site.setup.fake.listen(true, 41369, refusal);
}
