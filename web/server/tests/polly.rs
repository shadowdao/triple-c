//! Voices of Amazon Polly, whose AWS is in this process: with what it is asked, what a refusal
//! means, and what an admin can enter. What is the same for all voice services is in
//! `speaking.rs`.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::TimeDelta;
use serde_json::{json, Value};
use triple_c_web::voice::speak::SpeakTiming;
use uuid::Uuid;

mod common;

use common::aws::{Aws, Metadata, GIVEN_SECRET, GIVEN_TOKEN, ID, SECRET};
use common::elevenlabs::silence;
use common::machine::until;
use common::polly::ROLE;
use common::terminals::Setup;
use common::{add_user, Client, Reply};

const SERVICES: &str = "/api/admin/voice/services";
const MINE: &str = "/api/me/voice";
const TEXT: &str = "A heron.";

fn key() -> String {
    format!("{ID}:{SECRET}")
}

/// With `parts` on top of what is needed anyway.
fn service(parts: Value) -> Value {
    let mut service = json!({ "kind": "polly", "name": "Office", "region": "us-west-2",
                              "model": "neural", "no_logging": false });
    for (name, value) in parts.as_object().unwrap() {
        service[name] = value.clone();
    }
    service
}

struct World {
    setup: Setup,
    aws: Aws,
    ann: Client,
    admin: Client,
    terminal: Uuid,
}

fn trouble(reply: &Reply) -> (u16, String) {
    let code = reply.json()["code"].as_str().unwrap_or_default().to_owned();
    (reply.status.as_u16(), code)
}

impl World {
    async fn new(timing: SpeakTiming) -> World {
        let aws = Aws::with_polly().await;
        let voices = aws.voices(timing, None);
        let mut setup = Setup::empty(|state| state.voices = voices).await;
        let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
        (setup.system, setup.machine) = (system, Some(machine));
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let (ann, admin) = (setup.ann().await, setup.client(root).await);
        let terminal = Uuid::new_v4();
        let answers = [(terminal.to_string(), TEXT.into())];
        setup.fake.tmux().answers.extend(answers);
        let rule = json!({ "dictation": false, "service_voices": true });
        let path = "/api/admin/voice/everybody";
        let ruled = admin.send(Method::PUT, path, Some(rule)).await;
        assert_eq!(ruled.status, StatusCode::NO_CONTENT);
        World {
            setup,
            aws,
            ann,
            admin,
            terminal,
        }
    }

    /// Gives the path of a new one.
    async fn has(&self, parts: Value) -> String {
        let made = self.creates(service(parts)).await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        format!("{SERVICES}/{}", made.json()["id"].as_str().unwrap())
    }

    async fn creates(&self, service: Value) -> Reply {
        self.admin.send(Method::POST, SERVICES, Some(service)).await
    }

    async fn changes(&self, path: &str, parts: Value) -> Reply {
        let body = Some(service(parts));
        self.admin.send(Method::PUT, path, body).await
    }

    async fn is_changed(&self, path: &str, parts: Value) {
        let reply = self.changes(path, parts).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    async fn voices(&self, path: &str) -> Reply {
        let id = path.rsplit('/').next().unwrap();
        let path = format!("/api/voice/services/{id}/voices");
        self.ann.get(&path).await
    }

    /// Ann has this voice of the service, and has agreed.
    async fn chooses(&self, path: &str, voice: &str) {
        let id = path.rsplit('/').next().unwrap();
        let speak = json!({ "voice": null, "states": ["done"],
                            "service": { "service": id, "voice": voice } });
        let body = Some(json!({ "speak": speak }));
        let chosen = self.ann.send(Method::PUT, MINE, body).await;
        assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text());
        self.agrees().await;
    }

    async fn agrees(&self) {
        let telling = &self.ann.get(MINE).await.json()["services"][0];
        let body = json!({ "service": telling["service"], "told": telling["told"] });
        let path = "/api/me/voice/told";
        let told = self.ann.send(Method::PUT, path, Some(body)).await;
        assert_eq!(told.json(), json!({ "telling": null }));
    }

    async fn is_told(&self) -> bool {
        let mine = self.ann.get(MINE).await.json();
        mine["services"][0]["is_told"].as_bool().unwrap()
    }

    async fn reads(&self) -> Value {
        let (system, terminal) = (self.setup.system.0, self.terminal);
        let path = format!("/api/systems/{system}/terminals/{terminal}/reading");
        let read = self.ann.send(Method::POST, &path, Some(json!({}))).await;
        assert_eq!(read.status, StatusCode::OK, "{}", read.text());
        read.json()
    }

