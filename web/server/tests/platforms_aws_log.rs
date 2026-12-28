//! That no key and no address of AWS gets out of the service, also not into its log: a binary
//! with one test, since the log belongs to the process.

use std::sync::Arc;

use axum::http::Method;
use serde_json::{json, Value};
use tracing::Level;
use triple_c_web::platforms;
use triple_c_web::routes::router;
use uuid::Uuid;

mod common;

use common::aws::{Aws, ID, SECRET};
use common::ec2::{FakeEc2, ACCOUNT, GROUP, IMAGE, LONG, REGION, SUBNET};
use common::log::Log;
use common::{add_user, Client};

#[tokio::test]
async fn the_key_is_in_no_answer_no_log_and_not_in_the_database() {
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let mut state = common::state(pool.clone());
    state.installation = platforms::installation(&pool).await.unwrap();
    let aws = Aws::start_as(&[REGION], &["sts"]).await;
    let ec2 = FakeEc2::start().await;
    ec2.set_installation(state.installation);
    ec2.knows_role(&aws, ACCOUNT);
    state.sts = Arc::new(aws.sts(LONG));
    state.ec2_elsewhere = Some(ec2.elsewhere(LONG));
    let router = router(state);
    let admin = add_user(&pool, "root", true, &[]).await;
    let admin = Client::signed_in(&router, &pool, admin).await;
    let key = format!("{ID}:{SECRET}");
    let fields = json!({
        "kind": "aws",
        "name": "Cloud",
        "region": REGION,
        "key": key,
        "image_id": IMAGE,
        "subnets": [SUBNET],
        "security_group": GROUP,
        "image": "image:1",
        "connect_url": "wss://192.0.2.10/connect",
        "max_data_gib": null,
    });
    let send = async |method: Method, path: &str, body: Option<Value>| {
        let reply = admin.send(method, path, body).await;
        assert!(reply.status.is_success(), "{path}: {}", reply.text());
        reply.text().to_owned()
    };

    let created = send(Method::POST, "/api/platforms", Some(fields.clone())).await;
    let id: Value = serde_json::from_str(&created).unwrap();
    let id: Uuid = id["id"].as_str().unwrap().parse().unwrap();
    let (one, check) = (
        format!("/api/platforms/{id}"),
        format!("/api/platforms/{id}/check"),
    );
    let mut texts = vec![created, send(Method::POST, &check, None).await];
    let asked = json!({ "region": REGION, "key": key });
    texts.push(send(Method::POST, "/api/platforms/aws/offers", Some(asked)).await);
    // AWS names in its refusals whoever asked.
    ec2.set_policy(json!({ "Version": "2012-10-17", "Statement": [] }));
    let refused = send(Method::POST, &check, None).await;
    assert!(refused.contains("public address"), "{refused}");
    texts.push(refused);
    aws.unlearn(ID);
    texts.push(send(Method::POST, &check, None).await);
    texts.push(send(Method::PUT, &one, Some(fields)).await);
    texts.push(send(Method::GET, "/api/platforms", None).await);
    let platform = platforms::find(&pool, id).await.unwrap();
    texts.push(format!("{platform:?}"));
    for table in ["platforms", "activity"] {
        let rows = sqlx::AssertSqlSafe(format!("SELECT to_jsonb({table})::text FROM {table}"));
        let rows: Vec<String> = sqlx::query_scalar(rows).fetch_all(&pool).await.unwrap();
        texts.push(rows.concat());
    }
    let detail = "SELECT detail FROM activity WHERE action = 'update_platform'";
    let changed: Value = sqlx::query_scalar(detail).fetch_one(&pool).await.unwrap();
    assert_eq!(changed["key_changed"], true);

    let said = log.take();
    assert!(
        said.contains("AWS did not say whose credentials are"),
        "{said}"
    );
    // This service's own lines: a TRACE of the libraries has the addresses that they call.
    let ours = said.lines().filter(|line| line.contains(" triple_c_web"));
    let ours: String = ours.collect();
    assert!(!ours.contains("127.0.0.1"), "{ours}");
    texts.push(said);
    for text in texts {
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains(ID), "{text}");
    }
    common::drop_test_db(pool).await;
}
