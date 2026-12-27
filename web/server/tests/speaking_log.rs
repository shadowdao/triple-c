//! What a voice service reads, and its key, are nowhere but on their way. In a test binary
//! of its own with one test: the log belongs to the whole process.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use tracing::Level;
use triple_c_web::readings::What;
use triple_c_web::voice::speak::SpeakTiming;
use triple_c_web::voice::ServiceVoice;

mod common;

use common::elevenlabs::{Act, ElevenLabs, ANNA, KEY};
use common::log::Log;
use common::machine::until;
use common::{add_user, Client};

const WORD: &str = "Zaunkoenig";

#[tokio::test]
async fn what_is_read_is_nowhere() {
    // Nobody's: a proxy from the environment would be told who is asked, and nothing would
    // be spoken below.
    for name in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY"] {
        std::env::set_var(name, "http://127.0.0.1:1");
    }
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let eleven = ElevenLabs::start().await;
    let mut state = common::state(pool.clone());
    let timing = SpeakTiming {
        whole: Duration::from_secs(3),
        ..SpeakTiming::default()
    };
    state.voices = eleven.clients(timing);
    let router = triple_c_web::routes::router(state.clone());
    let ann = add_user(&pool, "ann", true, &[]).await;
    let page = Client::signed_in(&router, &pool, ann).await;
    let service = json!({ "kind": "elevenlabs", "name": "Office", "region": "global",
                          "model": "any", "no_logging": false, "key": KEY });
    let path = "/api/admin/voice/services";
    let service = page.send(Method::POST, path, Some(service)).await.json();
    let rule = json!({ "dictation": false, "service_voices": true });
    let path = "/api/admin/voice/everybody";
    page.send(Method::PUT, path, Some(rule)).await;
    let mine = page.get("/api/me/voice").await.json();
    let told = json!({ "service": service["id"], "told": mine["services"][0]["told"] });
    let reply = page
        .send(Method::PUT, "/api/me/voice/told", Some(told))
        .await;
    assert_eq!(reply.json(), json!({ "telling": null }));

    let voice = ServiceVoice {
        service: service["id"].as_str().unwrap().parse().unwrap(),
        voice: ANNA.into(),
    };
    // The first trouble is a listener who takes nothing. Its time is over then.
    eleven.does(Act::Endless);
    let kept = &state.kept_readings;
    let text = format!("The bird is a {WORD}.");
    let id = kept.add(ann, What::Answer(None), voice.clone(), &[text]);
    let path = format!("/api/voice/readings/{}/0", id.unwrap());
    let request = page.request(Method::POST, &path).body(Body::empty());
    let sound = router.clone().oneshot(request.unwrap()).await.unwrap();
    assert_eq!(sound.status(), StatusCode::OK);
    until(|| eleven.left() == 1).await;
    assert!(sound.into_body().collect().await.is_err());

    for (act, expected) in [
        (Act::Speak, StatusCode::OK),
        // All of these quote what they were sent.
        (Act::Refuse(500), StatusCode::BAD_GATEWAY),
        (Act::Refuse(401), StatusCode::BAD_GATEWAY),
        (Act::Html, StatusCode::BAD_GATEWAY),
        (Act::Redirect, StatusCode::BAD_GATEWAY),
    ] {
        eleven.does(act);
        let text = format!("The bird is a {WORD}.");
        let kept = &state.kept_readings;
        let id = kept.add(ann, What::Answer(None), voice.clone(), &[text]);
        let path = format!("/api/voice/readings/{}/0", id.unwrap());
        let reply = page.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, expected, "{act:?}");
        let said = String::from_utf8_lossy(&reply.body).into_owned();
        assert!(!said.contains(WORD) && !said.contains(KEY));
    }
    assert_eq!(eleven.spoken().len(), 6);

    let log = log.take();
    assert!(log.contains("TRACE"));
    let said = log.matches("did not do its part").count();
    assert_eq!(said, 1, "once in a minute is enough: {log}");
    assert!(log.contains("did not do its part: TooSlow"), "{log}");
    let bytes = format!("{:?}", &WORD.as_bytes()[..5]);
    for secret in [WORD, KEY, bytes.trim_matches(['[', ']'])] {
        assert!(!log.contains(secret), "{secret} in {log}");
    }
    let tables = ["activity", "voice_use", "voice_services", "preferences"];
    for table in tables {
        let rows = format!("SELECT coalesce(json_agg(t), '[]') FROM {table} t");
        let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(rows));
        let rows = rows.fetch_one(&pool).await.unwrap().to_string();
        assert!(rows.len() > 10, "{table}");
        assert!(!rows.contains(WORD) && !rows.contains(KEY), "{table}");
    }
    common::drop_test_db(pool).await;
}
