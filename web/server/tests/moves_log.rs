//! That no line of the service's log holds the code or the pass of the desktop app. In a
//! test binary of its own, which has the whole process's log to itself.

use axum::http::StatusCode;
use tracing::Level;
use triple_c_web::routes::router;

mod common;

use common::enrol::add_system;
use common::log::Log;
use common::moves::{new_code, App};
use common::{add_user, Client};

#[tokio::test]
async fn the_log_holds_neither_code_nor_pass() {
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let client = Client::signed_in(&router, &pool, ann).await;
    let code = App::with(&router, &new_code(&client, system).await);
    let started = code.start().await.json();
    let pass = App::with(&router, started["pass"].as_str().unwrap());
    assert!(pass.is_let_in().await);
    assert_eq!(code.start().await.status, StatusCode::UNAUTHORIZED);
    sqlx::query("UPDATE moves SET placed = '{}', is_placing = true")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(pass.finish().await, StatusCode::NO_CONTENT);
    assert!(!pass.is_let_in().await);
    // A failure of the service's own is logged with its cause.
    sqlx::query("ALTER TABLE moves RENAME TO gone")
        .execute(&pool)
        .await
        .unwrap();
    for reply in [code.start().await, pass.show().await] {
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!reply.text().contains("moves"), "{}", reply.text());
    }

    let text = log.take();
    assert!(text.contains("INSERT INTO moves"), "nothing was logged");
    assert!(text.contains("internal error"), "no failure was logged");
    for secret in [&code.secret, &pass.secret] {
        assert!(!text.contains(&secret["tcwc_".len()..]), "{text}");
    }
    common::drop_test_db(pool).await;
}
