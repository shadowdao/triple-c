//! A system in the test process whose agent runs the real `triple-c-move`, on directories
//! that stand for `~/.claude` and `/workspace` there. A test can have it answer something else,
//! forget what was begun, or be full.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::{Body, Bytes};
use axum::extract::{RawQuery, Request, State};
use axum::http::StatusCode;
use axum::routing::{post, put};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::oneshot;
use tower::ServiceExt;

use super::machine::{serving, Agent};

const THERE: &str = "/home/claude/.claude";

const WORKSPACE: &str = "/workspace";

/// As the format says: whoever changes one of them has to change the other.
const STARTER: &str = r#"import base64, os, zlib; exec(compile(zlib.decompress(base64.b64decode(os.environ.pop("MOVE"))), "triple-c-move", "exec"))"#;
/// Starts it for these directories. It waits for no disk: others test on this machine too.
const ELSEWHERE: &str = r#"
import base64, os, zlib
claude, workspace, starter = (os.environ.pop(name) for name in ("CLAUDE", "WORKSPACE", "STARTER"))
def change(name, *pairs):
    text = zlib.decompress(base64.b64decode(os.environ[name])).decode()
    for old, new in pairs:
        assert text.count(old) == 1, old
        text = text.replace(old, new)
    os.environ[name] = base64.b64encode(zlib.compress(text.encode(), 1)).decode()
change("MOVE", ('CLAUDE = "/home/claude/.claude"', f'CLAUDE = "{claude}"'),
       ("\nVERSION = 1\n", "\nVERSION = 1\nos.sync = os.fsync = lambda *_: None\n"))
if "MOVE_FILES" in os.environ:
    change("MOVE_FILES", ('WORKSPACE = "/workspace"', f'WORKSPACE = "{workspace}"'))
exec(starter)
"#;

/// What it says instead of the program, if this gives anything for the arguments.
pub type Says = Box<dyn FnMut(&[String]) -> Option<String> + Send>;

#[derive(Default)]
pub struct Knobs {
    pub says: Option<Says>,
    /// How many of the next that are begun are cut off before they do anything.
    pub cut_off: usize,
    /// Whether the disk is full, for pieces.
    pub is_full: bool,
    /// What was asked, but for the program itself, and what was begun.
    pub asked: Vec<Vec<String>>,
    pub begun: Vec<Vec<String>>,
    /// The names of the pieces, with where they were put.
    pub pieces: Vec<(String, String)>,
    /// The next pieces say that they are there, and wait.
    pub held: VecDeque<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    /// The same for the next question.
    pub held_question: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
}

#[derive(Clone)]
pub struct Mover {
    root: Arc<TempDir>,
    knobs: Arc<Mutex<Knobs>>,
}

/// What a folder has, by path.
fn files_below(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = vec![root.to_owned()];
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() && !path.is_symlink() {
                true if path.ends_with(".triple-c-moves") => {}
                true => open.push(path),
                false => found.push(path.strip_prefix(root).unwrap().display().to_string()),
            }
        }
    }
    found.sort();
    found
}

impl Mover {
    pub fn new() -> Mover {
        let root = tempfile::tempdir().unwrap();
        for name in ["claude", "workspace"] {
            std::fs::create_dir(root.path().join(name)).unwrap();
        }
        Mover {
            root: Arc::new(root),
            knobs: Arc::default(),
        }
    }

