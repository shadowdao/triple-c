//! Voice calls: the sound between a browser and the system, who may have it, and what ends it.
//! See also `src/calls/tests.rs`, and `web/calls/tests` for the real program.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;
use triple_c_web::hub::Hub;
use triple_c_web::systems::SystemId;
use triple_c_web::updates::door::{Leaf, Shut};
use triple_c_web::updates::in_use;
use uuid::Uuid;

mod common;

use common::add_user;
use common::calls::{allow, call, piece, record, says, sound_path, world, Voice};
use common::enrol::add_system;
use common::machine::{soon, until};
use common::terminals::{Browser, Fake, Setup};

const OVER: u16 = 4401;
const OFF: u16 = 4403;
const GONE: u16 = 4404;
const TOO_LONG: u16 = 4408;
const TAKEN: u16 = 4409;
const FAILED: u16 = 4502;
const LOST: u16 = 4503;
const FULL: u16 = 4513;

fn voice(setup: &Setup) -> Voice {
    setup.fake.tmux().voice.clone()
}

/// What the activity log has of calls, oldest first.
async fn log(setup: &Setup) -> Vec<(String, Value)> {
    let rows = triple_c_web::activity::list(&setup.pool, None, 200).await;
    let mut rows = rows.unwrap();
    rows.retain(|row| row.action.ends_with("_call") && row.target_id == Some(setup.system.0));
    rows.reverse();
    let each = rows.into_iter().map(|row| {
        assert_eq!(row.target_label.as_deref(), Some("box"));
        assert_eq!(row.actor_label, "ann@example.com");
        assert_eq!(row.result, "ok");
        (row.action, row.detail)
    });
    each.collect()
}

