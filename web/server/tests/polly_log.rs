//! What Amazon Polly reads, and what it is asked with, are nowhere but on their way. In a
//! test binary of its own with one test: the log belongs to the whole process.

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use tracing::Level;
use triple_c_web::readings::What;
use triple_c_web::voice::speak::SpeakTiming;
use triple_c_web::voice::ServiceVoice;

mod common;

use common::aws::{Answer, Aws, GIVEN_SECRET, GIVEN_TOKEN, ID, SECRET};
use common::log::Log;
use common::{add_user, Client};

const WORD: &str = "Zaunkoenig";

#[tokio::test]
async fn what_polly_reads_is_nowhere() {
    let log = Log::capture(Level::TRACE);
    let pool = common::test_db().await;
    let aws = Aws::with_polly().await;
    let mut state = common::state(pool.clone());
    state.voices = aws.voices(SpeakTiming::default(), None);
    let router = triple_c_web::routes::router(state.clone());
    let ann = add_user(&pool, "ann", true, &[]).await;
    let page = Client::signed_in(&router, &pool, ann).await;
    let key = format!("{ID}:{SECRET}");
    let service = json!({ "kind": "polly", "name": "Office", "region": "us-west-2",
                          "model": "neural", "no_logging": false, "key": key });
    let path = "/api/admin/voice/services";
    let service = page.send(Method::POST, path, Some(service)).await.json();
    let rule = json!({ "dictation": false, "service_voices": true });
    let path = "/api/admin/voice/everybody";
    page.send(Method::PUT, path, Some(rule)).await;
    let mine = page.get("/api/me/voice").await.json();
    let told = json!({ "service": service["id"], "told": mine["services"][0]["told"] });
    let path = "/api/me/voice/told";
    let reply = page.send(Method::PUT, path, Some(told)).await;
    assert_eq!(reply.json(), json!({ "telling": null }));

    let voice = ServiceVoice {
        service: service["id"].as_str().unwrap().parse().unwrap(),
        voice: "Vicki".into(),
    };
    let secrets = [WORD, SECRET, GIVEN_SECRET, GIVEN_TOKEN, "Signature="];
    // What it has is no longer good. STS repeats what it was signed with, and then Polly what it was sent.
    let quoted = format!("It was:\n'POST {SECRET}'");
    let no = || Answer::No(403, "SignatureDoesNotMatch", quoted.clone());
    aws.expire("ASIAFAKE1");
    aws.next([no(), no(), no(), no()]);
    for (refuses, expected) in [
        (None, StatusCode::BAD_GATEWAY),
        (None, StatusCode::OK),
        (
            Some((400, "ThrottlingException")),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            Some((403, "AccessDeniedException")),
            StatusCode::BAD_GATEWAY,
        ),
        (
            Some((403, "ExpiredTokenException")),
            StatusCode::BAD_GATEWAY,
        ),
        (
            Some((500, "ServiceFailureException")),
            StatusCode::BAD_GATEWAY,
        ),
    ] {
        aws.refuses(refuses);
        let text = format!("The bird is a {WORD}.");
        let kept = &state.kept_readings;
        let id = kept.add(ann, What::Answer(None), voice.clone(), &[text]);
        let path = format!("/api/voice/readings/{}/0", id.unwrap());
        let reply = page.send(Method::POST, &path, None).await;
        let said = String::from_utf8_lossy(&reply.body).into_owned();
        assert_eq!(reply.status, expected, "{refuses:?} {said:.200}");
        for secret in secrets {
            assert!(!said.contains(secret), "{secret}");
        }
        aws.next_as_usual();
    }
    assert_eq!(aws.said().len(), 1);

    let log = log.take();
    assert!(log.contains("TRACE"));
    let bytes = format!("{:?}", &WORD.as_bytes()[..5]);
    for secret in secrets.into_iter().chain([bytes.trim_matches(['[', ']'])]) {
        assert!(!log.contains(secret), "{secret} in {log}");
    }
    for table in ["activity", "voice_use", "voice_services", "preferences"] {
        let rows = format!("SELECT coalesce(json_agg(t), '[]') FROM {table} t");
        let rows = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(rows));
        let rows = rows.fetch_one(&pool).await.unwrap().to_string();
        assert!(rows.len() > 10, "{table}");
        for secret in secrets {
            assert!(!rows.contains(secret), "{secret} in {table}");
        }
    }
    common::drop_test_db(pool).await;
}
