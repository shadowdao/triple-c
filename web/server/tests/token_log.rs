//! That no line of the service's log holds an API token. In a test binary of its
//! own, which has the whole process's log to itself.

use axum::http::{Method, StatusCode};
use serde_json::json;
use tracing::Level;
use triple_c_web::routes::router;

mod common;

use common::log::Log;
use common::{add_user, Client};

#[tokio::test]
async fn the_log_holds_no_token() {
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let root = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, root).await;
    let areas = json!([{ "area": "teams", "change": true }]);
    let body = json!({ "name": "terraform", "areas": areas, "days": 1 });
    let made = admin.send(Method::POST, "/api/tokens", Some(body)).await;
    assert_eq!(made.status, StatusCode::CREATED);
    let token = made.json()["token"].as_str().unwrap().to_owned();
    let mut program = Client::anonymous(&router);
    program.api_token = Some(token.clone());

    let team = json!({ "name": "Dev", "oidc_group": "dev" });
    let reply = program.send(Method::POST, "/api/teams", Some(team)).await;
    assert_eq!(reply.status, StatusCode::CREATED);
    let refused = program.get("/api/users").await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    // A failure of the service's own is logged with its cause.
    sqlx::query("UPDATE api_tokens SET areas = '[\"nonsense\"]'")
        .execute(&pool)
        .await
        .unwrap();
    let reply = program.get("/api/teams").await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::query("DELETE FROM api_tokens")
        .execute(&pool)
        .await
        .unwrap();
    let refused = program.get("/api/teams").await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);

    let text = log.take();
    assert!(
        text.contains("INSERT INTO api_tokens"),
        "nothing was logged"
    );
    assert!(
        text.contains("internal error"),
        "the failure was not logged"
    );
    assert!(!text.contains(&token["tcwt_".len()..]), "{text}");
    common::drop_test_db(pool).await;
}
