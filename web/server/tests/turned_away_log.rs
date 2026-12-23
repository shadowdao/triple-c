//! What the log says about callbacks that anyone can make up. In a test binary
//! of its own, which has the whole process's log to itself.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use sqlx::postgres::PgPoolOptions;
use tracing::Level;
use triple_c_web::routes::{report_turned_away, router, SignInLimit};

mod common;

use common::log::Log;
use common::Client;

#[tokio::test]
async fn refused_callbacks_are_counted_rather_than_logged() {
    let log = Log::capture(Level::DEBUG);
    // Not reached: without a state there is nothing to look up.
    let pool = PgPoolOptions::new()
        .connect_lazy("postgres://unused@127.0.0.1/unused")
        .unwrap();
    let mut state = common::state(pool);
    state.sign_in_limit = Arc::new(SignInLimit::new(0, 5, 16));
    let turned_away = state.turned_away.clone();
    let client = Client::anonymous(&router(state));
    for _ in 0..5 {
        let reply = client.get("/auth/callback").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    let reply = client.get("/auth/callback").await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);

    let text = log.take();
    let at = |level: &str, text: &str| {
        let lines = text.lines().filter(|line| line.contains(level));
        lines.filter(|line| line.contains("sign-in")).count()
    };
    assert_eq!(at("DEBUG", &text), 6, "{text}");
    assert_eq!(at("INFO", &text) + at("WARN", &text), 0, "{text}");

    // Several periods: only the first has something to say.
    let reports = report_turned_away(turned_away, Duration::from_millis(20));
    let _ = tokio::time::timeout(Duration::from_millis(200), reports).await;
    let text = log.take();
    assert_eq!(at("INFO", &text), 1, "{text}");
    assert!(text.trim_end().ends_with(" seconds: 5"), "{text}");
}
