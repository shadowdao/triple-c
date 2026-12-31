//! What is said in a call is nowhere but in the call. In a test binary of its own with one test:
//! the log belongs to the whole process.

use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;
use tracing::Level;

mod common;

use common::calls::{call, record, says, world};
use common::log::Log;
use common::machine::until;

/// What the sound has in it, over and over: of the page, and of Claude.
const SOUND: [&[u8]; 2] = [b"Mauersegler-Rufe", b"Zaunkoenig-Lied!"];

fn piece(of: &[u8]) -> Vec<u8> {
    of.repeat(1920 / of.len())
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_said_in_a_call_is_nowhere() {
    let log = Log::capture(Level::TRACE);
    let (setup, terminal) = world(|timing| {
        timing.unanswered = Duration::ZERO;
        timing.database = Duration::from_secs(3);
    })
    .await;
    let voice = setup.fake.tmux().voice.clone();
    let system = setup.system.0;
    voice.lock().is_quiet = true;
    for number in 0..3 {
        let mut browser = call(&setup, &setup.ann().await, terminal).await;
        browser.is_ready().await;
        for _ in 0..20 {
            browser.send(Message::binary(piece(SOUND[0]))).await;
        }
        // One that is none is as secret, and so is what a page makes up.
        browser.send(Message::binary(SOUND[0].repeat(20))).await;
        browser
            .send(Message::text("{\"type\":\"Mauersegler-Rufe\"}"))
            .await;
        until(|| voice.lock().runs[number].pieces > 0).await;
        voice.prints(record(1, &piece(SOUND[1])));
        assert_eq!(browser.next().await, Some(Message::binary(piece(SOUND[1]))));
        match number {
            0 => browser.says(json!({ "type": "end" })).await,
            1 => voice.prints(says(json!({ "type": "problem", "word": "sound" }))),
            // Cut off in the middle, and with it what a trace of an error could show.
            _ => voice.prints([record(1, SOUND[1]), piece(SOUND[1])].concat()),
        }
        browser.over().await;
    }
    // One whose end cannot be written down.
    let mut browser = call(&setup, &setup.ann().await, terminal).await;
    browser.is_ready().await;
    let mut lock = setup.pool.begin().await.unwrap();
    let table = sqlx::query("LOCK TABLE activity IN ACCESS EXCLUSIVE MODE");
    table.execute(&mut *lock).await.unwrap();
    browser.says(json!({ "type": "end" })).await;
    browser.over().await;
    // Only the system is connected still.
    until(|| setup.state.sockets.len() == 1).await;
    lock.rollback().await.unwrap();
    setup.finish().await;

    let log = log.take();
    let unwritten = format!("the end of a call on {system} is not recorded");
    assert_eq!(log.matches(&unwritten).count(), 1, "{log}");
    // Claude has never come. Once in a minute is enough.
    let missed = "a call was not picked up, Claude Code 2.1.300";
    assert_eq!(log.matches(missed).count(), 1, "{log}");
    assert!(log.contains("TRACE"));
    for sound in SOUND {
        let samples = format!("{:?}", &sound[4..9]);
        let hex: String = sound[4..9].iter().map(|one| format!("{one:02x}")).collect();
        let encoded = (0..3).map(|at| STANDARD.encode(&sound[at..at + 9]));
        let mut secrets = vec![
            std::str::from_utf8(&sound[2..9]).unwrap().to_owned(),
            samples.trim_matches(['[', ']']).to_owned(),
            hex,
        ];
        secrets.extend(encoded);
        for secret in secrets {
            let line = log.lines().find(|line| line.contains(&secret));
            assert_eq!(line, None, "{secret}");
        }
    }
}
