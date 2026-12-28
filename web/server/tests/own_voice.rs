//! Reading aloud with the voice of this installation's own server: who hears it without
//! choosing anything, what happens without it, and what admins see of its container.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{Method, Response, StatusCode};
use serde_json::{json, Value};
use triple_c_web::routes::router;
use triple_c_web::voice::own::{self, Own};
use triple_c_web::voice::speak::{Clients, SpeakTiming};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

mod common;

use common::aws::{self, Aws};
use common::https::Https;
use common::machine::until;
use common::terminals::Setup;
use common::tts::{Tts, TOKEN};
use common::{add_user, Client, Reply};

const MINE: &str = "/api/me/voice";
const ADMIN: &str = "/api/admin/voice";
const TRY: &str = "/api/voice/try";
const ENGLISH: &str = "I have fixed the error that made the test fail. The server waits now \
    until the answer is complete, and all of the tests pass.";
const SPANISH: &str = "He corregido el error que hac\u{ed}a fallar la prueba. Ahora el servidor \
    espera hasta que la respuesta est\u{e1} completa, y todas las pruebas pasan.";
const GERMAN: &str = "Ich habe den Fehler behoben, wegen dem der Test fehlschlug. Der Server \
    wartet jetzt, bis die Antwort vollst\u{e4}ndig ist, und alle Tests laufen durch.";

struct World {
    setup: Setup,
    tts: Tts,
    ann: Client,
    admin: Client,
    terminal: Uuid,
}

impl World {
    /// Nobody has set or chosen anything.
    async fn new() -> World {
        World::with(None).await
    }

    /// This service has the secret `token`.
    async fn with(token: Option<&str>) -> World {
        let tts = Tts::start().await;
        let own = tts.own(token);
        World::of(tts, own).await
    }

    async fn of(tts: Tts, own: Own) -> World {
        World::timed(tts, own, patient()).await
    }

    async fn timed(tts: Tts, own: Own, timing: SpeakTiming) -> World {
        let sts = common::aws::to_nobody().into();
        let clients = Clients::new(timing, sts, None).unwrap();
        World::by(tts, clients.with_own(Some(own))).await
    }

    async fn by(tts: Tts, clients: Clients) -> World {
        let clients = Arc::new(clients);
        let mut setup = Setup::empty(|state| state.voices = clients).await;
        let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
        (setup.system, setup.machine) = (system, Some(machine));
        let root = add_user(&setup.pool, "root", true, &[]).await;
        let (ann, admin) = (setup.ann().await, setup.client(root).await);
        World {
            setup,
            tts,
            ann,
            admin,
            terminal: Uuid::new_v4(),
        }
    }

    async fn posts(&self, path: &str, body: Value) -> Reply {
        self.ann.send(Method::POST, path, Some(body)).await
    }

    async fn reads(&self, answer: &str) -> Value {
        self.reads_as(answer, json!({})).await
    }

