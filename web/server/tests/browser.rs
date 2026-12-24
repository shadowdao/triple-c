//! The page in a real browser: the service and a Proxmox that is not real are
//! here, and what a person does is in `web/e2e/page`, whose `run.sh` fetches the
//! browser and starts this.

use std::process::{Command, Stdio};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use triple_c_web::reconcile;

mod common;

use common::creation::Site;

/// Does what is called `name` in `tests.mjs`, which has to end well.
async fn browse(name: &'static str) {
    let site = Site::with(|_| {}, |timing| timing.look = Duration::from_millis(20)).await;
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

    let again = site.setup.ann().await;
    let mut node = Command::new("node");
    node.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../e2e/page/tests.mjs"
    ))
    .arg(name)
    .env("SERVICE_PORT", site.setup.address.port().to_string())
    .env("SESSION", ann.token.unwrap())
    .env("NEXT_SESSION", again.token.unwrap())
    .stdin(Stdio::null());
    // It ends by itself after a minute at the most.
    let done = tokio::task::spawn_blocking(move || node.output()).await;
    let done = done.unwrap().expect("cannot start node");
    let said = [done.stdout, done.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(done.status.success(), "{name}:\n{said}");
    println!("{said}");

    looks.abort();
    worker.stop().await;
    site.finish().await;
}

macro_rules! in_a_browser {
    ($($name:ident)*) => {$(
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs a browser: run web/e2e/page/run.sh"]
        async fn $name() {
            browse(stringify!($name)).await;
        }
    )*};
}

in_a_browser! {
    a_system_from_its_creation_to_its_end
    a_deletion_needs_the_name_and_is_sent_once
    a_session_that_ends_takes_nothing_that_was_typed
    the_page_asks_no_more_than_it_has_to
    two_tabs_do_not_overwrite_each_other
    a_name_is_only_text
    what_was_typed_stays_until_somebody_gives_it_up
    a_lost_answer_is_not_taken_for_a_no
    a_system_that_is_shut_out_or_lost_gets_honest_advice
    a_page_that_is_old_or_incomplete_says_so
}