    pub fn knobs(&self) -> MutexGuard<'_, Knobs> {
        self.knobs.lock().unwrap()
    }

    pub fn claude(&self) -> PathBuf {
        self.root.path().join("claude")
    }

    pub fn workspace(&self) -> PathBuf {
        self.root.path().join("workspace")
    }

    /// The next piece tells the first of these that it is there, and goes on after the second.
    pub fn hold_piece(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let ((there, is_there), (go_on, may_go_on)) = (oneshot::channel(), oneshot::channel());
        self.knobs().held.push_back((there, may_go_on));
        (is_there, go_on)
    }

    pub fn hold_question(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let ((there, is_there), (go_on, may_go_on)) = (oneshot::channel(), oneshot::channel());
        self.knobs().held_question = Some((there, may_go_on));
        (is_there, go_on)
    }

    /// Every ordinary file that is there but for the program's own, below `~/.claude`.
    pub fn files(&self) -> Vec<String> {
        files_below(&self.claude())
    }

    /// The same below `/workspace`.
    pub fn projects(&self) -> Vec<String> {
        files_below(&self.workspace())
    }

    /// What is there of pieces and bundles of all moves.
    pub fn left(&self) -> usize {
        let count = |folder: &Path| std::fs::read_dir(folder).map_or(0, |all| all.count());
        let moves = std::fs::read_dir(self.claude().join(".triple-c-moves"));
        let moves = moves
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().path());
        moves
            .map(|of| count(&of.join("pieces")) + count(&of.join("bundles")))
            .sum()
    }

    /// The folder of a move.
    pub fn own(&self, id: &str) -> PathBuf {
        self.claude().join(".triple-c-moves").join(id)
    }

    /// As if placing had begun, and ended before anything had its place.
    pub fn begin_placing(&self, id: &str, bundles: u32) {
        self.change_state(
            id,
            json!({ "state": "placing", "bundles": bundles, "at": 1 }),
        );
    }

    /// Writes this into what the program has noted of a move, as it would do it itself.
    pub fn change_state(&self, id: &str, changes: Value) {
        let program = r#"
import json, sys, zlib
path, changes = sys.argv[1], json.loads(sys.argv[2])
state = {**json.load(open(path)), **changes}
if state.pop("sum", None) is not None:
    state["sum"] = zlib.crc32(json.dumps(state).encode())
with open(path, "w") as file:
    json.dump(state, file)
"#;
        let mut python = std::process::Command::new("python3");
        python.args(["-I", "-c", program]);
        python.arg(self.own(id).join("state.json"));
        assert!(python.arg(changes.to_string()).status().unwrap().success());
    }

    /// Runs the program beside what the service asks for.
    pub async fn run(&self, arguments: &[&str]) -> Value {
        let command = ["/usr/bin/python3", "-I", "-c", STARTER];
        let command: Vec<&str> = command.iter().chain(arguments).copied().collect();
        let env = [
            concat!(
                "MOVE=",
                include_str!(concat!(env!("OUT_DIR"), "/triple-c-move"))
            ),
            concat!(
                "MOVE_FILES=",
                include_str!(concat!(env!("OUT_DIR"), "/triple-c-files"))
            ),
        ];
        let spec = json!({ "user": "claude", "cmd": command, "env": env });
        let done = self.command(&spec).0.output().await.unwrap();
        serde_json::from_slice(&done.stdout).unwrap()
    }

    pub fn agent(&self) -> Agent {
        serving(self.router())
    }

    fn router(&self) -> Router {
        Router::new()
            .route("/v1/exec", post(exec))
            .route("/v1/exec/detached", post(detached))
            .route("/v1/files", put(put_file))
            .with_state(self.clone())
    }

    /// The same for a system that `others` does everything else on.
    pub fn beside(&self, others: Router) -> Agent {
        let moves = self.router();
        serving(Router::new().fallback(move |request: Request| async move {
            let (head, body) = request.into_parts();
            // A terminal has none, and goes on as a WebSocket.
            let is_attached = head.uri.path() == "/v1/attach" || head.uri.path() == "/v1/tunnel";
            if is_attached {
                return others.oneshot(Request::from_parts(head, body)).await;
            }
            let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
            let is_move = match head.uri.path() {
                "/v1/files" => head.uri.query().unwrap().contains("triple-c-moves"),
                _ => body.windows(6).any(|part| part == b"\"MOVE="),
            };
            let router = if is_move { moves } else { others };
            router
                .oneshot(Request::from_parts(head, Body::from(body)))
                .await
        }))
    }

    /// The command as it was sent, for these directories.
    fn command(&self, spec: &Value) -> (tokio::process::Command, Vec<String>) {
        let command: Vec<String> = serde_json::from_value(spec["cmd"].clone()).unwrap();
        let env: Vec<String> = serde_json::from_value(spec["env"].clone()).unwrap();
        assert_eq!(spec["user"], "claude");
        assert_eq!(command[..4], ["/usr/bin/python3", "-I", "-c", STARTER]);
        let mut python = tokio::process::Command::new("python3");
        python.args(["-I", "-c", ELSEWHERE]).args(&command[4..]);
        python.env_clear().env("PATH", "/usr/bin:/bin");
        for (name, value) in env.iter().map(|one| one.split_once('=').unwrap()) {
            assert!(["MOVE", "MOVE_FILES"].contains(&name), "{name}");
            python.env(name, value);
        }
        python.env("STARTER", STARTER);
        python.env("CLAUDE", self.claude());
        python.env("WORKSPACE", self.workspace());
        python.stdin(Stdio::null()).stderr(Stdio::inherit());
        python.kill_on_drop(true);
        (python, command[4..].to_vec())
    }
}