    async fn reads_as(&self, answer: &str, how: Value) -> Value {
        {
            let mut tmux = self.setup.fake.tmux();
            let terminal = self.terminal.to_string();
            tmux.answers.insert(terminal, answer.into());
        }
        let (system, terminal) = (self.setup.system.0, self.terminal);
        let path = format!("/api/systems/{system}/terminals/{terminal}/reading");
        let reply = self.posts(&path, how).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    async fn piece(&self, reading: &Value, number: usize) -> Reply {
        let id = reading["id"].as_str().unwrap();
        let path = format!("/api/voice/readings/{id}/{number}");
        self.posts(&path, json!({})).await
    }

    /// The voices that have spoken since this was asked last.
    async fn hears(&self, answer: &str) -> String {
        let read = self.reads(answer).await;
        let before = self.tts.spoken().len();
        let first = self.piece(&read, 0).await;
        assert_eq!(first.status, StatusCode::OK, "{read} {}", first.text());
        self.tts.spoken()[before].voice.clone()
    }

    async fn chooses(&self, speak: Value) -> Reply {
        let mut all = json!({ "voice": null, "states": ["done"] });
        for (name, value) in speak.as_object().unwrap() {
            all[name] = value.clone();
        }
        self.ann
            .send(Method::PUT, MINE, Some(json!({ "speak": all })))
            .await
    }

    async fn rule(&self, parts: Value) {
        let mut body = json!({ "dictation": false });
        for (name, value) in parts.as_object().unwrap() {
            body[name] = value.clone();
        }
        let path = "/api/admin/voice/everybody";
        let reply = self.admin.send(Method::PUT, path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    }

    async fn state(&self) -> Value {
        self.admin.get(ADMIN).await.json()["own"].clone()
    }

    async fn finish(self) {
        self.setup.finish().await;
    }
}

/// A slow machine may take its time for the list of voices.
fn patient() -> SpeakTiming {
    SpeakTiming {
        wait: Duration::from_secs(20),
        ..SpeakTiming::default()
    }
}

fn of_own(voice: &str) -> Value {
    json!({ "service": own::ID, "voice": voice })
}

fn trouble(reply: &Reply) -> (u16, String) {
    let code = reply.json()["code"].as_str().unwrap_or_default().to_owned();
    (reply.status.as_u16(), code)
}

#[tokio::test]
async fn whoever_has_chosen_nothing_hears_the_own_voice_and_is_asked_nothing() {
    let world = World::new().await;
    let read = world.reads(ENGLISH).await;
    assert_eq!(read["why"], Value::Null);
    assert_eq!(read["service"], own::NAME);
    // In short pieces, so that the first is there soon.
    assert_eq!(read["pieces"], 3);
    for number in 0..3 {
        let piece = world.piece(&read, number).await;
        assert_eq!(piece.status, StatusCode::OK, "{}", piece.text());
        assert_eq!(piece.headers["content-type"], "audio/mpeg");
    }
    let spoken = world.tts.spoken();
    let texts: Vec<&str> = spoken.iter().map(|one| one.text.as_str()).collect();
    assert_eq!(texts.join(" "), ENGLISH);
    assert!(spoken.iter().all(|one| one.voice == own::VOICE));
    let mine = world.ann.get(MINE).await.json();
    let own = json!({ "service": own::ID, "name": own::NAME, "voice": own::VOICE });
    assert_eq!(mine["own"], own);
    // It is none of those that cost, and nothing was counted.
    assert_eq!(mine["services"], json!([]));
    assert_eq!(mine["characters"]["used"], 0);
    let used = world.admin.get("/api/admin/voice/use").await.json();
    assert_eq!(used, json!([]));
    world.finish().await;
}

#[tokio::test]
async fn whoever_has_chosen_something_keeps_it() {
    let world = World::new().await;
    let device = json!({ "texts": [ENGLISH], "why": null });
    let of_device = json!({ "voice": { "name": "Samantha", "language": "en-US" } });
    for speak in [of_device, json!({ "on_device": true })] {
        let chosen = world.chooses(speak).await;
        assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text());
        assert_eq!(world.reads(ENGLISH).await, device);
    }
    assert_eq!(world.tts.lists(), 0);
    // Another one of this server.
    let chosen = world
        .chooses(json!({ "service": of_own("af_alloy") }))
        .await;
    assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text());
    assert_eq!(world.hears(ENGLISH).await, "af_alloy");
    // One reading by the device, whatever was chosen.
    let on_device = json!({ "on_device": true });
    assert_eq!(world.reads_as(ENGLISH, on_device).await, device);
    for wrong in ["am_nobody", "../x", ""] {
        let reply = world.chooses(json!({ "service": of_own(wrong) })).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{wrong}");
    }
    // Back to nothing.
    world.chooses(json!({})).await;
    assert_eq!(world.hears(ENGLISH).await, own::VOICE);
    world.finish().await;
}

