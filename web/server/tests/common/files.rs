//! A system in the test process whose agent runs the real `triple-c-browse`, on real folders
//! that stand for the three places where something may be changed. A test can have it answer
//! something else, or hang.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::time::sleep;

use super::machine::{serving, Agent};

const PLACES: &str = r#"PLACES = (b"/workspace", b"/home/claude", b"/tmp")"#;

#[derive(Default)]
pub struct Knobs {
    /// What it says instead of the program, and with which exit code.
    pub says: Option<(String, i64)>,
    /// Whether the program never comes to its end by itself.
    pub hangs: bool,
    /// Whether it keeps its answers, once all is done.
    pub holds: bool,
    /// Whether it says instead of an answer that there was too much output.
    pub is_too_much: bool,
    /// What was asked.
    pub asked: Vec<Vec<String>>,
}

#[derive(Clone)]
pub struct Tree {
    root: Arc<TempDir>,
    knobs: Arc<Mutex<Knobs>>,
}

impl Tree {
    pub fn new() -> Tree {
        let root = tempfile::tempdir().unwrap();
        for folder in ["workspace", "home", "tmp", "outside"] {
            std::fs::create_dir(root.path().join(folder)).unwrap();
        }
        Tree {
            root: Arc::new(root),
            knobs: Arc::default(),
        }
    }

    pub fn knobs(&self) -> MutexGuard<'_, Knobs> {
        self.knobs.lock().unwrap()
    }

    /// Something below the root of it, by its real name.
    pub fn path(&self, below: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(below)
    }

    pub fn agent(&self) -> Agent {
        let router = Router::new().route("/v1/exec", post(exec));
        serving(router.with_state(self.clone()))
    }

    /// The command as it was sent, for these places.
    fn command(&self, spec: &Value) -> tokio::process::Command {
        let mut command: Vec<String> = serde_json::from_value(spec["cmd"].clone()).unwrap();
        let env: Vec<String> = serde_json::from_value(spec["env"].clone()).unwrap();
        assert_eq!(
            (&spec["user"], &spec["tty"]),
            (&"claude".into(), &false.into())
        );
        let begin = ["timeout", "-k", "1", "10", "/usr/bin/python3", "-I", "-c"];
        assert_eq!(command[..7], begin);
        let program = env[0].strip_prefix("BROWSE=").unwrap();
        assert!(program.contains(PLACES) && env.len() == 1);
        let places = ["workspace", "home", "tmp"].map(|place| self.path(place));
        let [work, home, tmp] = places.map(|place| place.display().to_string());
        let here = format!(r#"PLACES = (b"{work}", b"{home}", b"{tmp}")"#);
        let mut program = program.replace(PLACES, &here);
        if self.knobs().hangs {
            program = "import time; time.sleep(600)".into();
            command[3] = "2".into();
        }
        let mut process = tokio::process::Command::new(&command[0]);
        process.args(&command[1..]).env_clear();
        process.env("PATH", "/usr/bin:/bin").env("BROWSE", program);
        process.stdin(Stdio::null()).stdout(Stdio::piped());
        process.stderr(Stdio::inherit()).kill_on_drop(true);
        process
    }
}

async fn exec(State(tree): State<Tree>, Json(spec): Json<Value>) -> Response {
    if spec["cmd"] == json!(["true"]) {
        return Json(json!({ "chunks": [], "exit_code": 0 })).into_response();
    }
    let mut command = tree.command(&spec);
    let words: Vec<String> = serde_json::from_value(spec["cmd"].clone()).unwrap();
    tree.knobs().asked.push(words[8..].to_vec());
    let says = tree.knobs().says.clone();
    let (out, code) = match says {
        Some((said, code)) => (said.into_bytes(), code),
        None => {
            let done = command.output().await.unwrap();
            (done.stdout, done.status.code().unwrap().into())
        }
    };
    while tree.knobs().holds {
        sleep(Duration::from_millis(10)).await;
    }
    if tree.knobs().is_too_much {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    let limit = spec["limit"].as_u64().unwrap();
    assert!(out.len() as u64 <= limit, "more than was asked for");
    let out = STANDARD.encode(out);
    Json(json!({ "chunks": [{ "s": "out", "d": out }], "exit_code": code })).into_response()
}
