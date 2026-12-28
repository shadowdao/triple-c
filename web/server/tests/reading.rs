//! Reading aloud with voices of the device: who may, which device speaks, what is said by
//! itself, and what the page gets of an answer.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::task::JoinHandle;
use triple_c_web::reports::{self, ReportTiming};
use triple_c_web::settings::Values;
use triple_c_web::voice::speak::SpeakTiming;
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::elevenlabs::{ElevenLabs, ANNA, KEY};
use common::machine::soon;
use common::terminals::Setup;
use common::tts::Tts;
use common::{add_user, Client, ALL_AREAS};

const MARKER: &str = "heron";
const MINE: &str = "/api/me/voice";
const SPEAKER: &str = "/api/me/voice/speaker";
const NEWS: &str = "/api/voice/announcements";

struct World {
    setup: Setup,
    looks: JoinHandle<()>,
    ann: Client,
    /// The device that speaks.
    desk: Uuid,
}

impl World {
    async fn new() -> World {
        World::with(|_| {}).await
    }

    /// `change` has the last word on the service's state.
    async fn with(change: impl FnOnce(&mut AppState)) -> World {
        let timing = ReportTiming {
            often: Duration::from_millis(50),
            seldom: Duration::from_millis(50),
            longest: Duration::from_millis(100),
            tick: Duration::from_millis(20),
            ..ReportTiming::default()
        };
        let mut setup = Setup::empty(|state| {
            state.report_timing = timing;
            change(state);
        })
        .await;
        let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
        (setup.system, setup.machine) = (system, Some(machine));
        let looks = reports::run(setup.state.clone(), setup.state.stopping.clone());
        let looks = tokio::spawn(looks);
        let (ann, desk) = (setup.ann().await, Uuid::new_v4());
        let world = World {
            setup,
            looks,
            ann,
            desk,
        };
        assert_eq!(world.claims(desk, true).await, StatusCode::NO_CONTENT);
        world
    }

    async fn claims(&self, device: Uuid, speaks: bool) -> StatusCode {
        let body = json!({ "device": device, "speaks": speaks });
        self.ann.send(Method::PUT, SPEAKER, Some(body)).await.status
    }

    fn path(&self, terminal: Uuid) -> String {
        let system = self.setup.system.0;
        format!("/api/systems/{system}/terminals/{terminal}/reading")
    }

    async fn reads(&self, terminal: Uuid) -> Value {
        let path = self.path(terminal);
        let reply = self.ann.send(Method::POST, &path, Some(json!({}))).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        reply.json()
    }