#[tokio::test]
async fn an_answer_in_another_language_has_a_voice_of_that_or_goes_to_the_device() {
    let world = World::new().await;
    assert_eq!(world.hears(SPANISH).await, "ef_dora");
    let read = world.reads(GERMAN).await;
    let expected = json!({ "texts": [GERMAN], "why": null, "instead": "language",
                           "service": own::NAME });
    assert_eq!(read, expected);
    // Of another container, which has not the usual voice.
    let world = {
        world.finish().await;
        World::new().await
    };
    let only = json!({ "voices": [{ "id": "bf_emma", "name": "Emma", "language": "en-GB" }] });
    world.tts.has_voices(only);
    assert_eq!(world.hears(ENGLISH).await, "bf_emma");
    world.finish().await;
}

#[tokio::test]
async fn when_it_does_not_speak_the_device_does_and_says_why() {
    let world = World::new().await;
    let read = world.reads(ENGLISH).await;
    for (status, expected) in [(503, (503, "busy")), (500, (502, "refused"))] {
        world.tts.refuses(Some(status));
        let (status, code) = trouble(&world.piece(&read, 0).await);
        assert_eq!((status, code.as_str()), expected);
    }
    let path = format!(
        "/api/voice/readings/{}/1/texts",
        read["id"].as_str().unwrap()
    );
    let rest = world.posts(&path, json!({})).await.json();
    let rest: Vec<String> = serde_json::from_value(rest["texts"].clone()).unwrap();
    assert_eq!(rest.len(), 2);
    assert!(ENGLISH.ends_with(&rest.join(" ")), "{rest:?}");
    world.finish().await;

    // The container asks for a secret that this service has not.
    let world = World::new().await;
    world.tts.asks_for(Some(TOKEN));
    let read = world.reads(ENGLISH).await;
    let expected = json!({ "texts": [ENGLISH], "why": null, "instead": "key_refused",
                           "service": own::NAME });
    assert_eq!(read, expected);
    assert_eq!(world.tts.spoken(), []);
    world.finish().await;
}

/// It has one piece after the other made, so one that takes long says nothing of the next.
#[tokio::test]
async fn a_slow_piece_takes_it_from_nobody_else() {
    let tts = Tts::start().await;
    let own = tts.own(None);
    let timing = SpeakTiming {
        first: Duration::from_millis(300),
        first_own: Duration::from_secs(3),
        ..patient()
    };
    let world = World::timed(tts, own, timing).await;
    let read = world.reads(ENGLISH).await;
    // Longer than another service may take.
    world.tts.answers(false);
    let later = async {
        tokio::time::sleep(Duration::from_millis(900)).await;
        world.tts.answers(true);
    };
    let (piece, ()) = tokio::join!(world.piece(&read, 0), later);
    assert_eq!(piece.status, StatusCode::OK, "{}", piece.text());
    // Too long.
    world.tts.answers(false);
    let piece = world.piece(&read, 1).await;
    assert_eq!(trouble(&piece), (504, "slow".into()));
    let read = world.reads(ENGLISH).await;
    assert!(read["id"].is_string(), "{read}");
    world.tts.answers(true);
    assert_eq!(world.piece(&read, 0).await.status, StatusCode::OK);
    world.finish().await;
}

/// The page gives up later than the service does, or it would not say why.
#[test]
fn a_page_waits_for_as_long_as_a_piece_may_take() {
    let timing = SpeakTiming::default();
    assert!(timing.queue + timing.first_own < Duration::from_secs(70));
    let page = include_str!("../static/aloud.js");
    assert!(page.contains("const LONGEST_SOUND = 75 * 1000;"));
}

/// Only what cannot be reached at all is left alone for a while.
#[tokio::test]
async fn it_is_asked_again_at_once_unless_it_cannot_be_reached() {
    let world = World::new().await;
    world.tts.asks_for(Some(TOKEN));
    assert_eq!(world.reads(ENGLISH).await["instead"], "key_refused");
    world.tts.asks_for(None);
    assert_eq!(world.hears(ENGLISH).await, own::VOICE);
    world.finish().await;

    let tts = Tts::start().await;
    let nowhere = Url::parse("http://127.0.0.1:1").unwrap();
    let own = Own::new(&nowhere, None, None).unwrap();
    let world = World::of(tts, own).await;
    for _ in 0..2 {
        assert_eq!(world.reads(ENGLISH).await["instead"], "not_reached");
    }
    world.finish().await;
}

