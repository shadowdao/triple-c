//! Reading aloud with voices of a voice service, which is not a real one: what it is given
//! and what not, who may have it, and how much.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, StatusCode};
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use triple_c_web::routes::router;
use triple_c_web::settings::Values;
use triple_c_web::voice::counts::{self, No};
use triple_c_web::voice::speak::SpeakTiming;
use uuid::Uuid;

mod common;

use common::elevenlabs::{silence, Act, ElevenLabs, ANNA, BERT, HOSTS, KEY};
use common::machine::{soon, until};
use common::terminals::Setup;
use common::{add_user, Client, Reply, ALL_AREAS};

const MARKER: &str = "heron";
const MINE: &str = "/api/me/voice";
const TOLD: &str = "/api/me/voice/told";
const TRY: &str = "/api/voice/try";
const SERVICES: &str = "/api/admin/voice/services";

struct World {
    setup: Setup,
    eleven: ElevenLabs,
    ann: Client,
    admin: Client,
    service: Uuid,
    terminal: Uuid,
}

fn office(name: &str, region: &str) -> Value {
    json!({ "kind": "elevenlabs", "name": name, "region": region,
            "model": "eleven_flash_v2_5", "no_logging": false, "key": KEY })
}

/// The key stays as it is.
fn without_key(mut service: Value) -> Value {
    service.as_object_mut().unwrap().remove("key");
    service
}

impl World {
    /// With a voice service that everybody may use. Ann has chosen a voice of it, and has not
    /// confirmed anything yet.
    async fn new() -> World {
        World::timed(SpeakTiming::default()).await
    }

    async fn timed(timing: SpeakTiming) -> World {
        let eleven = ElevenLabs::start().await;
        let voices = eleven.clients(timing);
        let mut setup = Setup::empty(|state| state.voices = voices).await;
        let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
        (setup.system, setup.machine) = (system, Some(machine));
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let (ann, admin) = (setup.ann().await, setup.client(root).await);
        let made = admin
            .send(Method::POST, SERVICES, Some(office("Office", "global")))
            .await;
        assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
        let service = made.json()["id"].as_str().unwrap().parse().unwrap();
        let world = World {
            setup,
            eleven,
            ann,
            admin,
            service,
            terminal: Uuid::new_v4(),
        };
        world.rule(json!({ "service_voices": true })).await;
        let speak = json!({ "voice": null, "states": ["done"],
                            "service": { "service": service, "voice": ANNA } });
        let chosen = world.puts(MINE, json!({ "speak": speak })).await;
        assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text());
        world
    }

    async fn confirmed() -> World {
        let world = World::new().await;
        world.confirms().await;
        world
    }

    async fn puts(&self, path: &str, body: Value) -> Reply {
        self.ann.send(Method::PUT, path, Some(body)).await
    }

    /// Changes parts of the rule for everybody.
    async fn rule(&self, parts: Value) {
        let mut body = json!({ "dictation": false });
        for (name, value) in parts.as_object().unwrap() {
            body[name] = value.clone();
        }
        let path = "/api/admin/voice/everybody";
        let reply = self.admin.send(Method::PUT, path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    /// What Ann is told of the service, and says that she knows.
    async fn confirms(&self) {
        let mine = self.ann.get(MINE).await.json();
        let told = &mine["services"][0]["told"];
        let body = json!({ "service": self.service, "told": told });
        let reply = self.puts(TOLD, body).await;
        assert_eq!(reply.json(), json!({ "telling": null }));
    }

    fn answers(&self, text: &str) {
        let mut tmux = self.setup.fake.tmux();
        tmux.answers.insert(self.terminal.to_string(), text.into());
    }

    async fn posts(&self, path: &str, body: Value) -> Reply {
        self.ann.send(Method::POST, path, Some(body)).await
    }

    async fn reads(&self, body: Value) -> Value {
        let (system, terminal) = (self.setup.system.0, self.terminal);
        let path = format!("/api/systems/{system}/terminals/{terminal}/reading");
        let reply = self.posts(&path, body).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    /// An answer of so many pieces is being read. Gives its ID.
    async fn reading(&self, pieces: usize) -> String {
        self.answers(&answer_of(pieces));
        let read = self.reads(json!({})).await;
        assert_eq!(read["pieces"], pieces, "{read}");
        assert_eq!(read["texts"], json!([]));
        read["id"].as_str().unwrap().into()
    }

    async fn piece(&self, reading: &str, number: usize) -> Reply {
        let path = format!("/api/voice/readings/{reading}/{number}");
        self.posts(&path, json!({})).await
    }

    /// The same as it comes.
    async fn streams(&self, reading: &str, number: usize) -> Stream {
        let path = format!("/api/voice/readings/{reading}/{number}");
        let request = self.ann.request(Method::POST, &path);
        let request = request.body(Body::empty()).unwrap();
        let service = router(self.setup.state.clone());
        let answer = service.oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        Stream {
            body: answer.into_body(),
            is_broken: false,
        }
    }

    async fn texts(&self, reading: &str, number: usize) -> Reply {
        let path = format!("/api/voice/readings/{reading}/{number}/texts");
        self.posts(&path, json!({})).await
    }

    async fn used(&self) -> i64 {
        let mine = self.ann.get(MINE).await.json();
        mine["characters"]["used"].as_i64().unwrap()
    }

    fn pool(&self) -> &PgPool {
        &self.setup.pool
    }

    async fn finish(self) {
        self.setup.finish().await;
    }
}

struct Stream {
    body: Body,
    is_broken: bool,
}

impl Stream {
    async fn next(&mut self) -> Option<Vec<u8>> {
        match self.body.frame().await? {
            Ok(frame) => Some(frame.into_data().unwrap().to_vec()),
            Err(_) => {
                self.is_broken = true;
                None
            }
        }
    }
}

/// Of `count` pieces: each begins with the marker and its number.
fn answer_of(count: usize) -> String {
    let words = format!("w\u{f6}rd {}", "and one more word ".repeat(47));
    let pieces = (0..count).map(|number| format!("{MARKER} {number} {}", words.trim()));
    pieces.collect::<Vec<_>>().join(". ")
}

fn trouble(reply: &Reply) -> (u16, String) {
    let code = reply.json()["code"].as_str().unwrap_or_default().to_owned();
    (reply.status.as_u16(), code)
}

#[tokio::test]
async fn nothing_is_sent_before_the_person_has_confirmed() {
    let world = World::new().await;
    world.answers(MARKER);
    let mine = world.ann.get(MINE).await.json();
    let known = &mine["services"][0];
    let telling = json!({ "service": world.service, "name": "Office", "kind": "elevenlabs",
                          "region": "global", "may_keep": true, "told": known["told"] });
    assert_eq!(known["is_told"], false);
    let expected = json!({ "texts": [], "why": "not_told", "telling": telling });
    assert_eq!(world.reads(json!({})).await, expected);
    // Not even the system was asked for it.
    let commands = world.setup.fake.tmux().commands.clone();
    let is_asked = commands
        .iter()
        .any(|(_, one)| one.contains(&"triple-c-said".into()));
    assert!(!is_asked, "the system was asked");
    let voice = json!({ "service": world.service, "voice": ANNA });
    assert_eq!(world.posts(TRY, voice.clone()).await.json(), expected);

    // Of something else than there is now.
    let old = json!({ "service": world.service, "told": Uuid::new_v4() });
    assert_eq!(
        world.puts(TOLD, old).await.json(),
        json!({ "telling": telling })
    );
    assert_eq!(world.reads(json!({})).await, expected);
    assert_eq!(world.eleven.spoken(), []);
    assert_eq!(world.used().await, 0);

    world.confirms().await;
    let id = world.reading(2).await;
    let first = world.piece(&id, 0).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text());
    let tried = world.posts(TRY, voice).await.json();
    assert_eq!(
        (&tried["pieces"], &tried["service"]),
        (&json!(1), &json!("Office"))
    );

    // Another name is no news. Another key is, which can be of another account, and so is
    // another region, also in the middle of an answer.
    let id = world.reading(2).await;
    let path = format!("{SERVICES}/{}", world.service);
    let changes = async |body| {
        let reply = world.admin.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    };
    changes(without_key(office("Home", "global"))).await;
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::OK);
    for (number, body) in [(0, office("Home", "global")), (1, office("Home", "eu"))] {
        changes(body).await;
        let before = world.eleven.spoken().len();
        let reply = world.piece(&id, number).await;
        assert_eq!(trouble(&reply), (409, "not_told".into()));
        assert_eq!(world.eleven.spoken().len(), before);
        world.confirms().await;
    }
    assert_eq!(world.piece(&id, 1).await.status, StatusCode::OK);
    assert_eq!(world.eleven.spoken().last().unwrap().host, HOSTS[1]);
    world.finish().await;
}

