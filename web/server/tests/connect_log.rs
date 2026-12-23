//! What the log says about machines that were refused. In a test binary of its
//! own, which has the whole process's log to itself.

use std::time::Duration;

use axum::http::StatusCode;
use tracing::Level;
use triple_c_web::routes::{report_refused_connections, router};

mod common;

use common::enrol::{
    add_system, connect, new_credential, new_token, with_credential, with_token, ADMITTED,
};
use common::log::Log;
use common::{add_user, Client};

#[tokio::test]
async fn refused_connections_are_counted_and_a_reused_token_is_a_warning() {
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let state = common::state(pool.clone());
    let refused = state.refused_connections.clone();
    let router = router(state);
    let owner = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, owner, "box").await;
    let token = new_token(&pool, system).await;
    let secrets = [token.clone(), new_credential(), new_credential()];
    let at = |level: &str, text: &str| {
        let lines = text.lines().filter(|line| line.contains(level));
        let own = lines.filter(|line| line.contains("triple_c_web"));
        own.map(str::to_owned).collect::<Vec<_>>()
    };

    let reply = connect(&router, "192.0.2.7", &with_token(&token, &secrets[1])).await;
    assert_eq!(reply.status, ADMITTED);
    for _ in 0..4 {
        let reply = connect(&router, "192.0.2.7", &with_credential(&secrets[2])).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    }
    let reply = Client::anonymous(&router).get("/connect").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let mut all = log.take();
    assert_eq!(at(" INFO ", &all), [""; 0]);
    assert_eq!(at(" WARN ", &all), [""; 0]);

    let reply = connect(&router, "192.0.2.7", &with_token(&token, &secrets[2])).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    let text = log.take();
    let warnings = at(" WARN ", &text);
    assert_eq!(warnings.len(), 1, "{text}");
    assert!(warnings[0].contains(&system.0.to_string()), "{text}");
    all += &text;

    // Several periods: only the first has something to say.
    let reports = report_refused_connections(refused, Duration::from_millis(20));
    let _ = tokio::time::timeout(Duration::from_millis(200), reports).await;
    let text = log.take();
    let reports = at(" INFO ", &text);
    assert_eq!(reports.len(), 1, "{text}");
    assert!(reports[0].ends_with(" seconds: 6"), "{text}");
    all += &text;
    for secret in &secrets {
        assert!(!all.contains(secret), "{all}");
    }

    common::drop_test_db(pool).await;
}
