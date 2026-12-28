//! What this server's own voice reads, and the secret of its container, are nowhere but on
//! their way. In a test binary of its own with one test: the log belongs to the whole process.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use tracing::Level;
use triple_c_web::readings::What;
use triple_c_web::voice::own;
use triple_c_web::voice::speak::{Clients, SpeakTiming};
use triple_c_web::voice::ServiceVoice;

mod common;

use common::log::Log;
use common::tts::{Tts, TOKEN};
use common::{add_user, Client};

const WORD: &str = "Zaunkoenig";

#[tokio::test]
async fn what_the_own_voice_reads_is_nowhere() {
    // Nobody's: a proxy from the environment would be told all of it, and nothing would be
    // spoken below.
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY"] {
        std::env::set_var(name, "http://127.0.0.1:1");
    }
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let tts = Tts::start().await;
    let mut state = common::state(pool.clone());
    let sts = common::aws::to_nobody().into();
    let clients = Clients::new(SpeakTiming::default(), sts, None).unwrap();
    state.voices = Arc::new(clients.with_own(Some(tts.own(Some(TOKEN)))));
    let router = triple_c_web::routes::router(state.clone());
    let ann = add_user(&pool, "ann", true, &[]).await;
    let page = Client::signed_in(&router, &pool, ann).await;
    let rule = json!({ "dictation": true, "own_voice": true });
    let path = "/api/admin/voice/everybody";
    page.send(Method::PUT, path, Some(rule)).await;
    let speak = json!({ "speak": { "voice": null, "states": ["done"], "on_device": false } });
    page.send(Method::PUT, "/api/me/voice", Some(speak)).await;

    let voice = ServiceVoice {
        service: own::ID,
        voice: own::VOICE.into(),
    };
    let another = Some("another-secret-of-tts");
    for (asks_for, refuses, expected) in [
        (Some(TOKEN), None, StatusCode::OK),
        // It quotes what it was sent.
        (Some(TOKEN), Some(500), StatusCode::BAD_GATEWAY),
        (another, None, StatusCode::BAD_GATEWAY),
    ] {
        tts.asks_for(asks_for);
        tts.refuses(refuses);
        let text = format!("The bird is a {WORD}.");
        let kept = &state.kept_readings;
        let id = kept.add(ann, What::Answer(None), voice.clone(), &[text]);
        let path = format!("/api/voice/readings/{}/0", id.unwrap());
        let reply = page.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, expected, "{refuses:?} {}", reply.text());
        let said = String::from_utf8_lossy(&reply.body).into_owned();
        assert!(!said.contains(WORD) && !said.contains(TOKEN));
        let shown = page.get("/api/admin/voice").await;
        assert!(!shown.text().contains(TOKEN), "{}", shown.text());
    }
    assert!(tts.spoken().iter().any(|one| one.text.contains(WORD)));

    let log = log.take();
    assert!(log.contains("TRACE"));
    assert!(log.contains("did not do its part"), "{log}");
    let bytes = format!("{:?}", &WORD.as_bytes()[..5]);
    for secret in [WORD, TOKEN, bytes.trim_matches(['[', ']'])] {
        assert!(!log.contains(secret), "{secret} in {log}");
    }
    for table in ["activity", "voice_rules", "preferences"] {
        let rows = format!("SELECT coalesce(json_agg(t), '[]') FROM {table} t");
        let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(rows));
        let rows = rows.fetch_one(&pool).await.unwrap().to_string();
        assert!(rows.len() > 10, "{table}");
        assert!(!rows.contains(WORD) && !rows.contains(TOKEN), "{table}");
    }
    common::drop_test_db(pool).await;
}
