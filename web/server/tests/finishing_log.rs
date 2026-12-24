//! That nothing of a sign-in on a system is in the log, whatever is logged. In
//! a test binary of its own, which has the whole process's log to itself.

use axum::http::Method;
use serde_json::json;
use tracing_subscriber::util::SubscriberInitExt;
use triple_c_web::log::subscriber;

mod common;

use common::log::Log;
use common::terminals::Setup;

#[tokio::test(flavor = "multi_thread")]
async fn neither_the_address_nor_the_answer_is_in_the_log_or_the_database() {
    let log = Log::default();
    let writer = log.clone();
    // As the service does, with everything asked for.
    subscriber(Some("trace"), move || writer.clone()).init();
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let path = format!("/api/systems/{}/sign-in", setup.system.0);
    let finish = async |address: &str| {
        let body = json!({ "address": address });
        ann.send(Method::POST, &path, Some(body)).await
    };
    let address = "http://localhost:8250/s3cret?code=s3cret";
    for is_v6 in [false, true] {
        setup.fake.tmux().programs.clear();
        for answer in [
            "HTTP/1.1 200 OK\r\nX: s3cret\r\n\r\ns3cret",
            "HTTP/1.1 302 x\r\nLocation: http://s3cret.example/\r\n\r\n",
            "HTTP/1.1 s3cret\r\n\r\n",
        ] {
            setup.fake.listen(is_v6, 8250, answer);
            finish(address).await;
        }
    }
    setup.fake.tmux().programs.clear();
    finish(address).await;
    for address in ["http://localhost:1/s3cret", "http://s3cret/", "s3cret"] {
        finish(address).await;
    }
    assert_eq!(setup.fake.tmux().called.len(), 6);
    let body = json!({ "s3cret": address });
    ann.send(Method::POST, &path, Some(body)).await;
    let kept: Vec<String> = sqlx::query_scalar("SELECT activity::text FROM activity")
        .fetch_all(&setup.pool)
        .await
        .unwrap();
    // And one that the machine connected.
    assert_eq!(kept.len(), 8 + 1);
    assert!(!kept.concat().contains("s3cret"), "{kept:?}");
    // What was done and could not be recorded is told by its system.
    sqlx::query("ALTER TABLE activity ADD CHECK (action <> 'send_sign_in_address') NOT VALID")
        .execute(&setup.pool)
        .await
        .unwrap();
    setup
        .fake
        .listen(false, 8250, "HTTP/1.1 200 OK\r\n\r\ns3cret");
    let reply = finish(address).await;
    assert_eq!(reply.status, 500);

    let text = log.take();
    let system = setup.system.0;
    let expected = format!("an address sent to system {system} is not recorded");
    let line = text.lines().find(|line| line.contains(&expected));
    assert!(line.is_some_and(|line| line.contains("ERROR")));
    assert!(text.contains("DEBUG") && text.contains("TRACE"));
    let line = text.lines().find(|line| line.contains("s3cret"));
    assert_eq!(line, None);
    setup.finish().await;
}
