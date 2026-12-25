//! That no line of the service's log holds a secret's value. In a test binary
//! of its own, which has the whole process's log to itself.

use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use serde_json::json;
use tracing::Level;
use triple_c_web::error::ApiError;
use triple_c_web::routes::router;
use triple_c_web::secrets::{SecretStore, SecretValue};
use uuid::Uuid;

mod common;

use common::log::Log;
use common::{add_user, Client};

const MARKER: &str = "marker-5c0e";

#[tokio::test]
async fn the_log_holds_no_value() {
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let state = common::state(pool.clone());
    let router = router(state.clone());
    let user = add_user(&pool, "ann", false, &[]).await;
    let client = Client::signed_in(&router, &pool, user).await;
    let value = json!({ "env": { "variable": "NAME", "value": MARKER } });
    let mut ids: Vec<Uuid> = Vec::new();
    for name in ["first", "second"] {
        let body = json!({ "scope": "user", "name": name, "value": value });
        let reply = client.send(Method::POST, "/api/secrets", Some(body)).await;
        assert_eq!(reply.status, StatusCode::CREATED);
        ids.push(reply.json()["id"].as_str().unwrap().parse().unwrap());
    }
    let [first, second] = ids[..] else {
        unreachable!()
    };
    let path = format!("/api/secrets/{first}");
    for (body, status) in [
        (
            json!({ "name": "first", "value": value }),
            StatusCode::NO_CONTENT,
        ),
        // Refused by the database, and before it.
        (
            json!({ "name": "second", "value": value }),
            StatusCode::CONFLICT,
        ),
        (
            json!({ "name": "", "value": value }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "nam": "", "value": value }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let reply = client.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, status);
    }
    // Also one that people see is in no line, and not when several come at once.
    let several = |visible, more| {
        let one = json!({ "variable": format!("SEVERAL_{visible}"), "value": MARKER });
        json!({ "scope": "user", "visible": visible, "variables": [one, more] })
    };
    let another = json!({ "variable": "ANOTHER", "value": MARKER });
    for (body, status) in [
        (several(true, another.clone()), StatusCode::CREATED),
        (several(false, another), StatusCode::CONFLICT),
        (
            several(false, json!({ "variable": MARKER })),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let path = "/api/secrets/several";
        let reply = client.send(Method::POST, path, Some(body)).await;
        assert_eq!(reply.status, status, "{}", reply.text());
    }
    let listed = client.get("/api/secrets").await;
    assert_eq!(
        listed.text().matches(MARKER).count(),
        2,
        "{}",
        listed.text()
    );
    let stored = state.secrets.get(first).await.unwrap();
    assert!(matches!(&stored, SecretValue::Env { value, .. } if value.as_str() == MARKER));
    tracing::info!("{stored:?}");
    let text = log.take();
    assert!(text.contains("INSERT INTO secrets"), "nothing was logged");
    assert!(!text.contains(MARKER), "{text}");

    // Another row's value, one that is not sealed, and one of another form.
    let sealer = triple_c_web::crypto::Sealer::new(&[7; 32]);
    let other_form = format!(r#"{{"env": "{MARKER}"}}"#);
    let sealed_second: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM secrets WHERE id = $1")
        .bind(second)
        .fetch_one(&pool)
        .await
        .unwrap();
    for damaged in [
        sealed_second,
        format!("\u{1}{MARKER}{MARKER}{MARKER}").into_bytes(),
        MARKER.into(),
        sealer.seal(&format!("secret:{first}"), other_form.as_bytes()),
    ] {
        sqlx::query("UPDATE secrets SET sealed = $2 WHERE id = $1")
            .bind(first)
            .bind(damaged)
            .execute(&pool)
            .await
            .unwrap();
        let error = state.secrets.get(first).await.unwrap_err();
        let debug = format!("{error:?}");
        let response = ApiError::from(error).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let text = log.take();
        let logged = text.lines().find(|l| l.contains("internal error")).unwrap();
        assert!(logged.contains(&first.to_string()), "{logged}");
        for hidden in [MARKER, "NAME", "first", "ann@", &second.to_string()] {
            assert!(!logged.contains(hidden), "{logged}");
            assert!(!debug.contains(hidden), "{debug}");
        }
        assert!(!text.contains(MARKER), "{text}");
    }

    common::drop_test_db(pool).await;
}
