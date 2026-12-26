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
    // Nor is a message, whatever becomes of it.
    let agent = Uuid::new_v4();
    let is_idle = json!({ "status": "idle" });
    setup.fake.add_agent(agent, "s3cret-name", is_idle);
    let path = format!("{}/{agent}/message", setup.path());
    let body = json!({ "text": "s3cret-message", "send": true });
    for answer in [
        "sent\n",
        "left\n",
        "draft\n",
        "unknown\n",
        "s3cret-answer\n",
    ] {
        setup.fake.tmux().message = Some((answer.into(), 0));
        ann.send(Method::POST, &path, Some(body.clone())).await;
    }
    let body = json!({ "text": "s3cret-message", "send": "s3cret" });
    ann.send(Method::POST, &path, Some(body)).await;
    // What a broken system says is not repeated either.
    setup.fake.tmux().listing = Some("s3cret-listing\n".repeat(10_000));
    ann.get(&setup.path()).await;
    setup.fake.tmux().broken = Some("new-session");
    setup.fake.tmux().listing = None;
    let body = json!({ "kind": "bash", "name": "s3cret-other" });
    ann.send(Method::POST, &setup.path(), Some(body)).await;

    setup.fake.tmux().broken = None;
    // What was done and could not be recorded is told by its id.
    let left = Uuid::new_v4();
    setup.fake.add(left);
    sqlx::query("ALTER TABLE activity ADD CHECK (action NOT LIKE '%_terminal') NOT VALID")
        .execute(&setup.pool)
        .await
        .unwrap();
    let body = json!({ "kind": "bash", "name": "s3cret-third" });
    ann.send(Method::POST, &setup.path(), Some(body)).await;
    let path = format!("{}/{left}", setup.path());
    ann.send(Method::DELETE, &path, None).await;
    let commands = setup.fake.tmux().commands.clone();
    let made = |(_, command): &&(_, Vec<String>)| command.iter().any(|w| w == "new-session");
    let made = &commands.iter().rfind(made).unwrap().1[2];
    let made = made.strip_prefix("triple-c-").unwrap();

    let text = log.take();
    for (what, id) in [("creation", made), ("end", &left.to_string())] {
        let expected = format!("the {what} of terminal {id} is not recorded");
        let line = text.lines().find(|line| line.contains(&expected));
        assert!(line.is_some_and(|line| line.contains("ERROR")), "{what}");
    }
    assert!(text.contains("a message was not sent to a terminal: Left"));
    assert!(text.contains("DEBUG") && text.contains("TRACE"));
    let token = ann.token.as_deref().unwrap();
    for secret in ["s3cret", "it is broken", token] {
        let line = text.lines().find(|line| line.contains(secret));
        assert_eq!(line, None);
    }
    setup.finish().await;
}