#[tokio::test]
async fn it_stands_in_for_a_device_without_voices() {
    let world = World::new().await;
    let voiceless = json!({ "no_voices": true });
    let samantha = json!({ "voice": { "name": "Samantha", "language": "en-US" } });
    for speak in [samantha, json!({ "on_device": true })] {
        world.chooses(speak).await;
        let read = world.reads_as(ENGLISH, voiceless.clone()).await;
        assert_eq!(read["instead"], "no_voices", "{read}");
        assert_eq!(read["service"], own::NAME);
        let spoken = world.piece(&read, 0).await;
        assert_eq!(spoken.status, StatusCode::OK, "{}", spoken.text());
    }
    let device = json!({ "on_device": true, "no_voices": true });
    assert!(world.reads_as(ENGLISH, device).await["id"].is_string());
    // What was chosen is there: nothing stands in for it.
    world
        .chooses(json!({ "service": of_own("af_alloy") }))
        .await;
    let read = world.reads_as(ENGLISH, voiceless.clone()).await;
    assert_eq!(read.get("instead"), None, "{read}");
    // One that is gone, and another that nobody has.
    world.rule(json!({ "own_voice": false })).await;
    let texts = json!([ENGLISH]);
    for speak in [json!({ "on_device": true }), json!({})] {
        world.chooses(speak).await;
        assert_eq!(
            world.reads_as(ENGLISH, voiceless.clone()).await["texts"],
            texts
        );
    }
    world.finish().await;
}

#[tokio::test]
async fn a_new_rule_of_a_group_takes_over_what_is_set_for_everybody() {
    let world = World::new().await;
    sqlx::query("UPDATE users SET groups = '{a}' WHERE id = $1")
        .bind(world.setup.ann)
        .execute(&world.setup.pool)
        .await
        .unwrap();
    let has_it = async || !world.ann.get(MINE).await.json()["own"].is_null();
    let set = async |body: Value| {
        let path = "/api/admin/voice/groups?group=a";
        let set = world.admin.send(Method::PUT, path, Some(body)).await;
        assert_eq!(set.status, StatusCode::NO_CONTENT, "{}", set.text());
    };
    world.rule(json!({ "own_voice": false })).await;
    set(json!({ "dictation": true, "reading": true })).await;
    assert!(!has_it().await);
    set(json!({ "dictation": true, "own_voice": true })).await;
    assert!(has_it().await);
    // From then on it stays as it is.
    set(json!({ "dictation": false })).await;
    assert!(has_it().await);
    world.finish().await;
}

#[tokio::test]
async fn a_shared_secret_lets_this_service_in() {
    let world = World::with(Some(TOKEN)).await;
    world.tts.asks_for(Some(TOKEN));
    assert_eq!(world.hears(ENGLISH).await, own::VOICE);
    assert_eq!(world.state().await["secret"], "good");
    world.finish().await;
}

