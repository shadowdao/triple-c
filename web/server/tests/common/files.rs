//! A system in the test process whose agent runs the real `triple-c-browse`, on real folders
//! that stand for the three places where something may be changed. A test can have it answer
//! something else, or hang.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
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
    /// Whether it never reads what it has said it will send.
    pub is_stuck: bool,
    /// The Python program that runs instead of the one that sends a file.
    pub instead: Option<String>,
    /// Whether the agent never reads what such a program is given.
    pub is_deaf: bool,
    /// How many programs that send a file run now, and how many did in all.
    pub sending: usize,
    pub sent: usize,
    /// What was asked.
    pub asked: Vec<Vec<String>>,
}

#[derive(Clone)]
pub struct Tree {
    root: Arc<TempDir>,
    /// Where the three places are below the root of it.
    places: [&'static str; 3],
    /// Whether the root of it is that of the system, so that nobody sees where it really is.
    is_root: bool,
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
            places: ["workspace", "home", "tmp"],
            is_root: false,
            knobs: Arc::default(),
        }
    }

    /// One whose places have the names that they have in a system, for a page that begins there.
    pub fn whole() -> Tree {
        let mut tree = Tree::new();
        std::fs::create_dir(tree.path("home/claude")).unwrap();
        (tree.places, tree.is_root) = (["workspace", "home/claude", "tmp"], true);
        tree
    }

    /// Whether a command is for the program.
    pub fn is_for(spec: &Value) -> bool {
        let env = spec["env"][0].as_str();
        env.is_some_and(|text| text.starts_with("BROWSE="))
    }

    /// A path of the system, as it is here.
    fn real(&self, word: &str) -> String {
        let path = hex(word).filter(|path| self.is_root && path.starts_with(b"/"));
        let Some(path) = path else {
            return word.into();
        };
        let root = self.path("").into_os_string().into_encoded_bytes();
        let root = root.strip_suffix(b"/").unwrap_or(&root);
        in_hex(&[root, &path].concat())
    }

    /// And a listing of a folder here, as if it were of one of the system.
    fn seen(&self, said: Vec<u8>) -> Vec<u8> {
        let answer = serde_json::from_slice::<Value>(&said).ok();
        let Some(mut answer) = answer.filter(|answer| self.is_root && answer["rows"].is_array())
        else {
            return said;
        };
        let path = hex(answer["path"].as_str().unwrap()).unwrap();
        let root = self.path("").into_os_string().into_encoded_bytes();
        let root = root.strip_suffix(b"/").unwrap_or(&root);
        let path = match path.strip_prefix(root).unwrap() {
            b"" => b"/",
            path => path,
        };
        answer["path"] = in_hex(path).into();
        answer.to_string().into()
    }

    pub fn knobs(&self) -> MutexGuard<'_, Knobs> {
        self.knobs.lock().unwrap()
    }

    /// Something below the root of it, by its real name.
    pub fn path(&self, below: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(below)
    }

    pub fn agent(&self) -> Agent {
        let router = Router::new()
            .route("/v1/exec", post(exec))
            .route("/v1/attach", get(attach));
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
        let limit = match command[8].as_str() {
            "send" | "zip" => "86400",
            "add" => "40",
            _ => "10",
        };
        let begin = ["timeout", "-k", "1", limit, "/usr/bin/python3", "-I", "-c"];
        assert_eq!(command[..7], begin);
        let program = env[0].strip_prefix("BROWSE=").unwrap();
        assert!(program.contains(PLACES) && env.len() == 1);
        // Each verb has its path first. A sum can look like one.
        command[9] = self.real(&command[9]);
        let places = self.places.map(|place| self.path(place));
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

fn hex(text: &str) -> Option<Vec<u8>> {
    let pairs = text.as_bytes().chunks(2);
    let byte = |pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
    pairs.map(byte).collect()
}

fn in_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn exec(State(tree): State<Tree>, Json(spec): Json<Value>) -> Response {
    if spec["cmd"] == json!(["true"]) {
        return Json(json!({ "chunks": [], "exit_code": 0 })).into_response();
    }
    answer(tree, spec).await
}

/// What the program says, as the agent passes it on.
pub async fn answer(tree: Tree, spec: Value) -> Response {
    let mut command = tree.command(&spec);
    let words: Vec<String> = serde_json::from_value(spec["cmd"].clone()).unwrap();
    tree.knobs().asked.push(words[8..].to_vec());
    let says = tree.knobs().says.clone();
    let (out, code) = match says {
        Some((said, code)) => (said.into_bytes(), code),
        None => {
            let done = command.output().await.unwrap();
            (tree.seen(done.stdout), done.status.code().unwrap().into())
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

async fn attach(State(tree): State<Tree>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(async move |mut socket| {
        let Some(Ok(Message::Text(spec))) = socket.recv().await else {
            return;
        };
        given(tree, serde_json::from_str(&spec).unwrap(), socket).await;
    })
}

/// A program that is given something, as the agent runs it: it goes on when nobody listens any
/// more, and only its input ends then.
pub async fn given(tree: Tree, spec: Value, mut socket: WebSocket) {
    assert_eq!(spec["attach_stdin"], true);
    let mut command = tree.command(&spec);
    let words: Vec<String> = serde_json::from_value(spec["cmd"].clone()).unwrap();
    tree.knobs().asked.push(words[8..].to_vec());
    let says = tree.knobs().says.clone();
    if let Some((said, _)) = says {
        command = tokio::process::Command::new("sh");
        command.args(["-c", "printf %s \"$0\"; exec cat >/dev/null", &said]);
        command.stdout(Stdio::piped());
    }
    let instead = tree.knobs().instead.clone();
    if let Some(program) = instead {
        command = tokio::process::Command::new("/usr/bin/python3");
        command.args(["-I", "-c", &program]).stdout(Stdio::piped());
    }
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    {
        let mut knobs = tree.knobs();
        (knobs.sending, knobs.sent) = (knobs.sending + 1, knobs.sent + 1);
    }
    let (mut input, mut output) = (child.stdin.take(), child.stdout.take().unwrap());
    let (enter, mut leave) = mpsc::channel(64);
    let reading = async move {
        let mut piece = vec![0; 16 * 1024];
        while let Ok(size @ 1..) = output.read(&mut piece).await {
            let _ = enter.send([&[1], &piece[..size]].concat()).await;
        }
    };
    let ended = {
        let tree = tree.clone();
        tokio::spawn(async move {
            reading.await;
            let code = child.wait().await.unwrap().code();
            tree.knobs().sending -= 1;
            code.unwrap_or(137)
        })
    };
    let is_deaf = tree.knobs().is_deaf;
    let started = json!({ "type": "started", "exec_id": "a" }).to_string();
    let _ = socket.send(Message::Text(started.into())).await;
    loop {
        tokio::select! {
            said = leave.recv() => {
                let Some(said) = said else {
                    break;
                };
                if socket.send(Message::Binary(said.into())).await.is_err() {
                    break;
                }
            }
            given = socket.recv(), if !is_deaf => match given {
                Some(Ok(Message::Binary(data))) if !tree.knobs().is_stuck => {
                    if let Some(input) = &mut input {
                        let _ = input.write_all(&data).await;
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    drop((input, leave));
    let code = ended.await.unwrap();
    let exit = json!({ "type": "exit", "code": code }).to_string();
    let _ = socket.send(Message::Text(exit.into())).await;
}
