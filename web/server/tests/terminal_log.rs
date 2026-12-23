//! That nothing of a terminal is in the log, whatever is logged. In a test
//! binary of its own, which has the whole process's log to itself.

use axum::http::Method;
use serde_json::json;
use tracing_subscriber::util::SubscriberInitExt;
use triple_c_web::log::subscriber;
use uuid::Uuid;

mod common;

use common::log::Log;
use common::terminals::Setup;

#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_a_terminal_is_in_the_log() {
    let log = Log::default();
    let writer = log.clone();
    // As the service does, with everything asked for.
    subscriber(Some("trace"), move || writer.clone()).init();
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let body = json!({ "kind": "bash", "name": "s3cret-name" });

    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
    let terminal: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
    assert!(ann.get(&setup.path()).await.text().contains("s3cret-name"));
    let mut browser = setup.attached_as(&ann, terminal).await;
    browser.types("s3cret-typed").await;
    browser.shows("s3cret-typed").await;
    browser.says(json!({ "type": "s3cret-control" })).await;
    let path = format!("{}/{terminal}", setup.path());
    ann.send(Method::DELETE, &path, None).await;
    browser.closed().await;
    // What a broken system says is not repeated either.
    setup.fake.tmux().listing = Some("s3cret-listing\n".repeat(10_000));
    ann.get(&setup.path()).await;
    setup.fake.tmux().broken = Some("new-session");
    setup.fake.tmux().listing = None;
    let body = json!({ "kind": "bash", "name": "s3cret-other" });
    ann.send(Method::POST, &setup.path(), Some(body)).await;

    let text = log.take();
    assert!(text.contains("DEBUG") && text.contains("TRACE"));
    let token = ann.token.as_deref().unwrap();
    for secret in ["s3cret", "it is broken", token] {
        let line = text.lines().find(|line| line.contains(secret));
        assert_eq!(line, None);
    }
    setup.finish().await;
}