    /// The only piece of a new reading.
    async fn speaks(&self) -> Reply {
        let read = self.reads().await;
        assert_eq!(read["pieces"], 1, "{read}");
        self.piece(&read).await
    }

    async fn piece(&self, read: &Value) -> Reply {
        let path = format!("/api/voice/readings/{}/0", read["id"].as_str().unwrap());
        self.ann.send(Method::POST, &path, None).await
    }

    async fn used(&self) -> i64 {
        let mine = self.ann.get(MINE).await.json();
        mine["characters"]["used"].as_i64().unwrap()
    }

    async fn tested(&self, path: &str) -> Value {
        let path = format!("{path}/test");
        self.admin.send(Method::POST, &path, None).await.json()
    }

    async fn finish(self) {
        self.setup.finish().await;
    }
}

/// With each of the three ways to them.
#[tokio::test]
async fn it_speaks_with_credentials_that_can_do_nothing_else() {
    for (parts, action, name, by) in [
        (
            json!({ "key": key() }),
            "GetFederationToken",
            "Name",
            ID.to_owned(),
        ),
        (
            json!({ "key": key(), "role_arn": ROLE }),
            "AssumeRole",
            "RoleSessionName",
            ID.to_owned(),
        ),
        // Without any key: as the role that the service has on ECS.
        (
            json!({ "role_arn": ROLE }),
            "AssumeRole",
            "RoleSessionName",
            "ASIAFAKEOWN1".into(),
        ),
    ] {
        let world = World::new(SpeakTiming::default()).await;
        let path = world.has(parts).await;
        world.chooses(&path, "Vicki").await;
        for _ in 0..3 {
            let sound = world.speaks().await;
            assert_eq!(sound.status, StatusCode::OK, "{}", sound.text());
            assert_eq!(sound.headers["content-type"], "audio/mpeg");
            assert_eq!(sound.body, silence());
        }
        assert_eq!(world.used().await, 3 * TEXT.chars().count() as i64);
        let said = world.aws.said();
        assert_eq!(said.len(), 3);
        for one in &said {
            assert_eq!(one.host, "polly.us-west-2.amazonaws.com");
            assert_eq!(one.signed_by, "ASIAFAKE1");
            assert_eq!((&*one.engine, &*one.voice), ("neural", "Vicki"));
            assert_eq!(one.text, TEXT);
        }
        // The list needed them too, and one session is good for all of it.
        let calls = world.aws.calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].host, "sts.us-west-2.amazonaws.com");
        assert_eq!(calls[0].signed_by, by);
        calls[0].is("Action", action);
        calls[0].is("DurationSeconds", "3600");
        // AWS is not told who listens.
        calls[0].is(name, "TripleCVoice");
        let policy = json!({ "Version": "2012-10-17", "Statement": [{
            "Effect": "Allow",
            "Action": ["polly:SynthesizeSpeech", "polly:DescribeVoices"],
            "Resource": "*",
        }] });
        assert_eq!(calls[0].policy(), policy);
        world.finish().await;
    }
}

#[tokio::test]
async fn the_voices_are_those_of_the_engine() {
    let world = World::new(SpeakTiming::default()).await;
    let neural = world.has(json!({ "key": key() })).await;
    let parts = json!({ "key": key(), "name": "Better", "model": "generative" });
    let generative = world.has(parts).await;
    let voice = |id: &str, name: &str, language: &str| json!({ "id": id, "name": name, "language": language });
    let expected = json!({ "voices": [
        voice("Lea", "L\u{e9}a", "fr-FR"), voice("Vicki", "Vicki", "de-DE"),
    ], "has_more": false });
    assert_eq!(world.voices(&neural).await.json(), expected);
    // Those that the account has made too, as long as they can speak.
    let expected = json!({ "voices": [
        voice("vc-9a8fa85dd3", "Mine", "en-US"), voice("Tiffany", "Tiffany", "en-US"),
        voice("Vicki", "Vicki", "de-DE"),
    ], "has_more": false });
    assert_eq!(world.voices(&generative).await.json(), expected);
    world.chooses(&generative, "vc-9a8fa85dd3").await;

    // There are more than it says at once.
    world.aws.polly.lock().unwrap().voices["NextToken"] = "more".into();
    let parts = json!({ "name": "Better", "model": "neural" });
    world.is_changed(&generative, parts).await;
    let list = world.voices(&generative).await.json();
    assert_eq!(list["has_more"], true);
    assert_eq!(world.tested(&generative).await["has_more"], true);
    world.finish().await;
}