#[tokio::test]
async fn a_piece_is_spoken_as_it_was_made_here() {
    let world = World::confirmed().await;
    let id = world.reading(3).await;
    for number in 0..3 {
        let sound = world.piece(&id, number).await;
        assert_eq!(sound.status, StatusCode::OK, "{}", sound.text());
        assert_eq!(sound.headers["content-type"], "audio/mpeg");
        assert_eq!(sound.headers["cache-control"], "no-store");
        assert_eq!(sound.body, [silence(), silence()].concat());
    }
    let spoken = world.eleven.spoken();
    assert_eq!(spoken.len(), 3);
    for (number, one) in spoken.iter().enumerate() {
        assert_eq!((one.host.as_str(), one.voice.as_str()), (HOSTS[0], ANNA));
        assert_eq!(one.query, "output_format=mp3_44100_64");
        assert_eq!(one.model, "eleven_flash_v2_5");
        assert!(
            one.text.starts_with(&format!("{MARKER} {number}")),
            "{}",
            one.text
        );
    }
    // Characters, and not bytes.
    let characters: usize = spoken.iter().map(|one| one.text.chars().count()).sum();
    let bytes: usize = spoken.iter().map(|one| one.text.len()).sum();
    assert!(bytes > characters);
    assert_eq!(world.used().await, characters as i64);
    let all = world.admin.get("/api/admin/voice/use").await.json();
    let row = &all[0];
    assert_eq!(all.as_array().unwrap().len(), 1);
    assert_eq!(
        (&row["service"], &row["requests"]),
        (&json!("Office"), &json!(3))
    );
    assert_eq!(row["characters"], characters);

    // A second time, if the network failed, and no third.
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::OK);
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::NOT_FOUND);
    for path in [
        "x/0",
        &format!("{id}/3"),
        &format!("{id}/-1"),
        &format!("{id}/x"),
    ] {
        let reply = world
            .posts(&format!("/api/voice/readings/{path}"), json!({}))
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(world.eleven.spoken().len(), 4);

    // Where the service is to keep nothing.
    let mut quiet = without_key(office("Office", "global"));
    quiet["no_logging"] = true.into();
    let path = format!("{SERVICES}/{}", world.service);
    world.admin.send(Method::PUT, &path, Some(quiet)).await;
    assert_eq!(
        world.ann.get(MINE).await.json()["services"][0]["may_keep"],
        false
    );
    assert_eq!(world.piece(&id, 1).await.status, StatusCode::OK);
    let last = world.eleven.spoken().pop().unwrap();
    assert!(
        last.query.ends_with("&enable_logging=false"),
        "{}",
        last.query
    );
    world.finish().await;
}

#[tokio::test]
async fn the_page_cannot_say_what_is_spoken() {
    let world = World::confirmed().await;
    let id = world.reading(1).await;
    let (system, terminal) = (world.setup.system.0, world.terminal);
    for (path, body) in [
        (
            format!("/api/systems/{system}/terminals/{terminal}/reading"),
            json!({ "text": MARKER }),
        ),
        (
            TRY.into(),
            json!({ "service": world.service, "voice": ANNA, "text": MARKER }),
        ),
        (
            TRY.into(),
            json!({ "service": world.service, "voice": "../x" }),
        ),
        (TRY.into(), json!({ "service": world.service, "voice": "" })),
    ] {
        let reply = world.posts(&path, body.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path} {body}");
    }
    // Nobody reads a body here.
    world
        .posts(
            &format!("/api/voice/readings/{id}/0"),
            json!({ "text": "mine" }),
        )
        .await;
    let texts = world.eleven.texts();
    assert!(texts.len() == 1 && !texts[0].contains("mine"), "{texts:?}");
    // A voice is one of the list.
    let choose = async |voice: &str| {
        let service = json!({ "service": world.service, "voice": voice });
        let speak = json!({ "voice": null, "states": [], "service": service });
        world.puts(MINE, json!({ "speak": speak })).await.status
    };
    assert_eq!(choose("notinthelist").await, StatusCode::BAD_REQUEST);
    assert_eq!(choose("../x").await, StatusCode::BAD_REQUEST);
    assert_eq!(choose(BERT).await, StatusCode::OK);
    world.finish().await;
}