#[tokio::test]
async fn who_leaves_or_is_forbidden_uses_nothing_of_it() {
    let world = World::new().await;
    // Whoever goes away is not worked for any more.
    let read = world.reads(ENGLISH).await;
    world.tts.answers(false);
    {
        let piece = world.piece(&read, 0);
        tokio::pin!(piece);
        let working = until(|| world.tts.working() == 1);
        tokio::select! {
            piece = &mut piece => panic!("{}", piece.text()),
            () = working => {}
        }
    }
    until(|| (world.tts.working(), world.tts.left()) == (0, 1)).await;
    world.tts.answers(true);

    world.rule(json!({ "own_voice": false })).await;
    let piece = world.piece(&read, 0).await;
    assert_eq!(trouble(&piece), (409, "gone".into()));
    let device = json!({ "texts": [ENGLISH], "why": null });
    assert_eq!(world.reads(ENGLISH).await, device);
    assert_eq!(world.ann.get(MINE).await.json()["own"], Value::Null);
    let tried = world.posts(TRY, of_own(own::VOICE)).await;
    assert_eq!(tried.status, StatusCode::NOT_FOUND);
    let list = format!("/api/voice/services/{}/voices", own::ID);
    assert_eq!(world.ann.get(&list).await.status, StatusCode::NOT_FOUND);
    // A page from before there was this does not know of it, and leaves it as it is.
    world.rule(json!({ "reading": true })).await;
    assert_eq!(world.reads(ENGLISH).await, device);

    world.rule(json!({ "own_voice": true })).await;
    assert_eq!(world.hears(ENGLISH).await, own::VOICE);
    let voices = world.ann.get(&list).await.json();
    assert_eq!(voices["voices"].as_array().unwrap().len(), 3);
    let tried = world.posts(TRY, of_own("af_alloy")).await.json();
    assert_eq!(world.piece(&tried, 0).await.status, StatusCode::OK);
    world.rule(json!({ "reading": false })).await;
    assert_eq!(world.piece(&tried, 0).await.status, StatusCode::FORBIDDEN);
    world.finish().await;
}

#[tokio::test]
async fn one_of_several_groups_is_enough_to_forbid_it() {
    let world = World::new().await;
    sqlx::query("UPDATE users SET groups = '{a,b}' WHERE id = $1")
        .bind(world.setup.ann)
        .execute(&world.setup.pool)
        .await
        .unwrap();
    world.rule(json!({ "own_voice": false })).await;
    // Theirs count instead of what is for everybody.
    for (group, own_voice, is_there) in [("a", true, true), ("b", false, false)] {
        sqlx::query(
            "INSERT INTO voice_rules (oidc_group, dictation, own_voice) VALUES ($1, false, $2)",
        )
        .bind(group)
        .bind(own_voice)
        .execute(&world.setup.pool)
        .await
        .unwrap();
        let mine = world.ann.get(MINE).await.json();
        assert_eq!(!mine["own"].is_null(), is_there, "{group}");
    }
    world.finish().await;
}