#[tokio::test]
async fn only_what_can_work_is_saved() {
    let world = World::new(SpeakTiming::default()).await;
    let eleven = json!({ "kind": "elevenlabs", "region": "global", "model": "any" });
    let with = |mut parts: Value, more: Value| {
        for (name, value) in more.as_object().unwrap() {
            parts[name] = value.clone();
        }
        service(parts)
    };
    for (wrong, says) in [
        (service(json!({})), "key or role_arn is required"),
        (
            service(json!({ "key": null })),
            "key or role_arn is required",
        ),
        (
            service(json!({ "key": "not-a-key" })),
            "ACCESS_KEY_ID:SECRET_ACCESS_KEY",
        ),
        (
            service(json!({ "key": "ASIAFAKEFAKE1234:not/a/real/secret" })),
            "temporary",
        ),
        (
            service(json!({ "key": key(), "region": "global" })),
            "region",
        ),
        (
            service(json!({ "key": key(), "region": "cn-north-1" })),
            "region",
        ),
        (
            service(json!({ "key": key(), "region": "us-west-2.example.com/" })),
            "region",
        ),
        // They cost several times as much, or sound like a machine.
        (
            service(json!({ "key": key(), "model": "long-form" })),
            "engines",
        ),
        (
            service(json!({ "key": key(), "model": "standard" })),
            "engines",
        ),
        (
            service(json!({ "key": key(), "no_logging": true })),
            "only for ElevenLabs",
        ),
        (service(json!({ "role_arn": "fake-voices" })), "role_arn"),
        // Of another partition than the region.
        (
            service(json!({ "role_arn": ROLE, "region": "us-gov-west-1" })),
            "role_arn",
        ),
        (with(eleven.clone(), json!({})), "key is required"),
        (
            with(eleven.clone(), json!({ "key": "k", "role_arn": ROLE })),
            "only for Amazon Polly",
        ),
    ] {
        let reply = world.creates(wrong.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{wrong}");
        assert!(reply.text().contains(says), "{wrong}: {}", reply.text());
        assert!(!reply.text().contains(SECRET));
    }
    assert_eq!(world.admin.get(SERVICES).await.json(), json!([]));
    assert!(world.aws.calls().is_empty());
    world.finish().await;
}

/// A key is good in all regions of its AWS, and is never shown.
#[tokio::test]
async fn a_key_is_kept_replaced_and_removed() {
    let world = World::new(SpeakTiming::default()).await;
    let path = world.has(json!({ "key": key() })).await;
    let shown = async || world.admin.get(SERVICES).await;
    let seen = shown().await.json()[0].clone();
    let expected = (&json!(true), &json!(null), &json!("neural"));
    assert_eq!(
        (&seen["has_key"], &seen["role_arn"], &seen["model"]),
        expected
    );
    world.chooses(&path, "Vicki").await;

    // Another name or engine is no news for people. Another region is, and it is asked then.
    let parts = json!({ "name": "Home", "model": "generative" });
    world.is_changed(&path, parts).await;
    assert!(world.is_told().await);
    let parts = json!({ "region": "eu-central-1" });
    world.is_changed(&path, parts).await;
    assert!(!world.is_told().await);
    world.agrees().await;
    assert_eq!(world.speaks().await.status, StatusCode::OK);
    let said = world.aws.said();
    assert_eq!(said[0].host, "polly.eu-central-1.amazonaws.com");
    assert_eq!(world.aws.calls().last().unwrap().signed_by, ID);

    // GovCloud has keys of its own.
    let parts = json!({ "region": "us-gov-west-1" });
    let refused = world.changes(&path, parts).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text());
    let parts = json!({ "region": "us-gov-west-1", "key": key() });
    world.is_changed(&path, parts).await;

    // With a role the key can go, and not without one. Each can lead to another account.
    let parts = json!({ "key": key() });
    world.is_changed(&path, parts).await;
    world.agrees().await;
    world.is_changed(&path, json!({ "role_arn": ROLE })).await;
    assert!(!world.is_told().await);
    world.agrees().await;
    world.aws.calls();
    let parts = json!({ "role_arn": ROLE, "key": null });
    world.is_changed(&path, parts).await;
    assert!(!world.is_told().await);
    world.agrees().await;
    assert_eq!(world.speaks().await.status, StatusCode::OK);
    let calls = world.aws.calls();
    assert!(calls.last().unwrap().signed_by.starts_with("ASIAFAKEOWN"));
    assert_eq!(shown().await.json()[0]["has_key"], false);
    let refused = world.changes(&path, json!({})).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert!(!shown().await.text().contains(SECRET));
    let activity = world.admin.get("/api/activity").await;
    let activity = activity.text();
    assert!(activity.contains("update_voice_service"), "{activity}");
    assert!(!activity.contains(SECRET));
    world.finish().await;
}

