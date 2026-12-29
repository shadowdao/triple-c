//! Waking the computer of a backend: whether it is up is asked from the system, and a helper
//! sends the packet. What the helper does itself is in `src/wake/helper.rs`.

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use uuid::Uuid;

mod common;

use common::sign_in::entries;
use common::terminals::{Fake, Setup};
use common::{add_user, config_with, Client, Reply};

const MAC: &str = "00:00:5e:00:53:01";
const ADDRESS: &str = "http://192.0.2.7:11434/v1";

/// Stands for the helper: says `answer` to all, and keeps what it was asked.
struct Helper {
    place: TempDir,
    asked: Arc<Mutex<Vec<String>>>,
    answer: Arc<Mutex<&'static str>>,
}

impl Helper {
    fn new() -> Helper {
        let place = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(place.path().join("wake.sock")).unwrap();
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let answer = Arc::new(Mutex::new("sent"));
        let (keeps, says) = (asked.clone(), answer.clone());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut line = [0; 100];
                let length = stream.read(&mut line).await.unwrap();
                let line = String::from_utf8(line[..length].to_vec()).unwrap();
                keeps.lock().unwrap().push(line);
                let says = format!("{}\n", says.lock().unwrap());
                let _ = stream.write_all(says.as_bytes()).await;
            }
        });
        Helper {
            place,
            asked,
            answer,
        }
    }

    fn asked(&self) -> usize {
        let asked = self.asked.lock().unwrap();
        assert!(
            asked.iter().all(|line| *line == format!("{MAC}\n")),
            "{asked:?}"
        );
        asked.len()
    }
}

/// Ann's connected system, in a service that can wake.
async fn set_up(socket: Option<&Path>) -> Setup {
    let settings = socket.map(|socket| ("TCW_WAKE_SOCKET", socket.to_str().unwrap()));
    let config = config_with(settings.as_slice()).unwrap();
    let mut setup = Setup::empty(|state| state.config = Arc::new(config)).await;
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    (setup.system, setup.machine) = (system, Some(machine));
    setup
}

/// What must never leave the service for a look.
const KEY: &str = "not-a-real-key";

async fn add(by: &Client, name: &str, scope: &str, mac: Option<&str>) -> Uuid {
    let body = json!({ "scope": scope, "kind": "ollama", "name": name, "address": ADDRESS,
        "model": "m", "mac_address": mac, "key": KEY });
    let reply = by.send(Method::POST, "/api/backends", Some(body)).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
    serde_json::from_value(reply.json()["id"].clone()).unwrap()
}

async fn wake(by: &Client, setup: &Setup, body: Value) -> Reply {
    let path = format!("/api/systems/{}/backend/wake", setup.system.0);
    by.send(Method::POST, &path, Some(body)).await
}

async fn said(by: &Client, setup: &Setup, body: Value) -> Value {
    let reply = wake(by, setup, body).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    reply.json()
}

fn state(name: &str) -> Value {
    json!({ "state": name, "problem": null })
}