/// With Polly, whose AWS is in this process: what is so of one is not so of the other.
#[tokio::test]
async fn beside_a_voice_service_each_is_for_itself() {
    let (tts, aws) = (Tts::start().await, Aws::with_polly().await);
    let clients = Arc::into_inner(aws.voices(patient(), None)).unwrap();
    let own = tts.own(None);
    let world = World::by(tts, clients.with_own(Some(own))).await;
    let cloud_service = json!({ "kind": "polly", "name": "Cloud", "region": "us-west-2", "model": "neural",
                        "no_logging": false, "key": format!("{}:{}", aws::ID, aws::SECRET) });
    let path = "/api/admin/voice/services";
    let made = world
        .admin
        .send(Method::POST, path, Some(cloud_service.clone()))
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.text());
    let cloud = made.json()["id"].clone();
    world.rule(json!({ "service_voices": true })).await;
    let used = async || {
        let mine = world.ann.get(MINE).await.json();
        assert_eq!(mine["services"].as_array().unwrap().len(), 1, "{mine}");
        assert_eq!(mine["own"]["name"], own::NAME);
        mine["characters"]["used"].as_u64().unwrap()
    };

    // That there is one is no choice of it.
    assert_eq!(world.hears(ENGLISH).await, own::VOICE);
    assert_eq!((used().await, aws.said().len()), (0, 0));

    let of_cloud = json!({ "service": { "service": cloud, "voice": "Vicki" } });
    let chosen = world.chooses(of_cloud.clone()).await;
    assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text());
    // It is told where that goes, and this server does not read it instead.
    let untold = world.reads(ENGLISH).await;
    assert_eq!(untold["telling"]["name"], "Cloud", "{untold}");
    let telling = &world.ann.get(MINE).await.json()["services"][0];
    let told = json!({ "service": cloud, "told": telling["told"] });
    let agreed = world
        .ann
        .send(Method::PUT, "/api/me/voice/told", Some(told));
    assert_eq!(agreed.await.status, StatusCode::OK);
    let before = world.tts.spoken().len();
    let read = world.reads(ENGLISH).await;
    // Not in the short pieces of this server, and in no language that it looks for.
    assert_eq!(read["pieces"], 1, "{read}");
    assert_eq!(world.piece(&read, 0).await.status, StatusCode::OK);
    let characters = ENGLISH.chars().count() as u64;
    assert_eq!((used().await, aws.said().len()), (characters, 1));

    // If it fails, this server does not step in: the page offers the device.
    let read = world.reads(GERMAN).await;
    aws.refuses(Some((403, "AccessDeniedException")));
    let refused = world.piece(&read, 0).await;
    assert_eq!(trouble(&refused), (502, "no_access".into()));
    aws.refuses(None);
    assert_eq!(world.tts.spoken().len(), before);
    // Unless the device has no voices: then it goes on from there, if it speaks the language.
    let voiceless = json!({ "no_voices": true });
    let rest = format!(
        "/api/voice/readings/{}/0/texts",
        read["id"].as_str().unwrap()
    );
    let texts = world.posts(&rest, voiceless.clone()).await.json();
    assert_eq!(texts, json!({ "texts": [GERMAN] }));
    let read = world.reads(ENGLISH).await;
    let rest = format!(
        "/api/voice/readings/{}/0/texts",
        read["id"].as_str().unwrap()
    );
    let texts = world.posts(&rest, json!({})).await.json();
    assert_eq!(texts, json!({ "texts": [ENGLISH] }));
    world.rule(json!({ "own_voice": false })).await;
    let texts = world.posts(&rest, voiceless.clone()).await.json();
    assert_eq!(texts, json!({ "texts": [ENGLISH] }));
    world.rule(json!({ "own_voice": true })).await;
    let goes_on = world.posts(&rest, voiceless).await.json();
    assert_eq!(goes_on["service"], own::NAME, "{goes_on}");
    for number in 0..goes_on["pieces"].as_u64().unwrap() {
        let piece = world.piece(&goes_on, number as usize).await;
        assert_eq!(piece.status, StatusCode::OK, "{}", piece.text());
    }
    let spoken: Vec<String> = world.tts.spoken().into_iter().map(|one| one.text).collect();
    assert_eq!(spoken[before..].join(" "), ENGLISH);
    // Where that voice fails itself, it is not asked again.
    let rest = format!(
        "/api/voice/readings/{}/0/texts",
        goes_on["id"].as_str().unwrap()
    );
    let texts = world
        .posts(&rest, json!({ "no_voices": true }))
        .await
        .json();
    assert!(
        texts["id"].is_null() && texts["texts"].is_array(),
        "{texts}"
    );
    assert_eq!(used().await, characters);

    // Forbidding one leaves the other.
    world.rule(json!({ "own_voice": false })).await;
    assert!(world.reads(ENGLISH).await["id"].is_string());
    world.rule(json!({ "own_voice": true })).await;

    // On a device without voices this server reads for it, and says why.
    let voiceless = json!({ "no_voices": true });
    let mut other = cloud_service.clone();
    other["model"] = "generative".into();
    // The same key, so that nobody has to be told again.
    other.as_object_mut().unwrap().remove("key");
    let path = format!("{path}/{}", cloud.as_str().unwrap());
    let changed = world.admin.send(Method::PUT, &path, Some(other)).await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT, "{}", changed.text());
    aws.refuses(Some((403, "AccessDeniedException")));
    let read = world.reads_as(ENGLISH, voiceless.clone()).await;
    assert_eq!(read["instead"], "no_access", "{read}");
    assert_eq!(read["instead_of"], "Cloud");
    assert_eq!(read["service"], own::NAME);
    assert_eq!(world.piece(&read, 0).await.status, StatusCode::OK);
    aws.refuses(None);

    world
        .rule(json!({ "own_voice": true, "service_voices": false }))
        .await;
    let gone = world.reads(ENGLISH).await;
    assert_eq!(
        (&gone["instead"], &gone["id"]),
        (&json!("gone"), &Value::Null)
    );
    let gone = world.reads_as(ENGLISH, voiceless).await;
    assert_eq!(gone["instead"], "gone");
    assert!(gone["id"].is_string(), "{gone}");
    world.chooses(json!({})).await;
    assert_eq!(world.hears(ENGLISH).await, own::VOICE);
    world.finish().await;
}

