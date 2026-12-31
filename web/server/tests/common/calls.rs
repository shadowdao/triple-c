//! A stand-in for `triple-c-voice` on the machine of [`super::terminals`]: what is said comes
//! back, and it says and does what a test wants.

use std::sync::{Arc, Mutex, MutexGuard};

use axum::extract::ws::{Message, WebSocket};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as BrowserMessage;
use triple_c_web::calls::{CallTiming, PIECE};
use triple_c_web::AppState;
use uuid::Uuid;

use super::terminals::{Browser, Setup};
use super::Client;

/// What one run of it has seen.
#[derive(Default)]
pub struct Run {
    /// The texts it was sent.
    pub told: Vec<Value>,
    /// How many pieces of sound came.
    pub pieces: usize,
    /// Nothing more comes.
    pub is_over: bool,
    /// How many samples a second it was started for.
    pub rate: usize,
}

#[derive(Default)]
pub struct Program {
    pub runs: Vec<Run>,
    /// Prints this instead of that it is ready.
    pub begins_with: Option<Vec<u8>>,
    /// Whether it goes on when it is told to end.
    pub does_not_end: bool,
    /// Whether it lets nothing back of what it hears.
    pub is_quiet: bool,
    /// What the installer prints, and how it ends, if all is not ready.
    pub installer: Option<(String, i64)>,
    /// What it was asked to do.
    pub asked: Vec<String>,
    prints: Option<mpsc::UnboundedSender<Vec<u8>>>,
}

#[derive(Clone, Default)]
pub struct Voice(Arc<Mutex<Program>>);

pub fn record(kind: u8, data: &[u8]) -> Vec<u8> {
    let size = u16::try_from(data.len()).unwrap().to_be_bytes();
    [&[kind], &size[..], data].concat()
}

pub fn says(value: Value) -> Vec<u8> {
    record(2, value.to_string().as_bytes())
}

/// 20 ms of sound.
pub fn piece(of: u8) -> Vec<u8> {
    vec![of; PIECE]
}

impl Voice {
    pub fn lock(&self) -> MutexGuard<'_, Program> {
        self.0.lock().unwrap()
    }

    /// The running one prints this.
    pub fn prints(&self, bytes: Vec<u8>) {
        let to = self.lock().prints.clone();
        to.expect("it does not run").send(bytes).unwrap();
    }

    /// Whether the last run was told to end, and whether it is over.
    pub fn end(&self) -> (bool, bool) {
        let program = self.lock();
        let run = program.runs.last().expect("it has never run");
        let was_told = run.told.contains(&json!({ "type": "end" }));
        (was_told, run.is_over)
    }

    pub async fn run(&self, mut socket: WebSocket, command: &[String]) {
        let rate: usize = command.last().unwrap().parse().unwrap();
        let (to, mut prints) = mpsc::unbounded_channel();
        let begins = {
            let mut program = self.lock();
            program.runs.push(Run {
                rate,
                ..Run::default()
            });
            program.prints = Some(to);
            program.begins_with.clone()
        };
        let number = self.lock().runs.len() - 1;
        let ready = || says(json!({ "type": "ready", "claude": "2.1.300" }));
        let begins = begins.unwrap_or_else(ready);
        let started = json!({ "type": "started", "exec_id": "voice" }).to_string();
        let _ = socket.send(Message::Text(started.into())).await;
        let print = |bytes: &[u8]| Message::Binary([b"\x01", bytes].concat().into());
        let _ = socket.send(print(&begins)).await;
        let mut came = Vec::new();
        let is_told = 'runs: loop {
            tokio::select! {
                bytes = prints.recv() => {
                    // Without anything it ends.
                    let bytes = bytes.unwrap();
                    if bytes.is_empty() {
                        break true;
                    }
                    let _ = socket.send(print(&bytes)).await;
                }
                message = socket.recv() => {
                    match message {
                        Some(Ok(Message::Binary(bytes))) => came.extend_from_slice(&bytes),
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                        _ => break false,
                    }
                    while came.len() >= 3 {
                        let size = usize::from(u16::from_be_bytes([came[1], came[2]]));
                        if came.len() < 3 + size {
                            break;
                        }
                        let rest = came.split_off(3 + size);
                        let whole = std::mem::replace(&mut came, rest);
                        let is_quiet = self.lock().is_quiet;
                        if whole[0] == 1 {
                            assert_eq!(size, 2 * rate / 50);
                            self.lock().runs[number].pieces += 1;
                        } else {
                            let told: Value = serde_json::from_slice(&whole[3..]).unwrap();
                            let ends = told["type"] == "end";
                            self.lock().runs[number].told.push(told);
                            if ends && !self.lock().does_not_end {
                                break 'runs true;
                            }
                            if ends {
                                continue;
                            }
                        }
                        if !is_quiet {
                            let _ = socket.send(print(&whole)).await;
                        }
                    }
                }
            }
        };
        self.lock().runs[number].is_over = true;
        if is_told {
            let exit = json!({ "type": "exit", "code": 0 }).to_string();
            let _ = socket.send(Message::Text(exit.into())).await;
            while let Some(Ok(_)) = socket.recv().await {}
        }
    }
}

/// Everybody may call.
pub async fn allow(setup: &Setup, is_allowed: bool) {
    sqlx::query("UPDATE voice_rules SET calls = $1")
        .bind(is_allowed)
        .execute(&setup.pool)
        .await
        .unwrap();
}

pub fn sound_path(setup: &Setup, terminal: Uuid) -> String {
    format!("{}/{terminal}/sound", setup.path())
}

/// Ann's service, where calls are allowed, and a terminal.
pub async fn world(change: impl FnOnce(&mut CallTiming)) -> (Setup, Uuid) {
    world_of(|state| change(&mut state.call_timing)).await
}

pub async fn world_of(change: impl FnOnce(&mut AppState)) -> (Setup, Uuid) {
    let mut setup = Setup::empty(|state| {
        // A quarter of a second is the usual one here, which is little for a busy computer.
        state.connect_timing.goodbye = std::time::Duration::from_secs(2);
        state.call_timing.before = std::time::Duration::from_millis(10);
        state.terminal_timing.check_every = std::time::Duration::from_millis(100);
        change(state);
    })
    .await;
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    (setup.system, setup.machine) = (system, Some(machine));
    allow(&setup, true).await;
    let terminal = setup.terminal().await;
    (setup, terminal)
}

pub async fn call(setup: &Setup, client: &Client, terminal: Uuid) -> Browser {
    let mut browser = setup
        .open(client, &sound_path(setup, terminal))
        .await
        .expect("refused");
    browser.confirms = false;
    browser
}

impl Browser {
    /// The next text of a call, whatever sound comes before it.
    pub async fn hears(&mut self) -> Value {
        loop {
            match self.next().await {
                Some(BrowserMessage::Text(text)) => return serde_json::from_str(&text).unwrap(),
                Some(BrowserMessage::Binary(_)) => {}
                other => panic!("{other:?}"),
            }
        }
    }

    /// A call that has begun.
    pub async fn is_ready(&mut self) {
        let ready = json!({ "type": "ready", "claude": "2.1.300" });
        assert_eq!(self.hears().await, ready);
    }

    /// The same, as far as the service's end says.
    pub async fn over(&mut self) -> (Vec<String>, u16) {
        let (_, said, end) = self.rest().await;
        (said, end.map_or(0, |(code, _)| code))
    }
}