    /// Terminals in this state, each `ago` seconds, as the overview has them.
    async fn agents(&self, count: usize, says: Value) -> Vec<Value> {
        let news: Vec<Uuid> = (0..count).map(|_| Uuid::new_v4()).collect();
        for (n, id) in news.iter().enumerate() {
            let name = format!("tests {n}");
            self.setup.fake.add_agent(*id, &name, says.clone());
        }
        for _ in 0..1000 {
            let told = self.ann.get("/api/agents").await.json();
            let all = told["agents"].as_array().unwrap().iter();
            let own = all.filter(|one| news.iter().any(|id| one["terminal"] == json!(id)));
            let own: Vec<Value> = own
                .map(|one| {
                    json!({ "system": one["system"], "terminal": one["terminal"],
                             "change": one["change"], "state": one["state"] })
                })
                .collect();
            let is_known =
                |one: &Value| !["starting", "ready"].contains(&one["state"].as_str().unwrap());
            if own.len() == count && own.iter().all(is_known) {
                return own;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("they never were there");
    }

    async fn announces(&self, device: Uuid, of: &[Value]) -> common::Reply {
        let mut of = of.to_vec();
        for one in &mut of {
            one.as_object_mut().unwrap().remove("state");
        }
        let body = json!({ "device": device, "of": of });
        self.ann.send(Method::POST, NEWS, Some(body)).await
    }

    async fn is_told(&self, of: &[Value]) -> Vec<String> {
        let reply = self.announces(self.desk, of).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        serde_json::from_value(reply.json()["texts"].clone()).unwrap()
    }

    async fn rule(&self, group: Option<&str>, reading: bool) {
        rule(&self.setup.pool, group, reading).await;
    }

    async fn finish(self) {
        self.setup.state.stopping.cancel();
        soon(self.looks).await.unwrap();
        self.setup.finish().await;
    }
}

async fn rule(pool: &PgPool, group: Option<&str>, reading: bool) {
    sqlx::query(
        "INSERT INTO voice_rules (oidc_group, dictation, reading) VALUES ($1, false, $2)
         ON CONFLICT (oidc_group) DO UPDATE SET reading = $2",
    )
    .bind(group)
    .bind(reading)
    .execute(pool)
    .await
    .unwrap();
}

fn done(ago: i64) -> Value {
    json!({ "status": "idle", "hook": { "event": "Stop", "message": MARKER, "ago": ago } })
}

fn asks() -> Value {
    json!({ "status": "waiting", "waitingFor": "permission prompt" })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_is_given_as_it_is_spoken_and_kept_nowhere() {
    let world = World::new().await;
    let terminal = Uuid::new_v4();
    let none = json!({ "texts": [], "why": "none" });
    assert_eq!(world.reads(terminal).await, none);

    let answer =
        format!("## All **{MARKER}** checked\n\n```\nlet x;\n```\n\nThe password is moss.");
    let answers = |text: &str| {
        let mut tmux = world.setup.fake.tmux();
        tmux.answers.insert(terminal.to_string(), text.into());
    };
    answers(&answer);
    let before = world.setup.fake.tmux().commands.len();
    let read = world.reads(terminal).await;
    let expected =
        format!("All {MARKER} checked. Here is code. Something is left out that may be a secret.");
    assert_eq!(read, json!({ "texts": [expected], "why": null }));
    let asked = |commands: &[(String, Vec<String>)]| {
        let is_so =
            |(_, command): &&(String, Vec<String>)| command.contains(&"triple-c-said".into());
        commands.iter().filter(is_so).count()
    };
    let commands = world.setup.fake.tmux().commands[before..].to_vec();
    assert_eq!(asked(&commands), 1);

    let long = "One more sentence of it. ".repeat(600);
    answers(&long);
    let read = world.reads(terminal).await;
    let texts: Vec<String> = serde_json::from_value(read["texts"].clone()).unwrap();
    assert!(texts.len() > 10);
    assert_eq!(texts.join(" "), long.trim());

    for only_code in ["```\nx\n```", "| a |\n|---|"] {
        answers(only_code);
        let read = world.reads(terminal).await;
        assert_eq!(read, json!({ "texts": [], "why": "code" }));
    }
    // A system can say anything, also what is no text.
    answers("\u{0}\u{1b}[31m\u{fffd}");
    world.reads(terminal).await;

    answers(&answer);
    world.reads(terminal).await;
    let log: String =
        sqlx::query_scalar("SELECT coalesce(string_agg(a::text, ' '), '') FROM activity a")
            .fetch_one(&world.setup.pool)
            .await
            .unwrap();
    assert!(!log.contains(MARKER), "{log}");
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_has_an_answer_read() {
    let world = World::new().await;
    let terminal = Uuid::new_v4();
    {
        let mut tmux = world.setup.fake.tmux();
        tmux.answers.insert(terminal.to_string(), MARKER.into());
    }
    let root = add_user(&world.setup.pool, "root", true, &[]).await;
    let bob = add_user(&world.setup.pool, "bob", false, &[]).await;
    let path = world.path(terminal);
    for user in [root, bob] {
        let client = world.setup.client(user).await;
        let reply = client.send(Method::POST, &path, Some(json!({}))).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    // Not even a token of an admin's.
    let (router, pool) = (&world.setup.router, &world.setup.pool);
    let (_, program) = Client::program(router, pool, root, &ALL_AREAS).await;
    for path in [&*path, NEWS] {
        let reply = program.send(Method::POST, path, Some(json!({}))).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    let is_said = |command: &(String, Vec<String>)| command.1.contains(&"triple-c-said".into());
    assert!(!world.setup.fake.tmux().commands.iter().any(is_said));
    world.finish().await;
}

/// Whatever is still in the system, or on its way from there.
#[tokio::test(flavor = "multi_thread")]
async fn no_answer_is_read_where_messages_are_off() {
    let world = World::new().await;
    let terminal = Uuid::new_v4();
    let answers = |text: &str| {
        let mut tmux = world.setup.fake.tmux();
        tmux.answers.insert(terminal.to_string(), text.into());
    };
    answers(MARKER);
    let set = async |value: Value| {
        let mut settings = json!(Values::default());
        settings["agent_messages"] = value;
        let path = format!("/api/systems/{}/settings", world.setup.system.0);
        let body = json!({ "settings": settings });
        let reply = world.ann.send(Method::PUT, &path, Some(body)).await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    };
    assert_eq!(
        world.reads(terminal).await["texts"],
        json!([MARKER.to_owned() + "."])
    );
    set(json!(false)).await;
    let off = json!({ "texts": [], "why": "off" });
    let asked = || {
        let commands = &world.setup.fake.tmux().commands;
        let is_so =
            |(_, command): &&(String, Vec<String>)| command.contains(&"triple-c-said".into());
        commands.iter().filter(is_so).count()
    };
    let before = asked();
    assert_eq!(world.reads(terminal).await, off);
    assert_eq!(asked(), before, "the system was asked");
    set(json!(true)).await;

    // Turned off while the system is being asked.
    let (was_asked, go_on) = world.setup.fake.hold_answer();
    let turn_off = async {
        soon(was_asked).await.unwrap();
        set(json!(false)).await;
        go_on.send(()).unwrap();
    };
    let (read, ()) = tokio::join!(world.reads(terminal), turn_off);
    assert_eq!(read, off);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_state_is_said_and_never_a_word_of_claude() {
    let world = World::new().await;
    let told = world.agents(1, done(1)).await;
    let said = world.is_told(&told).await;
    assert_eq!(said, ["tests 0, on box: done."]);
    let asking = world.agents(1, asks()).await;
    let said = world.is_told(&asking).await;
    assert_eq!(said, ["tests 0, on box: Claude asks for permission."]);
    let failed = json!({ "status": "idle", "hook": { "event": "StopFailure", "kind": "rate_limit", "ago": 1 } });
    let failed = world.agents(1, failed).await;
    assert_eq!(world.is_told(&failed).await, ["tests 0, on box: failed."]);
    let works = json!({ "status": "busy", "hook": { "event": "UserPromptSubmit", "ago": 1 } });
    let works = world.agents(1, works).await;
    assert_eq!(world.is_told(&works).await, [""; 0]);

    // Only what the person wants to hear of.
    let speak = json!({ "speak": { "voice": null, "states": ["needs_you"] } });
    let reply = world.ann.send(Method::PUT, MINE, Some(speak)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let all = [told[0].clone(), asking[0].clone(), failed[0].clone()];
    let said = world.is_told(&all).await;
    assert_eq!(said, ["tests 0, on box: Claude asks for permission."]);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_voice_service_says_announcements_once_somebody_has_agreed() {
    let eleven = ElevenLabs::start().await;
    let voices = eleven.clients(SpeakTiming::default());
    let world = World::with(|state| state.voices = voices).await;
    let root = add_user(&world.setup.pool, "root", true, &[]).await;
    let root = world.setup.client(root).await;
    let service = json!({ "kind": "elevenlabs", "name": "Office", "region": "global",
                          "model": "any", "no_logging": false, "key": KEY });
    let path = "/api/admin/voice/services";
    let made = root.send(Method::POST, path, Some(service)).await.json();
    let rule = json!({ "dictation": false, "service_voices": true });
    let path = "/api/admin/voice/everybody";
    root.send(Method::PUT, path, Some(rule)).await;
    let service = json!({ "service": made["id"], "voice": ANNA });
    let speak = json!({ "voice": null, "states": ["done"], "service": service });
    let chosen = world
        .ann
        .send(Method::PUT, MINE, Some(json!({ "speak": speak })));
    assert_eq!(chosen.await.status, StatusCode::OK);
    let of = world.agents(1, done(5)).await;
    let texts = json!({ "texts": ["tests 0, on box: done."], "why": null });
    // Nobody is asked anything by an announcement.
    assert_eq!(world.announces(world.desk, &of).await.json(), texts);

    let told = world.ann.get(MINE).await.json()["services"][0]["told"].clone();
    let told = json!({ "service": made["id"], "told": told });
    let path = "/api/me/voice/told";
    world.ann.send(Method::PUT, path, Some(told)).await;
    let read = world.announces(world.desk, &of).await.json();
    assert_eq!((&read["pieces"], &read["texts"]), (&json!(1), &json!([])));
    let path = format!("/api/voice/readings/{}/0", read["id"].as_str().unwrap());
    let sound = world.ann.send(Method::POST, &path, None).await;
    assert_eq!(sound.status, StatusCode::OK);
    assert_eq!(eleven.texts(), ["tests 0, on box: done."]);
    // Nor does an announcement get lost if the voice service gives nothing.
    *eleven.refuses_list.lock().unwrap() = Some(500);
    let id = made["id"].as_str().unwrap();
    let renamed = json!({ "kind": "elevenlabs", "name": "Broken", "region": "global",
                          "model": "any", "no_logging": false });
    let path = format!("/api/admin/voice/services/{id}");
    let renamed = root.send(Method::PUT, &path, Some(renamed)).await;
    assert_eq!(renamed.status, StatusCode::NO_CONTENT);
    let mut instead = texts.clone();
    instead["instead"] = "refused".into();
    instead["service"] = "Broken".into();
    assert_eq!(world.announces(world.desk, &of).await.json(), instead);
    // Also here the device can do it instead.
    let body = json!({ "device": world.desk, "on_device": true, "of": [
        { "system": of[0]["system"], "terminal": of[0]["terminal"], "change": of[0]["change"] },
    ] });
    let reply = world.ann.send(Method::POST, NEWS, Some(body)).await;
    assert_eq!(reply.json(), texts);
    world.finish().await;
}

/// A device without voices has them said by this server, also while nobody has agreed to what
/// was chosen: an announcement asks nothing.
#[tokio::test(flavor = "multi_thread")]
async fn this_server_says_announcements_for_a_device_without_voices() {
    let (eleven, tts) = (ElevenLabs::start().await, Tts::start().await);
    let clients = Arc::into_inner(eleven.clients(SpeakTiming {
        wait: Duration::from_secs(20),
        ..SpeakTiming::default()
    }));
    let voices = Arc::new(clients.unwrap().with_own(Some(tts.own(None))));
    let world = World::with(|state| state.voices = voices).await;
    let root = add_user(&world.setup.pool, "root", true, &[]).await;
    let root = world.setup.client(root).await;
    let service = json!({ "kind": "elevenlabs", "name": "Office", "region": "global",
                          "model": "any", "no_logging": false, "key": KEY });
    let path = "/api/admin/voice/services";
    let made = root.send(Method::POST, path, Some(service)).await.json();
    let rule = json!({ "dictation": false, "service_voices": true });
    let path = "/api/admin/voice/everybody";
    root.send(Method::PUT, path, Some(rule)).await;
    let of = world.agents(1, done(5)).await;
    let news = json!({ "device": world.desk, "no_voices": true, "of": [
        { "system": of[0]["system"], "terminal": of[0]["terminal"], "change": of[0]["change"] },
    ] });
    let office = json!({ "service": made["id"], "voice": ANNA });
    for service in [Value::Null, office] {
        let speak = json!({ "voice": null, "states": ["done"], "on_device": true,
                            "service": service });
        let chosen = json!({ "speak": speak });
        let chosen = world.ann.send(Method::PUT, MINE, Some(chosen)).await;
        assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text());
        let said = world.ann.send(Method::POST, NEWS, Some(news.clone())).await;
        let said = said.json();
        assert_eq!(said["instead"], "no_voices", "{said}");
        assert_eq!((&said["pieces"], &said["texts"]), (&json!(1), &json!([])));
        let path = format!("/api/voice/readings/{}/0", said["id"].as_str().unwrap());
        let sound = world.ann.send(Method::POST, &path, None).await;
        assert_eq!(sound.status, StatusCode::OK);
        assert_eq!(tts.spoken().pop().unwrap().text, "tests 0, on box: done.");
    }
    assert_eq!(eleven.texts(), [""; 0]);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_announcement_is_made_of_what_the_service_knows() {
    let world = World::new().await;
    let new = world.agents(3, done(1)).await;
    assert_eq!(world.is_told(&new).await.len(), 3);
    // More than three are one sentence.
    let more = world.agents(2, asks()).await;
    let all: Vec<Value> = new.iter().chain(&more).cloned().collect();
    let said = world.is_told(&all).await;
    assert_eq!(said, ["5 terminals need you, or are done."]);
    // The same again and again is one.
    let again = vec![new[0].clone(); 200];
    assert_eq!(world.is_told(&again).await.len(), 1);

    // What is over, or never was.
    let mut over = new[0].clone();
    over["change"] = json!(new[0]["change"].as_i64().unwrap() - 1);
    let mut unknown = new[0].clone();
    unknown["terminal"] = json!(Uuid::new_v4());
    let mut other = new[0].clone();
    other["system"] = json!(Uuid::new_v4());
    assert_eq!(world.is_told(&[over, unknown, other]).await, [""; 0]);
    // What is old: the page was asleep.
    let old = world.agents(1, done(600)).await;
    assert_eq!(world.is_told(&old).await, [""; 0]);

    // Somebody else's.
    let bob = add_user(&world.setup.pool, "bob", false, &[]).await;
    let bob = world.setup.client(bob).await;
    let device = json!({ "device": world.desk, "speaks": true });
    let claimed = bob.send(Method::PUT, SPEAKER, Some(device)).await;
    assert_eq!(claimed.status, StatusCode::NO_CONTENT);
    let one = json!({ "system": new[0]["system"], "terminal": new[0]["terminal"],
                      "change": new[0]["change"] });
    let body = json!({ "device": world.desk, "of": [one.clone()] });
    let reply = bob.send(Method::POST, NEWS, Some(body)).await;
    assert_eq!(reply.json(), json!({ "texts": [], "why": null }));

    // Nothing else can be said by it.
    for wrong in [
        json!({ "device": world.desk, "of": [one.clone()], "text": MARKER }),
        json!({ "device": world.desk, "of": vec![one.clone(); 201] }),
        json!({ "device": world.desk }),
        json!({ "of": [one] }),
    ] {
        let reply = world.ann.send(Method::POST, NEWS, Some(wrong)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_somebody_has_before_them_is_not_said() {
    let world = World::new().await;
    let new = world.agents(2, done(1)).await;
    assert_eq!(world.is_told(&new).await.len(), 2);
    let place = |one: &Value| {
        let [system, terminal] = ["system", "terminal"].map(|of| one[of].as_str().unwrap());
        format!("{system}/{terminal}")
    };
    // Whichever device it is.
    let request = world.ann.request(Method::GET, "/api/agents");
    let request = request.header("x-in-front", place(&new[0]));
    let request = request.body(axum::body::Body::empty()).unwrap();
    let reply = common::send(&world.setup.router, request).await;
    assert_eq!(reply.status, StatusCode::OK);
    let left = &new[1..];
    assert_eq!(world.is_told(&new).await, world.is_told(left).await);
    assert_eq!(world.is_told(left).await.len(), 1);
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_device_that_speaks_gets_announcements() {
    let world = World::new().await;
    let new = world.agents(1, done(1)).await;
    let phone = Uuid::new_v4();
    let speaks = async |device: Uuid| {
        let path = format!("{MINE}?device={device}");
        world.ann.get(&path).await.json()["speaks"].clone()
    };
    let elsewhere = json!({ "texts": [], "why": "elsewhere" });
    assert_eq!(world.announces(phone, &new).await.json(), elsewhere);
    assert_eq!(
        (speaks(world.desk).await, speaks(phone).await),
        (json!("here"), json!("elsewhere"))
    );
    assert_eq!(world.ann.get(MINE).await.json()["speaks"], "elsewhere");

    assert_eq!(world.claims(phone, true).await, StatusCode::NO_CONTENT);
    assert_eq!(world.announces(world.desk, &new).await.json(), elsewhere);
    let said = world.announces(phone, &new).await.json();
    assert_eq!(said["texts"].as_array().unwrap().len(), 1);
    // The other one is switched off after that: this one goes on.
    assert_eq!(
        world.claims(world.desk, false).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(speaks(phone).await, "here");
    assert_eq!(world.claims(phone, false).await, StatusCode::NO_CONTENT);
    assert_eq!(speaks(phone).await, "nowhere");
    assert_eq!(world.announces(phone, &new).await.json(), elsewhere);
    for wrong in [
        json!({}),
        json!({ "device": "x", "speaks": true }),
        json!({ "device": phone }),
    ] {
        let reply = world.ann.send(Method::PUT, SPEAKER, Some(wrong)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switched_off_there_is_nothing_to_hear() {
    let world = World::new().await;
    let new = world.agents(1, done(1)).await;
    let terminal = Uuid::new_v4();
    let is_open = async |is_open: bool| {
        let mine = world.ann.get(MINE).await.json();
        assert_eq!(mine["reading"], is_open);
        let status = match is_open {
            true => StatusCode::OK,
            false => StatusCode::FORBIDDEN,
        };
        assert_eq!(world.announces(world.desk, &new).await.status, status);
        let path = world.path(terminal);
        let reply = world.ann.send(Method::POST, &path, Some(json!({}))).await;
        assert_eq!(reply.status, status);
        let claimed = world.claims(world.desk, true).await;
        assert_eq!(claimed == StatusCode::NO_CONTENT, is_open);
        // It can always be switched off here.
        if !is_open {
            assert_eq!(
                world.claims(Uuid::new_v4(), false).await,
                StatusCode::NO_CONTENT
            );
        }
    };
    // Allowed at first.
    is_open(true).await;
    world.rule(None, false).await;
    is_open(false).await;
    let of_groups = "UPDATE users SET groups = '{staff,ops}' WHERE id = $1";
    sqlx::query(of_groups)
        .bind(world.setup.ann)
        .execute(&world.setup.pool)
        .await
        .unwrap();
    // A group's rule counts instead, and off wins among them.
    world.rule(Some("staff"), true).await;
    is_open(true).await;
    world.rule(Some("ops"), false).await;
    is_open(false).await;
    world.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_and_states_are_remembered_for_the_person() {
    let world = World::new().await;
    let mine = async || world.ann.get(MINE).await.json();
    // A page from before there were voice services leaves that out.
    let with_service = |mut speak: Value| {
        speak["service"] = Value::Null;
        speak
    };
    let all = json!({ "voice": null, "states": ["done", "needs_you", "failed"] });
    assert_eq!(mine().await["speak"], with_service(all.clone()));
    let choose = async |body: Value| world.ann.send(Method::PUT, MINE, Some(body)).await;
    let voice = json!({ "name": "Anna (made up)", "language": "de-DE" });
    for speak in [
        json!({ "voice": voice, "states": ["done"] }),
        json!({ "voice": null, "states": [] }),
        all,
    ] {
        let reply = choose(json!({ "speak": speak })).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let speak = with_service(speak);
        assert_eq!(reply.json()["speak"], speak);
        assert_eq!(mine().await["speak"], speak);
        assert_eq!(mine().await["language"], Value::Null);
    }
    // One does not change the other.
    let kept = with_service(json!({ "voice": voice, "states": ["failed"] }));
    choose(json!({ "speak": kept })).await;
    let reply = choose(json!({ "language": "de" })).await;
    assert_eq!(
        (&reply.json()["language"], &reply.json()["speak"]),
        (&json!("de"), &kept)
    );
    let speak =
        |voice: Value, states: Value| json!({ "speak": { "voice": voice, "states": states } });
    for wrong in [
        json!({}),
        json!({ "speak": null }),
        speak(json!({ "name": "x" }), json!([])),
        speak(json!({ "name": "", "language": "de" }), json!([])),
        speak(
            json!({ "name": "x".repeat(201), "language": "de" }),
            json!([]),
        ),
        speak(json!({ "name": "a\nb", "language": "de" }), json!([])),
        speak(
            json!({ "name": "x", "language": "x".repeat(36) }),
            json!([]),
        ),
        speak(
            json!({ "name": "x", "language": "de", "text": "x" }),
            json!([]),
        ),
        speak(Value::Null, json!(["working"])),
        speak(Value::Null, Value::Null),
    ] {
        let reply = choose(wrong.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{wrong}");
    }
    let mine = mine().await;
    assert_eq!((&mine["language"], &mine["speak"]), (&json!("de"), &kept));
    assert_eq!(world.claims(world.desk, true).await, StatusCode::NO_CONTENT);
    assert_eq!(world.ann.get(MINE).await.json()["speak"], kept);
    world.finish().await;
}

/// A page asks by itself, so a tab with a fault must not ask without end.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_spoken_is_limited() {
    let world = World::new().await;
    for n in 0..60 {
        let status = match n % 2 {
            0 => world.announces(world.desk, &[]).await.status,
            _ => {
                let path = world.path(Uuid::new_v4());
                world
                    .ann
                    .send(Method::POST, &path, Some(json!({})))
                    .await
                    .status
            }
        };
        assert_eq!(status, StatusCode::OK, "{n}");
    }
    let reply = world.announces(world.desk, &[]).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    world.finish().await;
}