#[tokio::test]
async fn one_piece_at_a_time_for_each_person() {
    let world = World::new().await;
    let read = world.reads(ENGLISH).await;
    world.tts.answers(false);
    let both = async { tokio::join!(world.piece(&read, 0), world.piece(&read, 1)) };
    let let_go = async {
        until(|| world.tts.working() == 1).await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(world.tts.spoken().len(), 1);
        world.tts.answers(true);
    };
    let ((one, other), ()) = tokio::join!(both, let_go);
    assert_eq!((one.status, other.status), (StatusCode::OK, StatusCode::OK));
    world.finish().await;
}

#[tokio::test]
async fn admins_see_what_it_is_connected_to_and_what_is_wrong() {
    let world = World::new().await;
    let state = world.state().await;
    let expected = json!({
        "is_set_up": true, "id": own::ID, "address": world.tts.url, "answers": true,
        "model": "kokoro", "is_old": false, "secret": "none", "at_once": 1, "threads": 2,
    });
    assert_eq!(state, expected);
    world.tts.asks_for(Some(TOKEN));
    assert_eq!(world.state().await["secret"], "wrong");
    let test = format!("{ADMIN}/services/{}/test", own::ID);
    let tested = async || world.admin.send(Method::POST, &test, None).await.json();
    let refused = json!({ "voices": null, "trouble": "key_refused", "why": null });
    assert_eq!(tested().await, refused);
    world.tts.asks_for(None);
    let works = json!({ "voices": 3, "has_more": false, "trouble": null, "why": null });
    assert_eq!(tested().await, works);
    assert_eq!(world.tts.spoken().len(), 1);
    // Another version, whose requests are others, and something that is no such container.
    world
        .tts
        .says_of_itself(json!({ "status": "ok", "model": "kokoro", "api": 2 }));
    assert_eq!(world.state().await["is_old"], true);
    world
        .tts
        .says_of_itself(json!({ "it": "is something else" }));
    let state = world.state().await;
    assert_eq!(
        (&state["answers"], &state["secret"]),
        (&json!(false), &Value::Null)
    );
    // Nobody but admins.
    assert_eq!(world.ann.get(ADMIN).await.status, StatusCode::FORBIDDEN);
    let reply = world.ann.send(Method::POST, &test, None).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    // It is no service that can be changed or removed.
    let path = format!("{ADMIN}/services/{}", own::ID);
    let reply = world.admin.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let body = json!({ "kind": "own", "name": "Mine", "region": "", "model": "",
                       "no_logging": false });
    let services = format!("{ADMIN}/services");
    let reply = world.admin.send(Method::POST, &services, Some(body)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.text());
    world.finish().await;

    // And one that is there, though this service has a secret and it asks for none.
    let world = World::with(Some(TOKEN)).await;
    assert_eq!(world.state().await["secret"], "not_asked");
    world.finish().await;
}

#[tokio::test]
async fn without_a_container_all_is_as_before() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    assert_eq!(ann.get(MINE).await.json()["own"], Value::Null);
    let tried = ann.send(Method::POST, TRY, Some(of_own(own::VOICE))).await;
    assert_eq!(tried.status, StatusCode::NOT_FOUND);
    let root = add_user(&setup.pool, "root", true, &[]).await;
    let root = setup.client(root).await;
    let shown = root.get(ADMIN).await.json();
    assert_eq!(shown["own"], json!({ "is_set_up": false }));
    assert_eq!(shown["everybody"]["own_voice"], true);
    setup.finish().await;
}

