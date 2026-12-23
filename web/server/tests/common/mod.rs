//! Shared by the integration tests.

// Each test binary compiles its own copy and uses only some of it.
#![allow(dead_code)]

use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

const URL_VARIABLE: &str = "TCW_TEST_DATABASE_URL";

pub fn database_url() -> String {
    std::env::var(URL_VARIABLE)
        .ok()
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| {
            panic!("{URL_VARIABLE} is not set: database tests need a PostgreSQL server")
        })
}

/// A migrated pool on a schema of its own, so tests can run in parallel. Pass
/// it to [`drop_test_db`] at the end; a failed test leaves its schema behind
/// to be looked at.
pub async fn test_db() -> PgPool {
    let base = database_url();
    let schema = format!("tcw_test_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&base)
        .await
        .expect("cannot connect to the test database");
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&mut admin)
        .await
        .expect("cannot create the test schema");
    admin.close().await.expect("cannot close the connection");

    let mut url = url::Url::parse(&base).expect("the test database URL is not a URL");
    url.query_pairs_mut()
        .append_pair("options[search_path]", &schema);
    triple_c_web::db::connect(url.as_str())
        .await
        .expect("cannot migrate the test schema")
}

/// Removes the schema [`test_db`] made and closes its pool.
pub async fn drop_test_db(pool: PgPool) {
    let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
        .fetch_one(&pool)
        .await
        .expect("cannot read the schema name");
    assert!(schema.starts_with("tcw_test_"), "not a test schema");
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await
        .expect("cannot drop the test schema");
    pool.close().await;
}
