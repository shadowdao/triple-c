//! That no line of the service's log, and nothing in the activity, holds anything of
//! a note, of a search or of a terminal's credential. In a test binary of its own,
//! which has the whole process's log to itself.

use axum::http::StatusCode;
use serde_json::json;
use tracing::Level;
use triple_c_web::routes::router;

mod common;

use common::add_user;
use common::log::Log;
use common::notes::{mcp, Agent};

#[tokio::test]
async fn the_log_holds_nothing_of_a_note() {
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;

    let remote = "https://user:marker@192.0.2.10/marker.git";
    let id = agent.write("marker title", "marker text").await;
    let of_project = json!({ "title": "marker", "text": "marker", "project": remote });
    agent.tool("write_note", of_project).await.done();
    agent.search("marker").await;
    let change = json!({ "id": id, "old": "marker", "new": "other marker" });
    agent.tool("change_note", change).await.done();
    let conflict = json!({ "id": id, "version": 1, "text": "marker" });
    agent.tool("write_note", conflict).await.refused();
    let taken = json!({ "title": "marker title", "text": "marker 2" });
    agent.tool("write_note", taken).await.refused();
    let hidden = json!({ "title": "marker\u{200b}", "text": "marker" });
    agent.tool("write_note", hidden).await.refused();
    agent.call("marker", json!({ "marker": "marker" })).await;
    agent.ask("marker", json!({})).await;
    agent.send("{ marker").await;
    let wrong = format!("Bearer tcwm_marker{:0>37}", "");
    common::send(&router, mcp(&wrong, "marker")).await;

    // The database cannot do it, and says why.
    sqlx::query("ALTER TABLE notes ADD CONSTRAINT no_more CHECK (length(text) < 0) NOT VALID")
        .execute(&pool)
        .await
        .unwrap();
    let new = json!({ "title": "marker new", "text": "marker" });
    let reply = agent.call("write_note", new).await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!reply.text().contains("marker"));
    sqlx::query("DROP TABLE note_versions, notes")
        .execute(&pool)
        .await
        .unwrap();
    let reply = agent
        .call("search_notes", json!({ "words": "marker" }))
        .await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);

    let text = log.take();
    assert!(text.contains("INSERT INTO notes"), "nothing was logged");
    assert!(text.contains("internal error"), "no failure was logged");
    assert!(!text.contains("marker"), "{text}");
    assert!(!text.contains(&agent.credential["tcwm_".len()..]), "{text}");
    let activity: Vec<String> = sqlx::query_scalar("SELECT a::text FROM activity a")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(!activity.concat().contains("marker"));
    common::drop_test_db(pool).await;
}