#[tokio::test]
async fn the_same_reading_goes_on_with_the_device() {
    let world = World::confirmed().await;
    let id = world.reading(3).await;
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::OK);
    let counted = world.used().await;
    world.eleven.does(Act::Refuse(500));
    assert_eq!(trouble(&world.piece(&id, 1).await), (502, "refused".into()));
    // Though there is another answer by now.
    world.answers("Something else.");
    let rest = world.texts(&id, 1).await.json();
    let rest: Vec<String> = serde_json::from_value(rest["texts"].clone()).unwrap();
    assert_eq!(rest.len(), 2);
    // What failed there counts, since it may have been made. What the device reads does not.
    let counted = counted + rest[0].chars().count() as i64;
    assert!(rest[0].starts_with(&format!("{MARKER} 1")), "{}", rest[0]);
    assert!(rest[1].starts_with(&format!("{MARKER} 2")), "{}", rest[1]);
    assert_eq!(world.used().await, counted);

    // It is nobody else's.
    let bob = add_user(world.pool(), "bob", true, &[]).await;
    let service = router(world.setup.state.clone());
    let (_, program) = Client::program(&service, world.pool(), bob, &ALL_AREAS).await;
    let bob = world.setup.client(bob).await;
    for path in [format!("{id}/1"), format!("{id}/1/texts")] {
        let path = format!("/api/voice/readings/{path}");
        for client in [&bob, &world.admin] {
            let reply = client.send(Method::POST, &path, Some(json!({}))).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND);
        }
        let reply = program.send(Method::POST, &path, Some(json!({}))).await;
        assert_ne!(reply.status, StatusCode::OK);
    }

    // Where messages are off by now, it is gone.
    let mut settings = json!(Values::default());
    settings["agent_messages"] = false.into();
    let reply = world
        .puts("/api/me/settings", json!({ "settings": settings }))
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(world.texts(&id, 1).await.status, StatusCode::NOT_FOUND);
    settings["agent_messages"] = Value::Null;
    world
        .puts("/api/me/settings", json!({ "settings": settings }))
        .await;
    assert_eq!(world.texts(&id, 1).await.status, StatusCode::NOT_FOUND);

    // And with reading aloud switched off there is neither.
    let id = world.reading(1).await;
    world.rule(json!({ "reading": false })).await;
    assert_eq!(world.texts(&id, 0).await.status, StatusCode::FORBIDDEN);
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::FORBIDDEN);
    let voice = json!({ "service": world.service, "voice": ANNA });
    assert_eq!(world.posts(TRY, voice).await.status, StatusCode::FORBIDDEN);
    world.finish().await;
}

/// Each has a limit of its own for that, which all of these spend.
#[tokio::test]
async fn nobody_asks_without_an_end() {
    let world = World::confirmed().await;
    let id = world.reading(1).await;
    let before = world.eleven.lists();
    // Of what is not there: each is one, and costs nothing.
    let none = format!("/api/voice/readings/{}/0", Uuid::new_v4());
    let mut asked = 0;
    while world.posts(&none, json!({})).await.status == StatusCode::NOT_FOUND {
        asked += 1;
        assert!(asked < 100, "there is no limit");
    }
    assert!(asked > 30, "{asked}");
    let voice = json!({ "service": world.service, "voice": ANNA });
    let test = format!("{SERVICES}/{}/test", world.service);
    for (method, path, body) in [
        (Method::POST, format!("/api/voice/readings/{id}/0"), None),
        (
            Method::POST,
            format!("/api/voice/readings/{id}/0/texts"),
            None,
        ),
        (Method::POST, TRY.into(), Some(voice)),
        (
            Method::GET,
            format!("/api/voice/services/{}/voices", world.service),
            None,
        ),
    ] {
        let reply = world.ann.send(method, &path, body).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{path}");
    }
    // Others go on, and are limited as well.
    let test = async || world.admin.send(Method::POST, &test, None).await.status;
    let mut tested = 0;
    while test().await == StatusCode::OK {
        tested += 1;
        assert!(tested < 100, "there is no limit");
    }
    assert!(tested > 30, "{tested}");
    assert_eq!(
        (world.eleven.spoken().len(), world.eleven.lists()),
        (tested, before)
    );
    world.finish().await;
}

#[tokio::test]
async fn on_the_device_nothing_leaves() {
    let world = World::confirmed().await;
    world.answers(MARKER);
    let device = json!({ "texts": [format!("{MARKER}.")], "why": null });
    assert_eq!(world.reads(json!({ "on_device": true })).await, device);
    // One that is not for them any more: with all others, or because it is not named.
    let mut instead = device.clone();
    instead["instead"] = "gone".into();
    let path = format!("/api/voice/services/{}/voices", world.service);
    let voice = json!({ "service": world.service, "voice": ANNA });
    for rule in [
        json!({ "service_voices": false }),
        json!({ "service_voices": true, "services": [Uuid::new_v4()] }),
    ] {
        world.rule(rule).await;
        assert_eq!(world.reads(json!({})).await, instead);
        assert_eq!(world.ann.get(&path).await.status, StatusCode::NOT_FOUND);
        let reply = world.posts(TRY, voice.clone()).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        let mine = world.ann.get(MINE).await.json();
        assert_eq!(mine["services"], json!([]));
    }
    assert_eq!(world.eleven.spoken(), []);
    world.finish().await;
}

#[tokio::test]
async fn at_the_limit_nothing_is_asked_for() {
    let world = World::confirmed().await;
    let id = world.reading(2).await;
    let texts = world.texts(&id, 0).await.json()["texts"].clone();
    let length = |number: usize| texts[number].as_str().unwrap().chars().count();
    let first = length(0);
    world.rule(json!({ "speak_characters": first })).await;
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::OK);
    assert_eq!(world.used().await, first as i64);
    assert_eq!(trouble(&world.piece(&id, 1).await), (402, "used_up".into()));
    assert_eq!(world.eleven.spoken().len(), 1);
    let mine = world.ann.get(MINE).await.json();
    assert_eq!(mine["characters"], json!({ "used": first, "limit": first }));
    // One more than there is room for is too many.
    let both = first + length(1);
    world.rule(json!({ "speak_characters": both - 1 })).await;
    assert_eq!(trouble(&world.piece(&id, 1).await), (402, "used_up".into()));
    // 0 is for no limit.
    world.rule(json!({ "speak_characters": 0 })).await;
    let id = world.reading(2).await;
    assert_eq!(world.piece(&id, 1).await.status, StatusCode::OK);
    world.finish().await;
}

