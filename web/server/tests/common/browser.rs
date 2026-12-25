//! The page in a real browser, driven by a script in Node.js.

use std::process::{Command, Stdio};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::{reconcile, reports};

use super::creation::Site;

/// Runs `script` of `web/` with Node.js, for which `ann` has two secrets and may
/// create systems. It has to end well, and by itself.
pub async fn in_browser(site: &Site, script: &str, arguments: &[&str]) {
    // Long enough for the page to show the steps, and no longer.
    site.proxmox.tasks_take(Duration::from_millis(150));
    let ann = site.setup.ann().await;
    for name in ["First", "Second"] {
        let value = json!({ "env": { "variable": name, "value": "x" } });
        let secret = json!({ "scope": "user", "name": name, "value": value });
        let reply = ann.send(Method::POST, "/api/secrets", Some(secret)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    }
    let state = site.state().clone();
    let looks = tokio::spawn(async move {
        loop {
            reconcile::once(&state).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let worker = site.worker();
    let stopping = site.state().stopping.clone();
    let reports = tokio::spawn(reports::run(site.state().clone(), stopping));

    let again = site.setup.ann().await;
    // The script ends by itself in time, if it gets any of the processor. Some
    // desktops let programs called "node" run only when nothing else does.
    let mut node = Command::new("timeout");
    node.args(["-k", "5", "300", "node"]);
    node.arg(format!("{}/../{script}", env!("CARGO_MANIFEST_DIR")))
        .args(arguments)
        .env("SERVICE_PORT", site.setup.address.port().to_string())
        .env("SESSION", ann.token.unwrap())
        .env("NEXT_SESSION", again.token.unwrap())
        .env("ADMIN_SESSION", site.admin.token.clone().unwrap())
        // What an admin would enter for the Proxmox that is not real.
        .env("PLATFORM", site.proxmox.platform("Second").to_string())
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

/// Programs on the systems that wait for a sign-in to be finished.
pub fn programs(site: &Site) {
    let page = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Fake</title>\
                <p>Signed in &lt;img src=x onerror=alert(1)&gt;";
    site.setup.fake.listen(false, 8250, page);
    site.setup.fake.listen(false, 8300, "garbage\r\n\r\n");
    let refusal = "HTTP/1.1 400 Bad Request\r\n\r\nInvalid state parameter";
    site.setup.fake.listen(true, 41369, refusal);
}
