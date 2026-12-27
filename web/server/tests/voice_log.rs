//! What was said is nowhere but in the answer. In a test binary of its own with one test:
//! the log belongs to the whole process.

use axum::http::{Method, StatusCode};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use tracing::Level;
use triple_c_web::routes::router;

mod common;

use common::log::Log;
use common::stt::{Act, Stt};
use common::{add_user, send, Client};

const WORD: &str = "Zaunkoenig";
/// What the recording has in it, over and over.
const SOUND: &[u8] = b"Mauersegler-Rufe";

#[tokio::test]
async fn what_was_said_is_nowhere() {
    // Nobody's: a proxy from the environment would get each recording, and no text would
    // come back below.
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY"] {
        std::env::set_var(name, "http://127.0.0.1:1");
    }
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let stt = Stt::start().await;
    let state = common::state_with(pool.clone(), &[("TCW_DICTATION_URL", &stt.url)]);
    sqlx::query("UPDATE voice_rules SET dictation = true")
        .execute(&pool)
        .await
        .unwrap();
    let router = router(state);
    let ann = add_user(&pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&router, &pool, ann).await;
    let sound = SOUND.repeat(4000);
    let answer = |status, text: &str| Act::Answer(status, String::new(), text.into());
    for (act, has_text) in [
        (Act::Say(WORD.into()), true),
        (answer(500, WORD), false),
        (answer(200, WORD), false),
        (answer(200, &json!({ "text": [WORD] }).to_string()), false),
        (Act::CloseAfter(40_000), false),
    ] {
        stt.act(act);
        let request = ann.request(Method::POST, "/api/voice/transcriptions");
        let reply = send(&router, request.body(sound.clone().into()).unwrap()).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.text().contains(WORD), has_text, "{}", reply.text());
        assert_eq!(reply.text().contains("trouble"), !has_text);
    }

    let log = log.take();
    // It does say that something went wrong, and there is much else.
    // Once in a minute is enough.
    let said = log.matches("a recording was not written down").count();
    assert_eq!(said, 1, "{log}");
    assert!(log.contains("TRACE"));
    let sound = std::str::from_utf8(&SOUND[..8]).unwrap();
    let samples = format!("{:?}", &SOUND[..4]);
    let samples = samples.trim_matches(['[', ']']);
    let encoded = STANDARD.encode(&SOUND[..9]);
    for secret in [WORD, sound, samples, &encoded] {
        let line = log.lines().find(|line| line.contains(secret));
        assert_eq!(line, None, "{secret}");
    }
    // Nor is anything of it in the database.
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables
         WHERE table_schema = current_schema()",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(tables.len() > 10);
    for table in tables {
        let rows = format!("SELECT count(*) FROM {table} t WHERE t::text ~ $1");
        let found: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(rows))
            .bind(format!("{WORD}|{sound}"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(found, 0, "{table}");
    }
    let logged: i64 = sqlx::query_scalar("SELECT count(*) FROM activity")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(logged, 0);
    common::drop_test_db(pool).await;
}