#[tokio::test]
async fn a_refusal_is_given_back_and_a_cut_is_not() {
    let world = World::confirmed().await;
    for (act, expected) in [
        (Act::Refuse(401), (502, "key_refused")),
        (Act::Refuse(403), (502, "not_allowed")),
        (Act::Refuse(402), (503, "busy")),
        (Act::Refuse(429), (503, "busy")),
        (Act::Refuse(404), (502, "refused")),
        (Act::Refuse(422), (502, "refused")),
    ] {
        world.eleven.does(act);
        let id = world.reading(1).await;
        let before = world.eleven.spoken().len();
        let reply = world.piece(&id, 0).await;
        assert_eq!(trouble(&reply), (expected.0, expected.1.into()), "{act:?}");
        assert!(!reply.text().contains(MARKER), "{}", reply.text());
        assert_eq!(world.eleven.spoken().len(), before + 1, "{act:?}");
        assert_eq!(world.used().await, 0, "{act:?}");
    }
    // Whatever its answer is worth, it says no, and nobody waits for the rest of it.
    let missing = r#"{"detail":{"status":"missing_permissions"}}"#;
    for (said, status) in [(missing, 401), (missing, 403), ("", 401)] {
        *world.eleven.lacks.lock().unwrap() = Some(("text_to_speech", status, said));
        let id = world.reading(1).await;
        let began = Instant::now();
        let reply = world.piece(&id, 0).await;
        assert_eq!(trouble(&reply), (502, "key_refused".into()), "{said}");
        // Sound has 15 seconds to begin.
        assert!(began.elapsed() < Duration::from_secs(10), "{said}");
        assert_eq!(world.used().await, 0, "{said}");
    }
    *world.eleven.lacks.lock().unwrap() = None;
    // Nor could it be asked at all.
    world.eleven.does(Act::Speak);
    let id = world.reading(1).await;
    let before = world.eleven.spoken().len();
    world.eleven.is_away.store(true, Ordering::SeqCst);
    let reply = world.piece(&id, 0).await;
    assert_eq!(trouble(&reply), (502, "not_reached".into()));
    assert_eq!(world.eleven.spoken().len(), before);
    assert_eq!(world.used().await, 0);
    world.eleven.is_away.store(false, Ordering::SeqCst);
    // Or the device would read for a while.
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::OK);
    // It may have been made, and be paid for.
    let mut counted = world.used().await;
    for (act, expected) in [
        (Act::Refuse(500), "refused"),
        (Act::Html, "broken"),
        (Act::HangUp, "not_reached"),
        // It is not followed: that would take the key elsewhere.
        (Act::Redirect, "refused"),
    ] {
        world.eleven.does(act);
        let id = world.reading(1).await;
        let before = world.eleven.spoken().len();
        let reply = world.piece(&id, 0).await;
        assert_eq!(trouble(&reply), (502, expected.into()), "{act:?}");
        assert!(!reply.text().contains(MARKER), "{}", reply.text());
        assert_eq!(world.eleven.spoken().len(), before + 1, "{act:?}");
        assert!(world.used().await > counted, "{act:?}");
        counted = world.used().await;
    }
    for act in [Act::BreakOff, Act::Endless] {
        world.eleven.does(act);
        let id = world.reading(1).await;
        // It must not look like a good end.
        let mut sound = world.streams(&id, 0).await;
        let mut length = 0;
        while let Some(piece) = sound.next().await {
            length += piece.len();
            assert!(length <= 1 << 20, "{act:?}");
        }
        assert!(sound.is_broken, "{act:?}");
        assert!(length > 0);
        assert!(world.used().await > counted, "{act:?}");
        counted = world.used().await;
    }
    world.finish().await;
}

#[tokio::test]
async fn a_service_that_does_not_answer_is_given_up() {
    let timing = SpeakTiming {
        first: Duration::from_secs(2),
        ..SpeakTiming::default()
    };
    let world = World::timed(timing).await;
    world.confirms().await;
    let id = world.reading(1).await;
    world.eleven.answers.send_replace(false);
    assert_eq!(trouble(&world.piece(&id, 0).await), (504, "slow".into()));
    // It may still have been made.
    assert!(world.used().await > 0);
    world.eleven.answers.send_replace(true);
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::OK);
    world.finish().await;
}

/// Three of these would keep everybody else from hearing anything.
#[tokio::test(flavor = "multi_thread")]
async fn who_does_not_listen_holds_no_place() {
    let timing = SpeakTiming {
        queue: Duration::from_secs(20),
        whole: Duration::from_secs(3),
        ..SpeakTiming::default()
    };
    let world = World::timed(timing).await;
    world.confirms().await;
    let id = world.reading(3).await;
    world.eleven.does(Act::Endless);
    let mut unread = world.streams(&id, 0).await;
    assert_eq!(soon(unread.next()).await.unwrap(), silence());
    // It has the connection still, and reads no more.
    until(|| world.eleven.left() == 1).await;
    world.eleven.does(Act::Speak);
    assert_eq!(world.piece(&id, 1).await.status, StatusCode::OK);
    while soon(unread.next()).await.is_some() {}
    assert!(unread.is_broken, "it looks like a good end");

    // Nor does one whose sound does not go on.
    world.eleven.goes_on.send_replace(false);
    let mut silent = world.streams(&id, 2).await;
    assert_eq!(soon(silent.next()).await.unwrap(), silence());
    assert!(soon(silent.next()).await.is_none());
    assert!(silent.is_broken);
    world.finish().await;
}

/// What was allowed when somebody began to wait may be forbidden by then.
#[tokio::test(flavor = "multi_thread")]
async fn after_waiting_it_is_asked_again_whether_it_may_be_read() {
    let world = World::confirmed().await;
    let id = world.reading(2).await;
    world.eleven.goes_on.send_replace(false);
    let mut first = world.streams(&id, 0).await;
    assert!(soon(first.next()).await.is_some());
    let mut settings = json!(Values::default());
    settings["agent_messages"] = false.into();
    let ends = async {
        // By then the other waits, or it would be refused without waiting: also right.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let path = "/api/me/settings";
        world.puts(path, json!({ "settings": settings })).await;
        drop(first);
    };
    let (second, ()) = tokio::join!(world.piece(&id, 1), ends);
    assert_eq!(second.status, StatusCode::NOT_FOUND);
    assert_eq!(world.eleven.spoken().len(), 1);
    world.finish().await;
}

#[tokio::test]
async fn each_piece_has_a_connection_of_its_own() {
    let world = World::confirmed().await;
    let id = world.reading(2).await;
    let before = world.eleven.connections();
    for number in 0..2 {
        let sound = world.piece(&id, number).await;
        assert_eq!(sound.headers["x-accel-buffering"], "no");
    }
    assert_eq!(world.eleven.connections(), before + 2);
    world.finish().await;
}