#[tokio::test]
async fn what_aws_refuses_costs_nothing() {
    let world = World::new(SpeakTiming::default()).await;
    let path = world.has(json!({ "key": key() })).await;
    world.chooses(&path, "Vicki").await;
    for ((status, reason), expected) in [
        // As AWS documents it, and not 429.
        ((400, "ThrottlingException"), (503, "busy")),
        ((403, "AccessDeniedException"), (502, "no_access")),
        ((400, "EngineNotSupportedException"), (502, "not_allowed")),
        ((404, "ResourceNotFoundException"), (502, "not_allowed")),
        ((400, "ValidationException"), (502, "refused")),
    ] {
        let read = world.reads().await;
        world.aws.refuses(Some((status, reason)));
        let reply = world.piece(&read).await;
        assert_eq!(trouble(&reply), (expected.0, expected.1.into()), "{reason}");
        assert!(!reply.text().contains("heron"));
        assert_eq!(world.used().await, 0, "{reason}");
        world.aws.refuses(None);
    }
    // Of a fault nobody knows whether it was made.
    let read = world.reads().await;
    world.aws.refuses(Some((500, "ServiceFailureException")));
    assert_eq!(trouble(&world.piece(&read).await), (502, "refused".into()));
    assert!(world.used().await > 0);
    world.finish().await;
}

/// Such as after a role was made anew. The person hears nothing of it.
#[tokio::test]
async fn credentials_that_aws_forgot_are_replaced_once() {
    let world = World::new(SpeakTiming::default()).await;
    let path = world.has(json!({ "key": key() })).await;
    world.chooses(&path, "Vicki").await;
    assert_eq!(world.aws.calls().len(), 1);
    world.aws.expire("ASIAFAKE1");
    assert_eq!(world.speaks().await.status, StatusCode::OK);
    world.aws.unlearn("ASIAFAKE2");
    assert_eq!(world.speaks().await.status, StatusCode::OK);
    let by: Vec<_> = world
        .aws
        .said()
        .into_iter()
        .map(|one| one.signed_by)
        .collect();
    assert_eq!(by, ["ASIAFAKE2", "ASIAFAKE3"]);
    assert_eq!(world.aws.calls().len(), 2);
    let used = world.used().await;
    // If the next ones are no better, it gives up.
    world
        .aws
        .refuses(Some((403, "UnrecognizedClientException")));
    let read = world.reads().await;
    assert_eq!(
        trouble(&world.piece(&read).await),
        (502, "key_refused".into())
    );
    assert_eq!(world.aws.calls().len(), 1);
    assert_eq!(world.used().await, used);
    world.finish().await;
}

#[tokio::test]
async fn credentials_are_replaced_before_they_end() {
    let world = World::new(SpeakTiming::default()).await;
    let path = world.has(json!({ "key": key() })).await;
    // As if there were only so much left of the hour.
    for (minutes, expected) in [(6, 0), (4, 2)] {
        world.aws.gives_for(TimeDelta::minutes(minutes));
        world.is_changed(&path, json!({ "key": key() })).await;
        world.voices(&path).await;
        world.aws.calls();
        for _ in 0..2 {
            assert_eq!(world.tested(&path).await["trouble"], json!(null));
        }
        assert_eq!(world.aws.calls().len(), expected, "{minutes}");
    }
    world.finish().await;
}

#[tokio::test]
async fn two_at_once_ask_for_credentials_once() {
    let world = World::new(SpeakTiming::default()).await;
    let path = world.has(json!({ "key": key() })).await;
    world.chooses(&path, "Vicki").await;
    let read = world.reads().await;
    world.aws.calls();
    world.aws.unlearn("ASIAFAKE1");
    world.aws.hold_in("sts.");
    let release = async {
        until(|| world.aws.at_once().0 > 0).await;
        // Time for the other to ask as well, if it would.
        tokio::time::sleep(Duration::from_millis(200)).await;
        world.aws.hold(false);
    };
    // Each person has only one place.
    let (tested, sound, ()) = tokio::join!(world.tested(&path), world.piece(&read), release);
    assert_eq!(tested["trouble"], json!(null));
    assert_eq!(sound.status, StatusCode::OK);
    assert_eq!(world.aws.calls().len(), 1);
    world.finish().await;
}