fn curl_says(fake: &Fake, code: &'static str, exit: i64) {
    fake.tmux().server = Some((code, exit));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backend_is_woken_until_it_answers_to_the_system() {
    let helper = Helper::new();
    let setup = set_up(Some(&helper.place.path().join("wake.sock"))).await;
    let ann = setup.ann().await;
    let own = add(&ann, "Mine", "user", Some(MAC)).await;
    let listed = ann.get("/api/backends").await.json();
    assert_eq!(listed[0]["can_wake"], true);
    // It is the system's: nobody need say which.
    let path = format!("/api/systems/{}/backend", setup.system.0);
    let body = json!({ "backend_id": own });
    let reply = ann.send(Method::PUT, &path, Some(body)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);

    curl_says(&setup.fake, "000", 28);
    for count in 1..=3 {
        assert_eq!(said(&ann, &setup, json!({})).await, state("silent"));
        assert_eq!(helper.asked(), count);
    }
    // The agent does not count it as a use, or a page would keep the system running.
    {
        let tmux = setup.fake.tmux();
        let is_look = |(_, command): &&(String, Vec<String>)| command.iter().any(|w| w == "curl");
        let looks: Vec<_> = tmux.commands.iter().filter(is_look).collect();
        assert_eq!((looks.len(), tmux.looks.1), (3, 3));
        // Neither the key nor the hardware address goes to the system, and so to nobody there.
        let given = format!("{:?} {:?}", tmux.commands, tmux.environments);
        assert!(!given.contains(KEY) && !given.contains(MAC), "{given}");
    }
    // An answer is one, whatever it says.
    for code in ["401", "404", "200"] {
        curl_says(&setup.fake, code, 0);
        assert_eq!(said(&ann, &setup, json!({})).await, state("answers"));
    }
    assert_eq!(helper.asked(), 3);
    assert_eq!(setup.fake.tmux().asked_servers, [ADDRESS; 6]);
    // It is in the log once, not at each look.
    let logged = entries(&setup.pool).await;
    let woken: Vec<_> = logged
        .iter()
        .filter(|e| e.action == "wake_backend")
        .collect();
    assert_eq!(woken.len(), 1);
    assert_eq!(
        woken[0].target_label.as_deref(),
        Some("a user's own backend")
    );
    assert_eq!(
        woken[0].detail,
        json!({ "system": "box", "address": ADDRESS })
    );
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_saved_address_of_a_usable_backend_is_woken() {
    let helper = Helper::new();
    let setup = set_up(Some(&helper.place.path().join("wake.sock"))).await;
    let ann = setup.ann().await;
    let root = add_user(&setup.pool, "root", true, &[]).await;
    let root = setup.client(root).await;
    let ours = add(&root, "Ours", "global", Some(MAC)).await;
    let of_root = add(&root, "Root's", "user", Some(MAC)).await;
    let without = add(&ann, "Without", "user", None).await;
    let gone = add(&ann, "Gone", "user", Some(MAC)).await;
    let reply = ann
        .send(Method::DELETE, &format!("/api/backends/{gone}"), None)
        .await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    curl_says(&setup.fake, "000", 7);

    for nothing in [
        json!({}),
        json!({ "backend": "claude" }),
        json!({ "backend": of_root }),
        json!({ "backend": without }),
        json!({ "backend": gone }),
        json!({ "backend": Uuid::new_v4() }),
    ] {
        assert_eq!(said(&ann, &setup, nothing).await, state("none"));
    }
    // Nobody is asked anything, and nobody names an address here.
    assert_eq!(setup.fake.tmux().asked_servers, [""; 0]);
    for odd in [
        json!({ "backend": null }),
        json!({ "backend": MAC }),
        json!({ "backend": ours, "mac_address": MAC }),
    ] {
        let reply = wake(&ann, &setup, odd).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(helper.asked(), 0);
    assert_eq!(
        said(&ann, &setup, json!({ "backend": ours })).await,
        state("silent")
    );
    assert_eq!(helper.asked(), 1);
    // Not on the system of somebody else.
    let reply = wake(&root, &setup, json!({ "backend": ours })).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    // An admin takes it away while somebody waits.
    let change = json!({ "kind": "ollama", "name": "Ours", "address": ADDRESS, "model": "m",
        "small_model": null, "mac_address": null });
    let path = format!("/api/backends/{ours}");
    let reply = root.send(Method::PUT, &path, Some(change)).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
    assert_eq!(
        said(&ann, &setup, json!({ "backend": ours })).await,
        state("none")
    );
    assert_eq!(helper.asked(), 1);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_keeps_a_computer_asleep_is_said() {
    let helper = Helper::new();
    let socket = helper.place.path().join("wake.sock");
    let setup = set_up(Some(&socket)).await;
    let ann = setup.ann().await;
    let own = add(&ann, "Mine", "user", Some(MAC)).await;
    let body = json!({ "backend": own });
    // A system without curl. Nobody would know when to stop, so nothing is sent.
    assert_eq!(said(&ann, &setup, body.clone()).await, state("unknown"));
    assert_eq!(helper.asked(), 0);

    curl_says(&setup.fake, "000", 28);
    *helper.answer.lock().unwrap() = "busy";
    assert_eq!(said(&ann, &setup, body.clone()).await, state("silent"));
    *helper.answer.lock().unwrap() = "failed";
    let failed = said(&ann, &setup, body.clone()).await;
    assert_eq!(failed["state"], "silent");
    assert!(failed["problem"]
        .as_str()
        .unwrap()
        .contains("could not be sent"));
    *helper.answer.lock().unwrap() = "what?";
    let odd = said(&ann, &setup, body.clone()).await;
    assert!(odd["problem"].as_str().unwrap().contains("does not answer"));
    // Nothing was sent, so nothing is in the log.
    let logged = entries(&setup.pool).await;
    assert!(logged.iter().all(|entry| entry.action != "wake_backend"));
    // A page asks again and again, so only so often.
    let mut refused = None;
    for _ in 0..61 {
        let reply = wake(&ann, &setup, json!({ "backend": "claude" })).await;
        if reply.status != StatusCode::OK {
            refused = Some(reply);
            break;
        }
    }
    let refused = refused.expect("no limit");
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_helper_nobody_is_offered_to_wake() {
    let setup = set_up(None).await;
    let ann = setup.ann().await;
    let own = add(&ann, "Mine", "user", Some(MAC)).await;
    let listed = ann.get("/api/backends").await.json();
    assert_eq!(listed[0]["mac_address"], MAC);
    assert_eq!(listed[0]["can_wake"], false);
    let body = json!({ "backend": own });
    assert_eq!(said(&ann, &setup, body).await, state("none"));
    assert_eq!(setup.fake.tmux().asked_servers, [""; 0]);
    setup.finish().await;

    // One that is set up and not there.
    let place = tempfile::tempdir().unwrap();
    let setup = set_up(Some(&place.path().join("nobody.sock"))).await;
    let ann = setup.ann().await;
    let own = add(&ann, "Mine", "user", Some(MAC)).await;
    curl_says(&setup.fake, "000", 28);
    let alone = said(&ann, &setup, json!({ "backend": own })).await;
    assert_eq!(alone["state"], "silent");
    assert!(alone["problem"]
        .as_str()
        .unwrap()
        .contains("does not answer"));
    setup.finish().await;
}