#[tokio::test]
async fn the_environment_says_where_it_is() {
    let pool = common::test_db().await;
    let tts = Tts::start().await;
    tts.asks_for(Some(TOKEN));
    let vars = [
        ("TCW_SPEECH_URL", tts.url.as_str()),
        ("TCW_SPEECH_TOKEN", TOKEN),
    ];
    let service = router(common::state_with(pool.clone(), &vars));
    let root = add_user(&pool, "root", true, &[]).await;
    let root = Client::signed_in(&service, &pool, root).await;
    let own = &root.get(ADMIN).await.json()["own"];
    assert_eq!(
        (&own["is_set_up"], &own["secret"]),
        (&json!(true), &json!("good"))
    );
    assert_eq!(
        root.get(MINE).await.json()["own"]["service"],
        json!(own::ID)
    );
    common::drop_test_db(pool).await;
}

/// On another machine, with a certificate of an authority of one's own: no other is taken.
#[tokio::test]
async fn only_the_authority_that_is_named_is_trusted() {
    let pool = common::test_db().await;
    let root = add_user(&pool, "root", true, &[]).await;
    let (https, other) = (Https::listen().await, Https::listen().await);
    let (url, ca) = (https.url.to_string(), https.ca.clone());
    https.serve(
        || false,
        async |_| {
            let health = json!({ "status": "ok", "model": "kokoro", "api": 1, "token": "none" });
            Ok(Response::new(health.to_string().into()))
        },
    );
    for (ca, is_trusted) in [
        (Some(ca), true),
        (Some(other.ca.clone()), false),
        (None, false),
    ] {
        let mut vars = vec![
            ("TCW_SPEECH_URL", url.as_str()),
            ("TCW_DICTATION_URL", &url),
        ];
        vars.extend(ca.as_deref().map(|ca| ("TCW_VOICE_CA", ca)));
        let service = router(common::state_with(pool.clone(), &vars));
        let root = Client::signed_in(&service, &pool, root).await;
        let shown = root.get(ADMIN).await.json();
        assert_eq!(shown["own"]["answers"], is_trusted);
        assert_eq!(shown["answers"], is_trusted);
    }
    common::drop_test_db(pool).await;
}

/// Prints how long each piece takes, and for how long it is heard.
#[tokio::test]
#[ignore = "needs the real container: TCW_LIVE_SPEECH_URL, and _TOKEN and _CA if it has them"]
async fn the_real_container_reads_an_answer() {
    let live = |name: &str| std::env::var(format!("TCW_LIVE_SPEECH_{name}")).ok();
    let url = Url::parse(&live("URL").unwrap()).unwrap();
    let token = live("TOKEN").map(Zeroizing::new);
    let ca = live("CA").map(|path| std::fs::read_to_string(path).unwrap());
    let own = Own::new(&url, token.as_ref(), ca.as_deref()).unwrap();
    let world = World::of(Tts::start().await, own).await;
    println!("{}", world.state().await);
    let read = world.reads(&format!("{ENGLISH} ").repeat(5)).await;
    let pieces = usize::try_from(read["pieces"].as_u64().unwrap()).unwrap();
    assert!(pieces > 5, "{read}");
    for number in 0..pieces {
        let began = Instant::now();
        let sound = world.piece(&read, number).await;
        assert_eq!(sound.status, StatusCode::OK, "{}", sound.text());
        assert_eq!(sound.headers["content-type"], "audio/mpeg");
        let took = began.elapsed().as_secs_f32();
        println!("piece {number}: {} bytes in {took:.2} s", sound.body.len());
        assert!(sound.body.len() > 5000);
    }
    let read = world.reads(SPANISH).await;
    assert_eq!(world.piece(&read, 0).await.status, StatusCode::OK);
    world.finish().await;
}