/// What an admin can put right is said to them, and to others that they have to ask one.
#[tokio::test]
async fn a_test_says_what_is_wrong_at_aws() {
    let world = World::new(SpeakTiming::default()).await;
    let no = |code: &'static str| common::aws::Answer::No(403, code, "it says no".into());
    let path = world.has(json!({ "key": key() })).await;
    world.voices(&path).await;
    let good = world.tested(&path).await;
    let expected = json!({ "voices": 2, "has_more": false, "trouble": null, "why": null });
    assert_eq!(good, expected);
    let said = world.aws.said();
    assert_eq!(said[0].text, "This voice service works.");

    for (code, why) in [
        ("InvalidClientTokenId", "key"),
        ("AccessDenied", "temporary"),
        ("RegionDisabledException", "region"),
        ("MalformedPolicyDocument", "other"),
    ] {
        let name = json!({ "name": format!("After {code}") });
        world.aws.next((0..20).map(|_| no(code)));
        world.is_changed(&path, name).await;
        let reply = world.voices(&path).await;
        assert_eq!(trouble(&reply), (502, "no_access".into()), "{code}");
        let found = world.tested(&path).await;
        let expected = json!({ "voices": null, "trouble": "no_access", "why": why });
        assert_eq!(found, expected, "{code}");
        world.aws.next_as_usual();
    }
    // The role that may be taken on has not the rights.
    world.is_changed(&path, json!({ "key": key() })).await;
    assert_eq!(world.voices(&path).await.status, StatusCode::OK);
    world.aws.polly.lock().unwrap().has_no_rights = true;
    let found = world.tested(&path).await;
    assert_eq!(
        (&found["trouble"], &found["why"]),
        (&json!("no_access"), &json!("rights"))
    );

    // The service is not at AWS, or has no role there.
    world
        .aws
        .set_metadata(Metadata::NotFound, TimeDelta::hours(1));
    let own = world.has(json!({ "name": "Own", "role_arn": ROLE })).await;
    let found = world.tested(&own).await;
    assert_eq!(
        (&found["trouble"], &found["why"]),
        (&json!("no_access"), &json!("identity"))
    );
    world.finish().await;
}

/// Whichever of the two is silent: the device reads, for a while at once.
#[tokio::test]
async fn silence_at_aws_is_remembered() {
    for (silent, expected, is_counted) in [
        ("polly.", (504, "slow"), true),
        // Polly was asked nothing then.
        ("sts.", (502, "not_reached"), false),
    ] {
        let timing = SpeakTiming {
            first: Duration::from_secs(2),
            ..SpeakTiming::default()
        };
        let world = World::new(timing).await;
        let path = world.has(json!({ "key": key() })).await;
        world.chooses(&path, "Vicki").await;
        let read = world.reads().await;
        world.aws.expire("ASIAFAKE1");
        world.aws.hold_in(silent);
        let reply = world.piece(&read).await;
        assert_eq!(trouble(&reply), (expected.0, expected.1.into()));
        assert_eq!(world.used().await > 0, is_counted, "{silent}");
        world.aws.hold(false);
        let read = world.reads().await;
        assert_eq!(read["instead"], expected.1, "{read}");
        assert_eq!(read["texts"], json!([TEXT]));
        world.finish().await;
    }
}

/// Nothing that this service gives out has any of it.
#[tokio::test]
async fn credentials_stay_here() {
    let world = World::new(SpeakTiming::default()).await;
    let path = world.has(json!({ "key": key() })).await;
    world.chooses(&path, "Vicki").await;
    let sound = world.speaks().await;
    let mut said = format!("{:?}", sound.headers);
    for path in [MINE, SERVICES, "/api/admin/voice", "/api/admin/voice/use"] {
        said += world.admin.get(path).await.text();
        said += world.ann.get(path).await.text();
    }
    said += world.voices(&path).await.text();
    said += &world.tested(&path).await.to_string();
    for secret in [SECRET, GIVEN_SECRET, GIVEN_TOKEN, "ASIAFAKE", ID] {
        assert!(!said.contains(secret), "{secret}");
    }
    world.finish().await;
}
