use std::process::Command;

use base64::{engine::general_purpose::STANDARD, Engine};
use sqlx::PgPool;
use triple_c_web::crypto::{check_key, Sealer};

mod common;

const MISMATCH: &str = "TCW_MASTER_KEY does not match this database";

async fn stored_check(pool: &PgPool) -> Option<Vec<u8>> {
    sqlx::query_scalar("SELECT sealed FROM key_check")
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn refusal(pool: &PgPool, sealer: &Sealer) -> String {
    let error = check_key(pool, sealer)
        .await
        .expect_err("the key should be refused");
    format!("{error:#}")
}

#[tokio::test]
async fn check_key_accepts_the_same_key_and_refuses_another() {
    let pool = common::test_db().await;
    let sealer = Sealer::new(&[7; 32]);

    check_key(&pool, &sealer).await.unwrap();
    let first = stored_check(&pool).await.expect("a key check");
    check_key(&pool, &sealer).await.unwrap();
    let error = refusal(&pool, &Sealer::new(&[8; 32])).await;

    assert!(error.contains(MISMATCH), "{error}");
    assert_eq!(stored_check(&pool).await, Some(first));

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn check_key_never_overwrites_an_existing_row() {
    let pool = common::test_db().await;
    let sealer = Sealer::new(&[7; 32]);

    for (stored, message) in [
        (&b""[..], MISMATCH),
        (b"\x01damaged", MISMATCH),
        (b"\x02from a newer service", "unknown version"),
    ] {
        sqlx::query(
            "INSERT INTO key_check (id, sealed) VALUES (1, $1)
             ON CONFLICT (id) DO UPDATE SET sealed = $1",
        )
        .bind(stored)
        .execute(&pool)
        .await
        .unwrap();

        let error = refusal(&pool, &sealer).await;

        assert!(error.contains(message), "{error}");
        assert_eq!(stored_check(&pool).await.as_deref(), Some(stored));
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn check_key_refuses_secrets_without_a_key_check() {
    let pool = common::test_db().await;
    sqlx::query(
        "INSERT INTO secrets (id, scope, kind, name, sealed)
         VALUES (gen_random_uuid(), 'global', 'env', 'token', '\\x01')",
    )
    .execute(&pool)
    .await
    .unwrap();

    let error = refusal(&pool, &Sealer::new(&[7; 32])).await;

    for part in [
        "the database has secrets but no key check",
        "TCW_MASTER_KEY cannot be verified",
        "restore the key_check row from a backup",
    ] {
        assert!(error.contains(part), "{error}");
    }
    assert_eq!(stored_check(&pool).await, None);

    common::drop_test_db(pool).await;
}

/// Without keys there is nothing that another master key could not open.
#[tokio::test]
async fn check_key_refuses_keys_of_backends_without_a_key_check() {
    let pool = common::test_db().await;
    sqlx::query(
        "INSERT INTO backends (id, scope, kind, name, address, model)
         VALUES (gen_random_uuid(), 'global', 'ollama', 'one', 'http://127.0.0.1:1', 'm')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let sealer = Sealer::new(&[7; 32]);
    check_key(&pool, &sealer).await.unwrap();
    for query in [
        "DELETE FROM key_check",
        "UPDATE backends SET sealed = '\\x01'",
    ] {
        sqlx::query(query).execute(&pool).await.unwrap();
    }

    let error = refusal(&pool, &sealer).await;

    assert!(
        error.contains("TCW_MASTER_KEY cannot be verified"),
        "{error}"
    );
    assert_eq!(stored_check(&pool).await, None);
    common::drop_test_db(pool).await;
}

/// One with a role has no key either.
#[tokio::test]
async fn check_key_refuses_keys_of_voice_services_without_a_key_check() {
    let pool = common::test_db().await;
    sqlx::query(
        "INSERT INTO voice_services (id, kind, name, region, model, no_logging, role_arn, told)
         VALUES (gen_random_uuid(), 'polly', 'one', 'us-west-2', 'neural', false, 'role',
             gen_random_uuid())",
    )
    .execute(&pool)
    .await
    .unwrap();
    let sealer = Sealer::new(&[7; 32]);
    check_key(&pool, &sealer).await.unwrap();
    for query in [
        "DELETE FROM key_check",
        "UPDATE voice_services SET sealed = '\\x01'",
    ] {
        sqlx::query(query).execute(&pool).await.unwrap();
    }
    let error = refusal(&pool, &sealer).await;
    assert!(
        error.contains("TCW_MASTER_KEY cannot be verified"),
        "{error}"
    );
    common::drop_test_db(pool).await;
}

/// The service's port is taken, so a check made only after listening, or not
/// made at all, shows up as a failure to listen instead of serving forever.
#[tokio::test]
async fn the_service_refuses_another_key_before_listening() {
    let pool = common::test_db().await;
    check_key(&pool, &Sealer::new(&[7; 32])).await.unwrap();
    let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut url = url::Url::parse(&common::database_url()).unwrap();
    url.query_pairs_mut()
        .append_pair("options[search_path]", &schema);
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other_key = STANDARD.encode([8u8; 32]);

    let output = Command::new(env!("CARGO_BIN_EXE_triple-c-web"))
        .env_clear()
        .env("TCW_PUBLIC_URL", "https://tcw.example.com")
        .env("TCW_LISTEN", taken.local_addr().unwrap().to_string())
        .env("TCW_DATABASE_URL", url.as_str())
        .env("TCW_OIDC_ISSUER", "https://id.example.com")
        .env("TCW_OIDC_CLIENT_ID", "triple-c")
        .env("TCW_OIDC_CLIENT_SECRET", "unused")
        .env("TCW_MASTER_KEY", &other_key)
        .env("TCW_ADMIN_GROUP", "admins")
        .output()
        .expect("cannot run the service");

    let log = [output.stdout, output.stderr].concat();
    let log = String::from_utf8_lossy(&log);
    assert!(!output.status.success(), "{log}");
    assert!(log.contains(MISMATCH), "{log}");
    assert!(!log.contains(&other_key), "{log}");

    common::drop_test_db(pool).await;
}