#[tokio::test]
async fn only_voices_of_the_list_are_spoken_with() {
    let world = World::confirmed().await;
    let not_there = "33NobodyNobodyNobo03";
    let voice = json!({ "service": world.service, "voice": not_there });
    let tried = world.posts(TRY, voice.clone()).await;
    assert_eq!(tried.status, StatusCode::BAD_REQUEST, "{}", tried.text());
    let speak = json!({ "voice": null, "states": [], "service": voice });
    let chosen = world.puts(MINE, json!({ "speak": speak })).await;
    assert_eq!(chosen.status, StatusCode::BAD_REQUEST);
    let voice = json!({ "service": world.service, "voice": BERT });
    let id = world.posts(TRY, voice).await.json()["id"].clone();
    let sound = world.piece(id.as_str().unwrap(), 0).await;
    assert_eq!(sound.status, StatusCode::OK);

    // The one that was chosen is not there any more, since the account is another one.
    world.eleven.voices.lock().unwrap()["voices"]
        .as_array_mut()
        .unwrap()
        .retain(|one| one["voice_id"] != ANNA);
    let path = format!("{SERVICES}/{}", world.service);
    let same = office("Office", "global");
    let changed = world.admin.send(Method::PUT, &path, Some(same)).await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT);
    world.answers(MARKER);
    // Whose account gets the texts now is not known to anybody who agreed before.
    assert_eq!(world.reads(json!({})).await["why"], "not_told");
    world.confirms().await;
    let read = world.reads(json!({})).await;
    let instead = json!({ "texts": [format!("{MARKER}.")], "why": null, "instead": "gone" });
    assert_eq!(read, instead);
    assert_eq!(world.eleven.spoken().len(), 1);
    world.finish().await;
}