async fn exec(State(mover): State<Mover>, Json(spec): Json<Value>) -> Json<Value> {
    let (mut python, arguments) = mover.command(&spec);
    let held = mover.knobs().held_question.take();
    if let Some((there, may_go_on)) = held {
        let _ = there.send(());
        let _ = may_go_on.await;
    }
    let said = {
        let mut knobs = mover.knobs();
        knobs.asked.push(arguments.clone());
        knobs.says.as_mut().and_then(|says| says(&arguments))
    };
    let (out, code) = match said {
        Some(said) => {
            let code = i32::from(!said.contains("\"ok\":true"));
            (said.into_bytes(), code)
        }
        None => {
            let done = python.output().await.unwrap();
            (done.stdout, done.status.code().unwrap())
        }
    };
    let out = STANDARD.encode(out);
    Json(json!({ "chunks": [{ "s": "out", "d": out }], "exit_code": code }))
}

async fn detached(State(mover): State<Mover>, Json(spec): Json<Value>) -> Json<Value> {
    let (mut python, arguments) = mover.command(&spec);
    let is_cut_off = {
        let mut knobs = mover.knobs();
        knobs.begun.push(arguments);
        let is_cut_off = knobs.cut_off > 0;
        knobs.cut_off = knobs.cut_off.saturating_sub(1);
        is_cut_off
    };
    if !is_cut_off {
        // Whoever begins it does not wait for its end.
        tokio::spawn(async move { python.stdout(Stdio::null()).status().await });
    }
    Json(json!({ "exec_id": "begun-1" }))
}

async fn put_file(
    State(mover): State<Mover>,
    RawQuery(asked): RawQuery,
    bytes: Bytes,
) -> Result<Json<Value>, StatusCode> {
    let asked = asked.unwrap_or_default();
    let asked = url::form_urlencoded::parse(asked.as_bytes());
    let asked: HashMap<String, String> = asked.into_owned().collect();
    assert_eq!(
        [&*asked["mode"], &asked["uid"], &asked["gid"]],
        ["600", "1000", "1000"]
    );
    let held = mover.knobs().held.pop_front();
    if let Some((there, may_go_on)) = held {
        let _ = there.send(());
        let _ = may_go_on.await;
    }
    let (folder, name) = (asked["dir"].clone(), asked["name"].clone());
    let (below, root) = match folder.strip_prefix(THERE) {
        Some(below) => (below, mover.claude()),
        None => {
            let below = folder.strip_prefix(WORKSPACE).expect("in neither of both");
            (below, mover.workspace())
        }
    };
    let place = root.join(below.trim_start_matches('/'));
    if !place.is_dir() {
        return Err(StatusCode::NOT_FOUND);
    }
    if mover.knobs().is_full {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    std::fs::write(place.join(&name), &bytes).unwrap();
    mover.knobs().pieces.push((folder, name));
    Ok(Json(json!({ "path": "somewhere" })))
}
