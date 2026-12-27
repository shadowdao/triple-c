//! What a person has chosen for the pages themselves.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::routes::router;

mod common;

use common::{add_user, state, Client};

const PATH: &str = "/api/me/preferences";

async fn choices(client: &Client) -> Value {
    let reply = client.get(PATH).await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.json()
}

#[tokio::test]
async fn without_a_choice_the_box_is_closed() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&router(state(pool.clone())), &pool, ann).await;
    assert_eq!(choices(&ann).await, json!({ "writing_box": false }));
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_choice_is_kept_for_the_person_and_nobody_else() {
    let pool = common::test_db().await;
    let router = router(state(pool.clone()));
    let (ann, bob) = (
        add_user(&pool, "ann", false, &[]).await,
        add_user(&pool, "bob", true, &[]).await,
    );
    let here = Client::signed_in(&router, &pool, ann).await;
    let there = Client::signed_in(&router, &pool, ann).await;
    let bob = Client::signed_in(&router, &pool, bob).await;

    for is_open in [true, true, false, true] {
        let choice = json!({ "writing_box": is_open });
        let reply = here.send(Method::PUT, PATH, Some(choice.clone())).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json(), choice);
        assert_eq!(choices(&there).await, choice);
        assert_eq!(choices(&bob).await, json!({ "writing_box": false }));
    }
    // What is left out stays.
    let reply = here.send(Method::PUT, PATH, Some(json!({}))).await;
    assert_eq!(reply.json(), json!({ "writing_box": true }));
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_field_that_is_not_known_is_refused() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&router(state(pool.clone())), &pool, ann).await;
    for body in [
        json!({ "writing_box": true, "other": 1 }),
        json!({ "writing_box": "yes" }),
        json!({ "writing_box": null }),
        json!("open"),
    ] {
        let reply = ann.send(Method::PUT, PATH, Some(body.clone())).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(choices(&ann).await, json!({ "writing_box": false }));
    common::drop_test_db(pool).await;
}