#[tokio::test]
async fn there_can_be_twenty_services() {
    let world = World::new().await;
    for number in 2..=20 {
        let made = office(&format!("Office {number}"), "global");
        let made = world.admin.send(Method::POST, SERVICES, Some(made)).await;
        assert_eq!(
            made.status,
            StatusCode::CREATED,
            "{number}: {}",
            made.text()
        );
    }
    let more = Some(office("One more", "global"));
    let more = world.admin.send(Method::POST, SERVICES, more).await;
    assert_eq!(more.status, StatusCode::CONFLICT, "{}", more.text());
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_is_passed_on_as_it_comes_and_ends_with_its_listener() {
    let timing = SpeakTiming {
        queue: Duration::from_secs(2),
        ..SpeakTiming::default()
    };
    let world = World::timed(timing).await;
    world.confirms().await;
    let id = world.reading(2).await;
    world.eleven.goes_on.send_replace(false);
    let mut sound = world.streams(&id, 0).await;
    // The first is here before the last was sent.
    assert_eq!(soon(sound.next()).await.unwrap(), silence());
    // One at a time for each person.
    assert_eq!(trouble(&world.piece(&id, 1).await), (503, "busy".into()));
    assert_eq!(world.eleven.left(), 0);
    drop(sound);
    until(|| world.eleven.left() == 1).await;
    world.eleven.goes_on.send_replace(true);
    assert_eq!(world.piece(&id, 1).await.status, StatusCode::OK);
    world.finish().await;
}

#[tokio::test]
async fn the_list_of_voices_is_asked_for_once() {
    let world = World::new().await;
    let path = format!("/api/voice/services/{}/voices", world.service);
    let expected = json!({ "voices": [
        { "id": ANNA, "name": "Anna", "language": "en" },
        { "id": BERT, "name": "Bert", "language": null },
    ], "has_more": false });
    for _ in 0..3 {
        assert_eq!(world.ann.get(&path).await.json(), expected);
    }
    assert_eq!(world.eleven.lists(), 1);
    // Another key can be of another account.
    let change = format!("{SERVICES}/{}", world.service);
    let mut wrong = office("Office", "global");
    wrong["key"] = "not-a-good-key".into();
    world.admin.send(Method::PUT, &change, Some(wrong)).await;
    assert_eq!(
        trouble(&world.ann.get(&path).await),
        (502, "key_refused".into())
    );
    world
        .admin
        .send(Method::PUT, &change, Some(office("Office", "global")))
        .await;
    assert_eq!(world.ann.get(&path).await.json(), expected);
    // With the wrong key too.
    assert_eq!(world.eleven.lists(), 3);
    world.finish().await;
}

impl World {
    /// The same service with another name, whose list is asked for anew.
    async fn renamed(&self, name: &str) {
        let path = format!("{SERVICES}/{}", self.service);
        let changed = Some(without_key(office(name, "global")));
        let changed = self.admin.send(Method::PUT, &path, changed).await;
        assert_eq!(changed.status, StatusCode::NO_CONTENT, "{}", changed.text());
    }

    /// Whose voice reads: that of the service, or the device's and why.
    async fn reader(&self) -> String {
        let read = self.reads(json!({})).await;
        match read["id"].is_string() {
            true => "service".into(),
            false => {
                assert_eq!(read["texts"], json!([format!("{MARKER}.")]), "{read}");
                let part = |name: &str| read[name].as_str().unwrap_or_default().to_owned();
                format!("{} {}", part("service"), part("instead"))
            }
        }
    }

    async fn is_read_by(&self, wanted: &str) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let reader = self.reader().await;
            if reader == wanted {
                return;
            }
            assert!(Instant::now() < end, "{reader}, and not {wanted}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Nobody who has something read waits for that.
#[tokio::test]
async fn the_list_is_asked_for_when_a_service_is_set_up() {
    let world = World::new().await;
    until(|| world.eleven.lists() == 1).await;
    let more = Some(office("Another", "global"));
    world.admin.send(Method::POST, SERVICES, more).await;
    until(|| world.eleven.lists() == 2).await;
    world.renamed("The first").await;
    until(|| world.eleven.lists() == 3).await;
    world.finish().await;
}

#[tokio::test]
async fn a_service_that_is_silent_costs_a_reading_a_moment_and_only_once() {
    let timing = SpeakTiming {
        first: Duration::from_secs(40),
        wait: Duration::from_secs(5),
        ..SpeakTiming::default()
    };
    // What is waited for a list by default is much less than a page waits.
    assert_eq!(SpeakTiming::default().wait, Duration::from_secs(2));
    let world = World::timed(timing).await;
    world.confirms().await;
    world.answers(MARKER);
    world.eleven.answers.send_replace(false);
    world.renamed("Silent").await;
    let began = Instant::now();
    assert_eq!(world.reader().await, "Silent slow");
    let took = began.elapsed();
    assert!((5..20).contains(&took.as_secs()), "{took:?}");
    // It is known now, also for the next.
    let began = Instant::now();
    for _ in 0..3 {
        assert_eq!(world.reader().await, "Silent slow");
    }
    let took = began.elapsed();
    assert!(took.as_secs() < 4, "{took:?}");
    assert_eq!(world.eleven.lists(), 2);
    // As soon as it answers, it reads.
    world.eleven.answers.send_replace(true);
    world.is_read_by("service").await;
    assert_eq!(world.eleven.spoken(), []);
    world.finish().await;
}

#[tokio::test]
async fn a_service_that_gave_no_list_is_left_alone_for_a_while() {
    for (pause, is_asked_again) in [(Duration::from_secs(600), false), (Duration::ZERO, true)] {
        let timing = SpeakTiming {
            pause,
            wait: Duration::from_secs(10),
            ..SpeakTiming::default()
        };
        let world = World::timed(timing).await;
        world.confirms().await;
        world.answers(MARKER);
        *world.eleven.refuses_list.lock().unwrap() = Some(403);
        world.renamed("Strict").await;
        until(|| world.eleven.lists() == 2).await;
        if is_asked_again {
            // Its answer is not remembered, so each asks.
            for _ in 0..3 {
                world.reader().await;
            }
            until(|| world.eleven.lists() > 3).await;
            *world.eleven.refuses_list.lock().unwrap() = None;
            world.is_read_by("service").await;
        } else {
            // No voice was named: it is the key that may not do this.
            for _ in 0..3 {
                assert_eq!(world.reader().await, "Strict key_refused");
            }
            assert_eq!(world.eleven.lists(), 2);
            // Whoever looks at the voices asks all the same, and that is good for all.
            *world.eleven.refuses_list.lock().unwrap() = None;
            let path = format!("/api/voice/services/{}/voices", world.service);
            assert_eq!(world.ann.get(&path).await.status, StatusCode::OK);
            assert_eq!(world.reader().await, "service");
        }
        world.finish().await;
    }
}

impl World {
    /// The service is silent on a piece, and speaks again. Gives the reading, which can still
    /// be asked for.
    async fn is_silent_once(&self) -> String {
        let id = self.reading(1).await;
        self.eleven.answers.send_replace(false);
        assert_eq!(trouble(&self.piece(&id, 0).await), (504, "slow".into()));
        self.eleven.answers.send_replace(true);
        self.answers(MARKER);
        id
    }

    async fn gives_up_soon() -> World {
        let timing = SpeakTiming {
            first: Duration::from_secs(2),
            ..SpeakTiming::default()
        };
        let world = World::timed(timing).await;
        world.confirms().await;
        world
    }
}

/// The list is known all the time. Each reading would cost 15 seconds of silence.
#[tokio::test]
async fn a_service_that_is_silent_on_a_piece_is_left_alone_for_a_while() {
    assert_eq!(SpeakTiming::default().pause, Duration::from_secs(60));
    let world = World::gives_up_soon().await;
    let id = world.is_silent_once().await;
    // It may have been made, and be paid for.
    let counted = world.used().await;
    assert!(counted > 0);
    let asked = (world.eleven.spoken().len(), world.eleven.lists());
    for _ in 0..3 {
        assert_eq!(world.reader().await, "Office slow");
    }
    // Its list says nothing about that.
    let path = format!("/api/voice/services/{}/voices", world.service);
    assert_eq!(world.ann.get(&path).await.status, StatusCode::OK);
    assert_eq!(world.reader().await, "Office slow");
    let now = (world.eleven.spoken().len(), world.eleven.lists());
    assert_eq!(now, asked, "it was asked again");
    assert_eq!(world.used().await, counted);
    // Whoever wants the piece all the same gets it, and then it is good for all.
    assert_eq!(world.piece(&id, 0).await.status, StatusCode::OK);
    assert_eq!(world.reader().await, "service");
    // Nor is it asked again when it cannot be reached, which can take seconds too.
    let id = world.reading(1).await;
    world.answers(MARKER);
    world.eleven.is_away.store(true, Ordering::SeqCst);
    let reply = world.piece(&id, 0).await;
    assert_eq!(trouble(&reply), (502, "not_reached".into()));
    world.eleven.is_away.store(false, Ordering::SeqCst);
    assert_eq!(world.reader().await, "Office not_reached");
    world.finish().await;
}

#[tokio::test]
async fn a_change_or_a_good_test_ends_the_silence() {
    let world = World::gives_up_soon().await;
    world.is_silent_once().await;
    assert_eq!(world.reader().await, "Office slow");
    let path = format!("{SERVICES}/{}/test", world.service);
    let tried = world.admin.send(Method::POST, &path, None).await;
    assert_eq!(tried.json()["trouble"], Value::Null, "{}", tried.text());
    assert_eq!(world.reader().await, "service");
    world.is_silent_once().await;
    assert_eq!(world.reader().await, "Office slow");
    world.renamed("Home").await;
    assert_eq!(world.reader().await, "service");
    world.finish().await;
}

/// Whoever is refused knows it at once, and another text or voice may be spoken. Whoever does
/// not listen says nothing about the service.
#[tokio::test(flavor = "multi_thread")]
async fn only_silence_is_remembered() {
    let timing = SpeakTiming {
        whole: Duration::from_secs(2),
        ..SpeakTiming::default()
    };
    let world = World::timed(timing).await;
    world.confirms().await;
    for act in [Act::Refuse(422), Act::Refuse(429), Act::HangUp, Act::Html] {
        let id = world.reading(1).await;
        world.answers(MARKER);
        world.eleven.does(act);
        assert_ne!(world.piece(&id, 0).await.status, StatusCode::OK, "{act:?}");
        assert_eq!(world.reader().await, "service", "{act:?}");
    }
    let id = world.reading(1).await;
    world.answers(MARKER);
    world.eleven.does(Act::Endless);
    let mut unread = world.streams(&id, 0).await;
    assert_eq!(soon(unread.next()).await.unwrap(), silence());
    until(|| world.eleven.left() == 1).await;
    assert_eq!(world.reader().await, "service");
    world.finish().await;
}

/// Only for a while.
#[tokio::test]
async fn after_a_while_a_silent_service_is_asked_again() {
    let timing = SpeakTiming {
        first: Duration::from_secs(2),
        pause: Duration::ZERO,
        ..SpeakTiming::default()
    };
    let world = World::timed(timing).await;
    world.confirms().await;
    let id = world.reading(1).await;
    world.eleven.answers.send_replace(false);
    assert_eq!(trouble(&world.piece(&id, 0).await), (504, "slow".into()));
    world.answers(MARKER);
    assert_eq!(world.reader().await, "service");
    world.finish().await;
}

#[tokio::test]
async fn an_old_list_is_good_enough_until_there_is_a_new_one() {
    let timing = SpeakTiming {
        list: Duration::ZERO,
        ..SpeakTiming::default()
    };
    assert_eq!(SpeakTiming::default().list, Duration::from_secs(3600));
    let world = World::timed(timing).await;
    world.confirms().await;
    world.answers(MARKER);
    let path = format!("/api/voice/services/{}/voices", world.service);
    let before = world.eleven.lists();
    for _ in 0..2 {
        assert_eq!(world.ann.get(&path).await.status, StatusCode::OK);
    }
    assert_eq!(world.eleven.lists(), before + 2);
    // A reading asks for another one, and does not wait for it.
    world.eleven.voices.lock().unwrap()["voices"]
        .as_array_mut()
        .unwrap()
        .retain(|one| one["voice_id"] != ANNA);
    world.eleven.answers.send_replace(false);
    assert_eq!(world.reader().await, "service");
    assert_eq!(world.reader().await, "service");
    until(|| world.eleven.lists() == before + 3).await;
    world.eleven.answers.send_replace(true);
    world.is_read_by(" gone").await;
    world.finish().await;
}

#[tokio::test]
async fn an_admin_tries_a_service() {
    let world = World::new().await;
    let path = format!("{SERVICES}/{}/test", world.service);
    let test = async || world.admin.send(Method::POST, &path, None).await.json();
    assert_eq!(
        test().await,
        json!({ "voices": 2, "has_more": false, "trouble": null, "why": null })
    );
    assert_eq!(world.eleven.texts(), ["This voice service works."]);
    world.eleven.does(Act::Refuse(401));
    assert_eq!(test().await["trouble"], "key_refused");
    assert_eq!(
        world.admin.get("/api/admin/voice/use").await.json(),
        json!([])
    );
    world.finish().await;
}

/// ElevenLabs makes keys with few rights, and each has to be given by hand.
#[tokio::test]
async fn an_admin_hears_which_right_the_key_has_not() {
    let world = World::new().await;
    let path = format!("{SERVICES}/{}/test", world.service);
    let missing = r#"{"detail":{"status":"missing_permissions","message":"The API key you used is missing the permission"}}"#;
    let newer = r#"{"detail":{"type":"authorization_error","code":"insufficient_permissions"}}"#;
    let long = format!("{{\"detail\":\"{}\"}}", "x".repeat(3 << 20));
    let long: &'static str = long.leak();
    for (n, (right, status, said, why)) in [
        ("voices_read", 401, missing, json!("voices")),
        ("text_to_speech", 401, missing, json!("speech")),
        ("voices_read", 403, newer, json!("voices")),
        ("text_to_speech", 403, newer, json!("speech")),
        // It says no more than that.
        ("voices_read", 401, "<html>", json!(null)),
        ("voices_read", 401, r#"{"detail":"no"}"#, json!(null)),
        ("voices_read", 401, long, json!(null)),
    ]
    .into_iter()
    .enumerate()
    {
        *world.eleven.lacks.lock().unwrap() = Some((right, status, said));
        // Its voices are asked for again only once it was changed.
        world.renamed(&format!("Office {n}")).await;
        let tried = world.admin.send(Method::POST, &path, None).await.json();
        let said = said.get(..60).unwrap_or(said);
        assert_eq!(tried["trouble"], "key_refused", "{right} {status} {said}");
        assert_eq!(tried["why"], why, "{right} {status} {said}");
    }
    world.finish().await;
}

/// Without the lock on the person's row each of two would see what was there before.
#[tokio::test(flavor = "multi_thread")]
async fn two_at_once_do_not_pass_the_limit() {
    let world = World::confirmed().await;
    let other = world
        .admin
        .send(Method::POST, SERVICES, Some(office("Other", "global")))
        .await;
    let other: Uuid = other.json()["id"].as_str().unwrap().parse().unwrap();
    let mine = world.ann.get(MINE).await.json();
    let second = mine["services"]
        .as_array()
        .unwrap()
        .iter()
        .find(|one| one["service"] == json!(other));
    let body = json!({ "service": other, "told": second.unwrap()["told"] });
    world.puts(TOLD, body).await;
    world.rule(json!({ "speak_characters": 60 })).await;
    let (pool, ann, now) = (world.pool(), world.setup.ann, Utc::now());
    for services in [[world.service, world.service], [world.service, other]] {
        sqlx::query("DELETE FROM voice_use")
            .execute(pool)
            .await
            .unwrap();
        // As the first is, when it has counted and is not done.
        let mut first = pool.begin().await.unwrap();
        sqlx::query("SELECT FROM users WHERE id = $1 FOR NO KEY UPDATE")
            .bind(ann)
            .execute(&mut *first)
            .await
            .unwrap();
        sqlx::query("INSERT INTO voice_use VALUES ($1, date_trunc('month', $2 AT TIME ZONE 'UTC'), $3, 40, 1)")
            .bind(ann).bind(now).bind(services[0]).execute(&mut *first).await.unwrap();
        let second = tokio::spawn({
            let pool = pool.clone();
            async move {
                counts::begin(&pool, ann, services[1], 40, now)
                    .await
                    .unwrap()
                    .err()
            }
        });
        let waits = async || -> bool {
            sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(pool)
            .await
            .unwrap()
        };
        let mut looks = 0;
        while !waits().await {
            looks += 1;
            assert!(
                looks < 500 && !second.is_finished(),
                "the second did not wait"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Nobody else is held up: another's, and what only refers to the person.
        let bob = add_user(pool, &format!("bob-{looks}-{}", services[1]), false, &[]).await;
        let of_bob = soon(counts::begin(pool, bob, world.service, 40, now))
            .await
            .unwrap();
        assert!(matches!(of_bob, Err(No::NotTold(_))));
        soon(world.setup.client(ann)).await;
        first.commit().await.unwrap();
        let no = soon(second).await.unwrap();
        assert!(matches!(no, Some(No::UsedUp)));
    }
    world.finish().await;
}

#[tokio::test]
async fn only_this_month_counts_and_is_kept() {
    let world = World::confirmed().await;
    let (pool, ann) = (world.pool(), world.setup.ann);
    let [january, february] =
        [1, 2].map(|month| Utc.with_ymd_and_hms(2027, month, 28, 23, 59, 59).unwrap());
    let begin = async |at| {
        let begun = counts::begin(pool, ann, world.service, 100, at)
            .await
            .unwrap();
        begun.unwrap_or_else(|_| panic!("refused"))
    };
    let used = async |at| counts::used(pool, ann, at).await.unwrap();
    let late = begin(january).await;
    let kept = begin(january).await;
    assert_eq!(used(january).await, 200);
    late.give_back().await.unwrap();
    assert_eq!(used(january).await, 100);
    begin(february).await;
    assert_eq!((used(january).await, used(february).await), (0, 100));
    // It goes to the month that it was counted for, which is over.
    kept.give_back().await.unwrap();
    assert_eq!(used(february).await, 100);

    // What was used of a service that is gone still counts.
    sqlx::query("DELETE FROM voice_services")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(used(february).await, 100);
    sqlx::query("DELETE FROM systems")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(ann)
        .execute(pool)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM voice_use")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    world.finish().await;
}

#[tokio::test]
async fn the_strictest_of_several_groups_counts() {
    let pool = common::test_db().await;
    let ann = add_user(&pool, "ann", false, &["a", "b"]).await;
    let [x, y, z] = [(); 3].map(|()| Uuid::new_v4());
    // Voices of services, which of them, and how many characters: of everybody, and of two
    // groups.
    type Part = (bool, Option<Vec<Uuid>>, i32);
    let cases: [(&[Part], Part); 6] = [
        (&[(true, None, 600)], (true, None, 600)),
        (
            &[(true, None, 600), (false, Some(vec![x]), 0)],
            (false, Some(vec![x]), 0),
        ),
        (
            &[
                (false, None, 1),
                (true, Some(vec![x, y]), 0),
                (true, Some(vec![y, z]), 600),
            ],
            (true, Some(vec![y]), 600),
        ),
        (
            &[
                (false, None, 1),
                (true, None, 700),
                (true, Some(vec![z]), 600),
            ],
            (true, Some(vec![z]), 600),
        ),
        (
            &[(false, None, 1), (true, None, 0), (false, None, 0)],
            (false, None, 0),
        ),
        (
            &[
                (true, None, 0),
                (true, Some(vec![x]), 5),
                (true, Some(vec![y]), 0),
            ],
            (true, Some(vec![]), 5),
        ),
    ];
    for (rules, (voices, services, characters)) in cases {
        sqlx::query("DELETE FROM voice_rules")
            .execute(&pool)
            .await
            .unwrap();
        for (group, rule) in [None, Some("a"), Some("b")].into_iter().zip(rules) {
            sqlx::query(
                "INSERT INTO voice_rules
                     (oidc_group, dictation, service_voices, services, speak_characters)
                 VALUES ($1, false, $2, $3, $4)",
            )
            .bind(group)
            .bind(rule.0)
            .bind(&rule.1)
            .bind(rule.2)
            .execute(&pool)
            .await
            .unwrap();
        }
        let rule = triple_c_web::voice::rule_of(&pool, ann).await.unwrap();
        assert_eq!(
            (rule.service_voices, rule.speak_characters),
            (voices, characters),
            "{rules:?}"
        );
        let services = services.map(|all| all.into_iter().collect());
        assert_eq!(rule.services, services, "{rules:?}");
    }
    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_key_never_comes_back_and_goes_only_where_it_was_entered_for() {
    let world = World::new().await;
    let path = format!("{SERVICES}/{}", world.service);
    let list = world.admin.get(SERVICES).await;
    assert!(!list.text().contains(KEY));
    let version = list.json()[0]["version"].clone();
    let changes = async |body: Value| world.admin.send(Method::PUT, &path, Some(body)).await;
    let mut body = office("Office", "eu");
    body.as_object_mut().unwrap().remove("key");
    body["version"] = version.clone();
    assert_eq!(changes(body.clone()).await.status, StatusCode::CONFLICT);
    body["region"] = "global".into();
    body["model"] = "eleven_v4".into();
    assert_eq!(changes(body.clone()).await.status, StatusCode::NO_CONTENT);
    // From what is not there any more.
    body["model"] = "eleven_v5".into();
    assert_eq!(changes(body).await.status, StatusCode::CONFLICT);
    let list = world.admin.get(SERVICES).await.json();
    assert_eq!(list[0]["model"], "eleven_v4");

    for (field, value) in [
        ("region", json!("evil.example.com")),
        ("region", json!("eu.example.com/")),
        ("kind", json!("aws")),
        ("kind", json!("other")),
        ("name", json!(" ")),
        ("model", json!("a b")),
        ("key", json!("with a blank")),
        ("key", json!("line\nbreak")),
        ("host", json!("evil.example.com")),
    ] {
        let mut body = office("Second", "global");
        body[field] = value.clone();
        let reply = world.admin.send(Method::POST, SERVICES, Some(body)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{field} {value}");
    }
    let mut none = office("Second", "global");
    none["key"] = Value::Null;
    let reply = world.admin.send(Method::POST, SERVICES, Some(none)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let twice = world
        .admin
        .send(Method::POST, SERVICES, Some(office("Office", "eu")))
        .await;
    assert_eq!(twice.status, StatusCode::CONFLICT);

    // Moved to another row, or another region, it does not open.
    let second = world
        .admin
        .send(Method::POST, SERVICES, Some(office("Second", "eu")))
        .await;
    let second = second.json()["id"].as_str().unwrap().to_owned();
    let test = async |id: &str| {
        world
            .admin
            .send(Method::POST, &format!("{SERVICES}/{id}/test"), None)
            .await
            .status
    };
    assert_eq!(test(&second).await, StatusCode::OK);
    sqlx::query(
        "UPDATE voice_services SET region = 'in', version = version + 1 WHERE name = 'Second'",
    )
    .execute(world.pool())
    .await
    .unwrap();
    assert_eq!(test(&second).await, StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::query("UPDATE voice_services SET version = version + 1, sealed = (SELECT sealed FROM voice_services WHERE name = 'Second') WHERE name = 'Office'").execute(world.pool()).await.unwrap();
    assert_eq!(
        test(&world.service.to_string()).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    let log = world.admin.get("/api/activity").await;
    assert!(
        log.text().contains("create_voice_service"),
        "{}",
        log.text()
    );
    assert!(!log.text().contains(KEY));
    let gone = world.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT);
    assert_eq!(
        world.admin.send(Method::DELETE, &path, None).await.status,
        StatusCode::NOT_FOUND
    );
    world.finish().await;
}

#[tokio::test]
async fn an_old_page_does_not_undo_what_it_does_not_know() {
    let world = World::new().await;
    world
        .rule(json!({ "speak_characters": 7, "services": [world.service] }))
        .await;
    world.rule(json!({ "dictation": true })).await;
    let now = world.admin.get("/api/admin/voice").await.json()["everybody"].clone();
    assert_eq!(now["service_voices"], true);
    assert_eq!(now["services"], json!([world.service]));
    assert_eq!(now["speak_characters"], 7);
    world.rule(json!({ "services": null })).await;
    let now = world.admin.get("/api/admin/voice").await.json()["everybody"].clone();
    assert_eq!(now["services"], Value::Null);
    for wrong in [json!(-1), json!(1.5), json!(4_000_000_000_u32)] {
        let body = json!({ "dictation": true, "speak_characters": wrong });
        let reply = world
            .admin
            .send(Method::PUT, "/api/admin/voice/everybody", Some(body))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    // For a new rule of a group nothing is allowed that costs something.
    let path = "/api/admin/voice/groups?group=dev";
    world
        .admin
        .send(Method::PUT, path, Some(json!({ "dictation": true })))
        .await;
    let group = world.admin.get("/api/admin/voice").await.json()["groups"][0].clone();
    assert_eq!(
        (&group["service_voices"], &group["speak_characters"]),
        (&json!(false), &json!(100_000))
    );
    world.finish().await;
}