/// How the last call ended, once that is written down.
async fn how(setup: &Setup) -> String {
    soon(async {
        loop {
            let log = log(setup).await;
            if let Some((action, detail)) = log.last() {
                if action == "end_call" {
                    return detail["how"].as_str().unwrap().to_owned();
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
}

/// A person who calls from the terminal, and hears themselves.
async fn on_call(setup: &Setup, terminal: Uuid) -> Browser {
    let mut browser = call(setup, &setup.ann().await, terminal).await;
    browser.is_ready().await;
    browser.send(Message::binary(piece(9))).await;
    assert_eq!(browser.next().await, Some(Message::binary(piece(9))));
    browser
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_goes_both_ways_until_the_page_ends_it() {
    let (setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    // What is no whole piece is ignored, and so is what nobody knows.
    for size in [0, 1, 1918, 1922, 3840] {
        browser.send(Message::binary(vec![1; size])).await;
    }
    for word in ["", "[]", "{\"type\":\"ready\"}", "{\"type\":\"echo\"}"] {
        browser.send(Message::text(word)).await;
    }
    browser.says(json!({ "type": "echo", "at": 1234.5 })).await;
    assert_eq!(
        browser.hears().await,
        json!({ "type": "echo", "at": 1234.5 })
    );
    let voice = voice(&setup);
    voice.prints(says(json!({ "type": "users", "claude": 2, "others": 1 })));
    voice.prints(says(json!({ "type": "nonsense" })));
    voice.prints(record(1, &piece(3)));
    let users = json!({ "type": "users", "claude": 2, "others": 1 });
    assert_eq!(browser.hears().await, users);
    assert_eq!(browser.next().await, Some(Message::binary(piece(3))));
    assert_eq!(voice.lock().runs[0].pieces, 1);

    let started = json!({ "terminal": terminal });
    assert_eq!(log(&setup).await, [("start_call".into(), started)]);
    browser.says(json!({ "type": "end" })).await;
    assert_eq!(browser.over().await, (vec![], 1000));
    assert_eq!(voice.end(), (true, true));
    assert_eq!(how(&setup).await, "hung_up");
    let log = log(&setup).await;
    assert_eq!(log.len(), 2);
    assert_eq!(log[1].1["terminal"], json!(terminal));
    assert!(log[1].1["seconds"].is_u64());
    assert!(!setup.state.calls.is_on(setup.system));
    setup.finish().await;
}

/// Its page has been told goodbye, and does not wait for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_does_not_end_keeps_no_page() {
    let (setup, terminal) = world(|timing| timing.end = Duration::from_millis(200)).await;
    voice(&setup).lock().does_not_end = true;
    let mut browser = on_call(&setup, terminal).await;
    browser.says(json!({ "type": "end" })).await;
    assert_eq!(browser.over().await.1, 1000);
    until(|| voice(&setup).end() == (true, true)).await;
    setup.finish().await;
}

/// It has hung up and gone. The system must hear that all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_hangs_up_and_goes_has_hung_up() {
    let (setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    browser.says(json!({ "type": "end" })).await;
    drop(browser);
    until(|| voice(&setup).end() == (true, true)).await;
    assert_eq!(how(&setup).await, "hung_up");
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_may_call_until_an_admin_allows_it() {
    let (setup, terminal) = world(|_| {}).await;
    allow(&setup, false).await;
    let ann = setup.ann().await;
    let mut browser = call(&setup, &ann, terminal).await;
    assert_eq!(browser.over().await.1, OFF);
    assert!(voice(&setup).lock().runs.is_empty());
    assert_eq!(log(&setup).await, []);

    allow(&setup, true).await;
    let mut browser = on_call(&setup, terminal).await;
    allow(&setup, false).await;
    assert_eq!(browser.over().await.1, OFF);
    // Claude does not go on without the page.
    until(|| voice(&setup).end() == (true, true)).await;
    assert_eq!(how(&setup).await, "not_allowed");
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_calls_and_only_from_the_page() {
    let (setup, terminal) = world(|_| {}).await;
    let path = sound_path(&setup, terminal);
    let commands = setup.fake.tmux().commands.len();
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let root = add_user(&setup.pool, "root", true, &["admins"]).await;
    for user in [bob, root] {
        let client = setup.client(user).await;
        for path in [path.clone(), format!("{path}?rate=1")] {
            assert_eq!(setup.open(&client, &path).await.err(), Some(404));
        }
        // Nor through a system of their own.
        let own = add_system(&setup.pool, user, "own").await;
        let path = format!("/api/systems/{}/terminals/{terminal}/sound", own.0);
        let mut browser = setup.open(&client, &path).await.unwrap();
        assert_eq!(browser.over().await.1, LOST);
        for path in ["sound", "terminals"] {
            let path = format!("/api/systems/{}/{path}", setup.system.0);
            let status = client.get(&path).await.status;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    }
    let nobody = common::Client::anonymous(&setup.router);
    assert_eq!(setup.open(&nobody, &path).await.err(), Some(401));
    let ann = setup.ann().await;
    for origins in [
        &[][..],
        &["https://evil.example"],
        &["null"],
        &["http://tcw.example.com"],
    ] {
        let refused = setup.open_from(&ann, &path, origins).await;
        assert_eq!(refused.err(), Some(403), "{origins:?}");
    }
    for query in ["?rate=44100", "?rate=24000", "?rate="] {
        let refused = setup.open(&ann, &format!("{path}{query}")).await;
        assert_eq!(refused.err(), Some(400), "{query}");
    }
    assert_eq!(ann.get(&path).await.status, StatusCode::BAD_REQUEST);
    // The machine has not heard of any of this.
    assert_eq!(setup.fake.tmux().commands.len(), commands);
    assert!(voice(&setup).lock().runs.is_empty());
    let mut browser = setup.open(&ann, &format!("{path}?rate=48000")).await;
    browser.as_mut().ok().unwrap().is_ready().await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_ends_with_the_session() {
    let (setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    sqlx::query("DELETE FROM sessions")
        .execute(&setup.pool)
        .await
        .unwrap();
    assert_eq!(browser.over().await.1, OVER);
    until(|| voice(&setup).end() == (true, true)).await;
    assert_eq!(how(&setup).await, "signed_out");
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_ends_when_the_system_is_somebody_elses() {
    let (setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    sqlx::query("UPDATE systems SET owner_id = $1")
        .bind(bob)
        .execute(&setup.pool)
        .await
        .unwrap();
    assert_eq!(browser.over().await.1, GONE);
    until(|| voice(&setup).end() == (true, true)).await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_ends_with_its_terminal() {
    let (setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    let path = format!("{}/{terminal}", setup.path());
    let reply = setup.ann().await.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(browser.over().await.1, GONE);
    until(|| voice(&setup).end() == (true, true)).await;
    assert_eq!(how(&setup).await, "terminal_gone");

    let mut browser = call(&setup, &setup.ann().await, terminal).await;
    assert_eq!(browser.over().await.1, GONE);
    assert_eq!(voice(&setup).lock().runs.len(), 1);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_ends_with_its_system() {
    let (mut setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    let update = Leaf::Closed(Shut::Update);
    setup.state.hub.move_door(setup.system, update);
    assert_eq!(browser.over().await.1, 4423);
    assert_eq!(how(&setup).await, "system_lost");
    setup.state.hub.move_door(setup.system, Leaf::Open);
    let mut browser = on_call(&setup, terminal).await;
    setup.machine = None;
    assert_eq!(browser.over().await.1, LOST);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_is_still_starting_says_so() {
    let mut setup = Setup::empty(|_| {}).await;
    allow(&setup, true).await;
    let folder = tempfile::tempdir().unwrap();
    setup.fake.tmux().absent = Some(folder.path().into());
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    (setup.system, setup.machine) = (system, Some(machine));
    let mut browser = call(&setup, &setup.ann().await, Uuid::new_v4()).await;
    assert_eq!(browser.over().await.1, 4425);
    assert_eq!(log(&setup).await, []);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_stops_says_so() {
    let (mut setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    setup.stop.take().unwrap().send(()).unwrap();
    let (over, server) = tokio::join!(browser.over(), soon(&mut setup.server));
    server.unwrap();
    assert_eq!(over.1, 1001);
    assert_eq!(how(&setup).await, "service_stopped");
    // The page comes back to the next service, so the sound there waits for it.
    until(|| voice(&setup).end() == (false, true)).await;
    common::drop_test_db(setup.pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_call_of_a_person_takes_over() {
    let (setup, terminal) = world(|_| {}).await;
    let mut first = on_call(&setup, terminal).await;
    let mut second = on_call(&setup, terminal).await;
    assert_eq!(first.over().await.1, TAKEN);
    let voice = voice(&setup);
    // The new one has the sound of the old one, which must not end that.
    assert!(!voice.lock().runs[0]
        .told
        .contains(&json!({ "type": "end" })));
    assert!(voice.lock().runs[0].is_over && !voice.lock().runs[1].is_over);

    // One that cannot be takes nothing from anybody.
    let mut nowhere = call(&setup, &setup.ann().await, Uuid::new_v4()).await;
    assert_eq!(nowhere.over().await.1, GONE);
    second.send(Message::binary(piece(4))).await;
    assert_eq!(second.next().await, Some(Message::binary(piece(4))));
    assert!(setup.state.calls.is_on(setup.system));
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn there_are_ten_calls_at_most() {
    let (setup, terminal) = world(|timing| timing.takes_over = Duration::from_millis(100)).await;
    let mut others = Vec::new();
    for number in 0..10 {
        let user = add_user(&setup.pool, &format!("user{number}"), false, &[]).await;
        let fake = Fake::default();
        let (system, machine) = setup.system(user, "own", &fake).await;
        let terminal = Uuid::new_v4();
        fake.add(terminal);
        let path = format!("/api/systems/{}/terminals/{terminal}/sound", system.0);
        let client = setup.client(user).await;
        let mut browser = setup.open(&client, &path).await.unwrap();
        browser.confirms = false;
        browser.is_ready().await;
        others.push((browser, machine));
    }
    let mut browser = call(&setup, &setup.ann().await, terminal).await;
    assert_eq!(browser.over().await.1, FULL);
    assert_eq!(log(&setup).await, []);

    others.pop();
    // As soon as the service has seen that.
    soon(async {
        loop {
            let mut browser = call(&setup, &setup.ann().await, terminal).await;
            if let Some(Message::Text(_)) = browser.next().await {
                break;
            }
        }
    })
    .await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_call_lasts_for_ever() {
    let (setup, terminal) = world(|timing| timing.longest = Duration::from_millis(1500)).await;
    let mut browser = call(&setup, &setup.ann().await, terminal).await;
    assert_eq!(browser.over().await.1, TOO_LONG);
    until(|| voice(&setup).end() == (true, true)).await;
    assert_eq!(how(&setup).await, "too_long");
    setup.finish().await;
}

/// Its computer sleeps, or the way there is cut.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_that_is_gone_without_a_word_ends_the_call() {
    let (setup, terminal) = world(|timing| {
        timing.ping_every = Duration::from_millis(200);
        timing.silent = Duration::from_secs(2);
    })
    .await;
    let mut browser = on_call(&setup, terminal).await;
    // It says nothing for longer than that, but it answers pings.
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(3) {
        let _ = tokio::time::timeout(Duration::from_millis(100), browser.next()).await;
    }
    assert!(!voice(&setup).end().1);

    // Now nothing reads there, and so nothing answers.
    until(|| voice(&setup).end().1).await;
    // The program keeps the sound for a page that comes back.
    assert_eq!(voice(&setup).end(), (false, true));
    assert_eq!(how(&setup).await, "browser_lost");
    assert!(!setup.state.calls.is_on(setup.system));
    drop(browser);
    setup.finish().await;
}

/// The defaults end the program's input at the latest 20 s after the last sign of life, and hold
/// files back without a gap.
#[test]
fn the_usual_times_go_together() {
    let timing = triple_c_web::calls::CallTiming::default();
    assert!(2 * timing.ping_every < timing.silent);
    assert!(timing.silent <= Duration::from_secs(20));
    assert_eq!(timing.before, Duration::from_secs(1));
    assert!(2 * timing.hold_every < Duration::from_secs(5));
}

/// Files that are on their way have to be through first.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_begins_a_moment_after_files_are_held_back() {
    let (setup, terminal) = world(|timing| timing.before = Duration::from_secs(3)).await;
    let begun = Instant::now();
    let mut browser = call(&setup, &setup.ann().await, terminal).await;
    until(|| !voice(&setup).lock().runs.is_empty()).await;
    voice(&setup).prints(record(1, &piece(1)));
    assert!(setup.state.hub.is_busy(Uuid::new_v4(), setup.system));
    // The sound from before is not worth hearing any more.
    let first = browser.next().await.unwrap();
    assert!(first.is_text(), "{first:?}");
    assert!(begun.elapsed() >= Duration::from_secs(3));
    voice(&setup).prints(record(1, &piece(2)));
    assert_eq!(browser.next().await, Some(Message::binary(piece(2))));
    setup.finish().await;
}

/// Of everybody, but not on other systems. And nobody has to say that a call is over.
#[tokio::test(flavor = "multi_thread")]
async fn files_of_the_system_wait_as_long_as_there_is_a_call() {
    let (setup, terminal) = world(|timing| timing.hold_every = Duration::from_secs(2)).await;
    let other = add_system(&setup.pool, setup.ann, "other").await;
    let hub: &Hub = &setup.state.hub;
    let is_held = |system: SystemId| hub.is_busy(Uuid::new_v4(), system);
    assert!(!is_held(setup.system));
    let browser = on_call(&setup, terminal).await;
    let begun = Instant::now();
    // Longer than it lasts once it is said.
    while begun.elapsed() < Duration::from_secs(7) {
        assert!(is_held(setup.system), "after {:?}", begun.elapsed());
        assert!(!is_held(other) && !hub.is_busy(setup.ann, other));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(browser);
    until(|| !is_held(setup.system)).await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_is_told_why_there_is_no_sound() {
    let (setup, terminal) = world(|_| {}).await;
    let ann = setup.ann().await;
    for word in ["missing", "folder", "busy", "sound"] {
        let said = json!({ "type": "problem", "word": word });
        voice(&setup).lock().begins_with = Some(says(said.clone()));
        let mut browser = call(&setup, &ann, terminal).await;
        let (texts, code) = browser.over().await;
        assert_eq!(code, FAILED, "{word}");
        let texts: Vec<Value> = texts
            .iter()
            .map(|text| serde_json::from_str(text).unwrap())
            .collect();
        assert_eq!(texts, [said]);
        assert_eq!(how(&setup).await, "no_sound");
    }
    // What makes no sense is not told.
    for printed in [
        b"Traceback".to_vec(),
        record(1, b"short"),
        record(7, &piece(1)),
    ] {
        voice(&setup).lock().begins_with = Some(printed);
        let mut browser = call(&setup, &ann, terminal).await;
        assert_eq!(browser.over().await, (vec![], FAILED));
    }
    // Somebody has begun a call there without this service.
    let taken = json!({ "type": "problem", "word": "taken" });
    voice(&setup).lock().begins_with = Some(says(taken));
    let mut browser = call(&setup, &ann, terminal).await;
    assert_eq!(browser.over().await, (vec![], TAKEN));
    // It just ends.
    voice(&setup).lock().begins_with = None;
    let mut browser = on_call(&setup, terminal).await;
    voice(&setup).prints(vec![]);
    assert_eq!(browser.over().await, (vec![], FAILED));
    setup.finish().await;
}

/// Somebody who only talks and never types would be signed out otherwise.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_talks_is_there() {
    let (setup, terminal) = world(|_| {}).await;
    let mut browser = on_call(&setup, terminal).await;
    let long_ago = "UPDATE sessions SET last_seen_at = now() - interval '1 hour'";
    sqlx::query(long_ago).execute(&setup.pool).await.unwrap();
    let is_seen = async || -> bool {
        let recent = "SELECT bool_or(last_seen_at > now() - interval '30 minutes') FROM sessions";
        sqlx::query_scalar(recent)
            .fetch_one(&setup.pool)
            .await
            .unwrap()
    };
    // Sound alone is no sign of a person: a page can be forgotten.
    for _ in 0..20 {
        browser.send(Message::binary(piece(1))).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!is_seen().await);
    browser.says(json!({ "type": "used" })).await;
    soon(async {
        while !is_seen().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    setup.finish().await;
}

/// An update waits for its end, and says why.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_is_work() {
    let (setup, terminal) = world(|_| {}).await;
    let words = async || -> Vec<String> {
        let work = in_use::look(&setup.state, setup.system).await.unwrap();
        work.iter().map(|work| work.sentence()).collect()
    };
    let said = "Somebody is in a voice call.".to_owned();
    assert!(!words().await.contains(&said));
    let _browser = on_call(&setup, terminal).await;
    assert!(words().await.contains(&said));
    setup.finish().await;
}

fn sound_of(setup: &Setup) -> String {
    format!("/api/systems/{}/sound", setup.system.0)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_asks_whether_a_system_has_what_calls_need() {
    let (setup, _) = world(|_| {}).await;
    let ann = setup.ann().await;
    let path = sound_of(&setup);
    let prints = |text: &str, code: i64| voice(&setup).lock().installer = Some((text.into(), code));
    prints(
        "state failed remove\npackage libfoo\npackage <b>\nmore x\n",
        3,
    );
    let look = ann.get(&path).await;
    assert_eq!(look.status, StatusCode::OK, "{}", look.text());
    let sound = json!({
        "state": "failed", "reason": "remove", "packages": ["libfoo"], "goes": null, "own": [],
    });
    let expected = json!({ "allowed": true, "reason": null, "sound": sound });
    assert_eq!(look.json(), expected);
    prints("state elsewhere\ngoes hw\nown /home/claude/.asoundrc\n", 4);
    let sound = &ann.get(&path).await.json()["sound"];
    assert_eq!(sound["state"], "elsewhere");
    assert_eq!(sound["goes"], "hw");
    assert_eq!(sound["own"], json!(["~/.asoundrc"]));
    prints("state failed space\n", 0);
    assert_eq!(ann.get(&path).await.json()["sound"]["reason"], "space");
    for (text, code) in [("", 0), ("<b>\n", 0), ("state ready\n", 1)] {
        prints(text, code);
        assert_eq!(ann.get(&path).await.status, StatusCode::SERVICE_UNAVAILABLE);
    }

    // The system is asked nothing if it does not matter.
    let asked = voice(&setup).lock().asked.len();
    allow(&setup, false).await;
    let look = ann.get(&path).await.json();
    assert_eq!(look["allowed"], false);
    assert_eq!(look["sound"], Value::Null);
    assert!(look["reason"].as_str().unwrap().contains("admin"));
    let refused = ann.send(Method::POST, &path, Some(json!({}))).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(voice(&setup).lock().asked.len(), asked);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_has_it_installed() {
    let (setup, _) = world(|_| {}).await;
    let ann = setup.ann().await;
    let path = sound_of(&setup);
    let installed = async || -> Vec<(String, Option<Uuid>)> {
        let rows = triple_c_web::activity::list(&setup.pool, None, 200).await;
        let rows = rows.unwrap().into_iter();
        rows.filter(|row| row.action == "install_sound")
            .map(|row| (row.actor_label, row.target_id))
            .collect()
    };
    for (state, count) in [("none", 1), ("installing", 1), ("ready", 1), ("failed", 2)] {
        voice(&setup).lock().installer = Some((format!("state {state}\n"), 0));
        voice(&setup).lock().asked.clear();
        let reply = ann.send(Method::POST, &path, None).await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{}", reply.text());
        assert_eq!(reply.json()["sound"]["state"], state);
        assert_eq!(voice(&setup).lock().asked, ["look", "open"]);
        // Only what may change something is written down.
        let expected = vec![("ann@example.com".to_owned(), Some(setup.system.0)); count];
        assert_eq!(installed().await, expected, "{state}");
    }
    setup.finish().await;
}
