//! The running service, a machine that knows little but tmux, and browsers.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::ws::{Message as AgentMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, RawQuery, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::TcpSocket;
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use triple_c_web::routes::{ConnectTiming, TerminalTiming};
use triple_c_web::serve::{serve, Limits};
use triple_c_web::systems::SystemId;
use triple_c_web::AppState;
use uuid::Uuid;

use super::calls::Voice;
use super::enrol::{add_system, enrol, with_credential};
use super::files::{self, Tree};
use super::kit::Kit;
use super::machine::{serving, soon, Agent, Machine, Socket};
use super::mover::Mover;
use super::{add_user, Client, COOKIE, ORIGIN};

/// What a terminal prints when `flood` is typed: far more than may wait, but
/// not without end.
pub const FLOOD: usize = 64 * 1024 * 1024;
/// How many pieces of output may wait in the machine.
const ROOM: usize = 32 * 1024;
/// The buffers of the browsers' connections, small to tell what waits where.
const SOCKET_BUFFER: u32 = 16 * 1024;

/// A terminal on the machine.
pub struct Session {
    pub kind: String,
    pub name: String,
    /// What its backend is called, if it is not Claude.
    pub backend: Option<String>,
    /// The command it runs.
    pub inner: Vec<String>,
    /// What it was given when it started.
    pub env: Vec<String>,
    pub typed: Vec<u8>,
    /// How many are attached.
    pub clients: usize,
    /// What is in front in it: "shell", "claude" or "other".
    pub front: &'static str,
    /// When it showed something last, in seconds.
    pub showed_at: i64,
    shown: broadcast::Sender<Shown>,
}

impl Session {
    /// What it was given, but for the credential for the shared memory, which each
    /// terminal of Claude has.
    pub fn given(&self) -> Vec<String> {
        assert_eq!(self.env[0], "TERM=xterm-256color");
        let is_other = |pair: &&String| !pair.starts_with("TRIPLE_C_MEMORY_TOKEN=");
        let others: Vec<String> = self.env[1..].iter().filter(is_other).cloned().collect();
        let count = self.env.len() - 1 - others.len();
        assert_eq!(count, usize::from(self.kind == "claude"));
        others
    }
}

#[derive(Clone)]
enum Shown {
    Output(Bytes),
    /// The terminal ended, or somebody detached all its clients.
    Exit,
}

/// In [`Tmux::answers`]: any terminal.
pub const ANY: &str = "any";

#[derive(Default)]
pub struct Tmux {
    pub sessions: BTreeMap<String, Session>,
    /// Every command, with the user it was to run as.
    pub commands: Vec<(String, Vec<String>)>,
    /// The environment of each of them.
    pub environments: Vec<Vec<String>>,
    /// What git's file holds, if there is one.
    pub git: Option<String>,
    /// How setting git up ends, if not well.
    pub git_exit: Option<i64>,
    /// The files with SSH keys, by their names.
    pub ssh_keys: BTreeMap<String, String>,
    /// How writing them ends, if not well.
    pub ssh_keys_exit: Option<i64>,
    /// What tells "ssh" of them, and the keys of hosts, if they are there.
    pub ssh: Option<(String, String)>,
    /// How writing that ends, if not well.
    pub ssh_exit: Option<i64>,
    /// What the service's file for Claude Code holds, if there is one.
    pub settings: Option<String>,
    /// How writing it ends, if not well.
    pub settings_exit: Option<i64>,
    /// The stand-in for a browser, if there is one of this service's.
    pub browser: Option<String>,
    /// How putting it there ends, if not well.
    pub browser_exit: Option<i64>,
    /// How looking for a list of servers that somebody else made ends, if not with none.
    pub managed_servers: Option<i64>,
    /// Whether the agent is no root there, and so can do nothing as root.
    pub is_not_root: bool,
    /// The first message of everybody who attached.
    pub attached: Vec<Value>,
    /// Who was resized, and to what.
    pub resized: Vec<(String, Value)>,
    /// What to answer to the listing instead of the truth.
    pub listing: Option<String>,
    /// So many more terminals do not start.
    pub fails_to_start: usize,
    /// Somebody has begun another session beside each terminal, on the same tmux server. It
    /// is newer, so tmux takes it where nobody says which one is meant.
    pub has_newer: bool,
    /// Commands with this word fail.
    pub broken: Option<&'static str>,
    /// Commands with this word are run, but their answer makes no sense.
    pub lost: Option<&'static str>,
    /// Commands with this word are not run, and get no answer that makes sense.
    pub stuck: Option<&'static str>,
    /// Whether `/workspace` cannot be written.
    pub read_only: bool,
    /// The user ID that commands run with, if it is not the usual one.
    pub user_id: Option<u32>,
    /// The version of the agent's protocol, if it is not the usual one.
    pub protocol: Option<u32>,
    /// How connecting to somewhere from there ends, if it is not refused.
    pub probe: Option<i64>,
    /// What the kernel says about programs that listen.
    pub listening: String,
    /// The programs that are there when somebody calls, by whether that is at
    /// `::1`, and their port.
    pub programs: BTreeMap<(bool, u16), Program>,
    /// How long it takes to say that nobody is there.
    pub refuses_after: Duration,
    /// What each of them was sent.
    pub called: Vec<String>,
    /// What Claude Code and its hooks say of a terminal, if it is not "idle" and
    /// nothing: `status`, `waitingFor`, and as `hook` what is in its file, with
    /// how many seconds ago as `ago`.
    pub agents: BTreeMap<String, Value>,
    /// What the hooks have left of the last answer of a terminal.
    /// That of [`ANY`] is for all that have none.
    pub answers: BTreeMap<String, String>,
    /// Whether the hooks there must not write what Claude says.
    pub is_quiet: bool,
    /// Whether they may write whole answers.
    pub keeps_answers: bool,
    /// How asking for that ends, if not well, and what it prints instead.
    pub look: Option<(i64, String)>,
    /// How asking who works ends, and what it prints instead of the truth.
    pub at_work: Option<(i64, String)>,
    /// How often that was asked.
    pub asked_who_works: usize,
    /// What putting a message into a prompt prints, and how it ends, if it does not work.
    pub message: Option<(String, i64)>,
    /// The files that were put there: what was asked for in the address, and what is in it.
    pub files: Vec<(HashMap<String, String>, Bytes)>,
    /// How making room for a picture ends, if not well.
    pub no_room: Option<i64>,
    /// Whether the agent is one from before there were files.
    pub takes_no_files: bool,
    /// How often that was asked, and how often as something that is no use of the
    /// system.
    pub looks: (usize, usize),
    /// What the kit for updates does there.
    pub kit: Kit,
    /// Nothing listens in the agent's place as long as there is this file: the workspace is
    /// still starting.
    pub absent: Option<PathBuf>,
    /// What curl says of a server when somebody asks whether it is up, and how it ends. As if
    /// there were no curl if nobody has said so.
    pub server: Option<(&'static str, i64)>,
    /// The addresses at which that was asked.
    pub asked_servers: Vec<String>,
    /// What the editor's script prints there, how it ends, and what it was asked to do.
    pub editor: (String, i64, Vec<String>),
    /// The program for voice calls, and what installs what it needs.
    pub voice: Voice,
    /// The conversations there, as `src/conversations/look.py` prints them.
    pub conversations: Vec<Value>,
    /// How looking for them ends, and what it prints instead of the truth.
    pub no_conversations: Option<(i64, String)>,
    /// What runs the real `triple-c-move` there, if a copy is to come.
    pub mover: Option<Mover>,
    /// Real folders with the real `triple-c-browse`, if there are any.
    pub tree: Option<Tree>,
    /// The answer to the next command says that it is there, and waits.
    held: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    /// The same for the next one that asks for an answer of Claude's.
    held_answer: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
}

/// A program that waits for a browser, and what it says to one.
#[derive(Clone, Default)]
pub struct Program {
    pub answer: Vec<u8>,
    /// Whether it says the last part of it again and again.
    pub floods: Option<Vec<u8>>,
    /// Whether it then keeps the connection.
    pub stays: bool,
    /// Whether it breaks off without a word instead of answering.
    pub resets: bool,
    /// What it does with the whole connection, instead of all that.
    pub talks: Option<Talk>,
}

/// What a program does with a connection. It ends with this.
pub type Talk = Arc<dyn Fn(DuplexStream) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// An agent on a machine where tmux is the only program, but for what tells
/// whether the machine is well. What is typed in a
/// terminal is shown to everybody attached to it, but for a few words.
#[derive(Clone, Default)]
pub struct Fake {
    tmux: Arc<Mutex<Tmux>>,
    /// How much of a flood was taken.
    pub taken: Arc<AtomicUsize>,
    /// How many have detached.
    pub gone: Arc<AtomicUsize>,
}

impl Fake {
    pub fn tmux(&self) -> MutexGuard<'_, Tmux> {
        self.tmux.lock().unwrap()
    }

    pub fn agent(&self) -> Agent {
        let router = Router::new()
            .route("/v1/health", get(health))
            .route("/v1/exec", post(exec))
            .route("/v1/exec/{id}/resize", post(resize))
            .route("/v1/attach", get(attach))
            .route("/v1/tunnel", get(tunnel))
            .route("/v1/files", put(put_file))
            .with_state(self.clone());
        let (fake, well) = (self.clone(), serving(router.clone()));
        Arc::new(move |stream| {
            let absent = fake.tmux().absent.clone();
            // Dropped, the stream is reset, as by the connector.
            if !absent.is_some_and(|file| file.exists()) {
                let mover = fake.tmux().mover.clone();
                match mover {
                    Some(mover) => mover.beside(router.clone())(stream),
                    None => well(stream),
                }
            }
        })
    }

    /// Adds a terminal that was there before.
    pub fn add(&self, terminal: Uuid) {
        let session = Session {
            kind: "bash".into(),
            name: "work".into(),
            backend: None,
            inner: Vec::new(),
            env: Vec::new(),
            typed: Vec::new(),
            clients: 0,
            front: "shell",
            showed_at: chrono::Utc::now().timestamp() - 3600,
            shown: broadcast::channel(ROOM).0,
        };
        self.tmux().sessions.insert(terminal.to_string(), session);
    }

    /// A program that listens on this port, at `::1` or at 127.0.0.1, and
    /// answers like this.
    pub fn listen(&self, is_v6: bool, port: u16, answer: &str) {
        let program = Program {
            answer: answer.into(),
            ..Program::default()
        };
        self.run_program(is_v6, port, program);
    }

    pub fn run_program(&self, is_v6: bool, port: u16, program: Program) {
        let mut tmux = self.tmux();
        let address = match is_v6 {
            true => "00000000000000000000000001000000",
            false => "0100007F",
        };
        let nobody = "0".repeat(address.len());
        tmux.listening += &format!(": {address}:{port:04X} {nobody}:0000 0A\n");
        tmux.programs.insert((is_v6, port), program);
    }

    /// How many are attached to the terminal, or `None` if there is no such.
    pub fn clients(&self, terminal: Uuid) -> Option<usize> {
        let tmux = self.tmux();
        Some(tmux.sessions.get(&terminal.to_string())?.clients)
    }

    pub fn typed(&self, terminal: Uuid) -> String {
        let typed = self.tmux().sessions[&terminal.to_string()].typed.clone();
        String::from_utf8(typed).unwrap()
    }

    /// Shows this to everybody attached. Says whether anybody was.
    pub fn show(&self, terminal: Uuid, output: impl Into<Bytes>) -> bool {
        let shown = Shown::Output(output.into());
        let tmux = self.tmux();
        let session = tmux.sessions.get(&terminal.to_string());
        session.is_some_and(|session| session.shown.send(shown).is_ok())
    }

    /// As `tmux detach`, typed in the terminal: it ends for everybody attached,
    /// and is still there.
    pub fn detach(&self, terminal: Uuid) {
        let tmux = self.tmux();
        let _ = tmux.sessions[&terminal.to_string()].shown.send(Shown::Exit);
    }

    /// Holds the answer to the next command up. The first completes when it is
    /// there, and the second lets it go.
    pub fn hold(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (asked, was_asked) = oneshot::channel();
        let (go_on, may_go_on) = oneshot::channel();
        self.tmux().held = Some((asked, may_go_on));
        (was_asked, go_on)
    }

    /// The same for the next command that asks for an answer of Claude's, whatever looks
    /// there are meanwhile.
    pub fn hold_answer(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (asked, was_asked) = oneshot::channel();
        let (go_on, may_go_on) = oneshot::channel();
        self.tmux().held_answer = Some((asked, may_go_on));
        (was_asked, go_on)
    }

    /// Adds a terminal of Claude that was there before, of which this is said.
    pub fn add_agent(&self, terminal: Uuid, name: &str, says: Value) {
        let says = at_its_time(says);
        self.add(terminal);
        let mut tmux = self.tmux();
        let session = tmux.sessions.get_mut(&terminal.to_string()).unwrap();
        (session.kind, session.name) = ("claude".into(), name.into());
        session.front = "claude";
        tmux.agents.insert(terminal.to_string(), says);
    }

    /// From now on this is said of it.
    pub fn says(&self, terminal: Uuid, says: Value) {
        let says = at_its_time(says);
        self.tmux().agents.insert(terminal.to_string(), says);
    }

    /// Somebody on the system types this.
    pub fn runs(&self, command: &[&str]) {
        let command: Vec<String> = command.iter().map(|word| word.to_string()).collect();
        assert_eq!(self.run(&command, &[]).1, 0, "{command:?}");
    }

    /// Runs a command, and returns what it prints and its exit code.
    fn run(&self, command: &[String], env: &[String]) -> (String, i64) {
        let mut tmux = self.tmux();
        if let Some(broken) = tmux.broken {
            if command.iter().any(|word| word == broken) {
                return ("it is broken".into(), 1);
            }
        }
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        match words[..] {
            ["grep", "-shoE", _, "/proc/net/tcp", "/proc/net/tcp6"] => {
                let code = tmux.listening.is_empty().into();
                return (tmux.listening.clone(), code);
            }
            ["id", "-u"] => return (format!("{}\n", tmux.user_id.unwrap_or(1000)), 0),
            ["test", "-e", "/etc/claude-code/managed-mcp.json"] => {
                return (String::new(), tmux.managed_servers.unwrap_or(1));
            }
            ["sh", "-c", script] if script.contains("mktemp") => {
                assert!(script.contains("/workspace /home/claude"), "{script}");
                return (String::new(), tmux.read_only.into());
            }
            ["timeout", "-k", "1", "6", "sh", "-c", script, "triple-c-look", messages, _] => {
                match messages {
                    "aloud" => (tmux.is_quiet, tmux.keeps_answers) = (false, true),
                    "on" => (tmux.is_quiet, tmux.keeps_answers) = (false, false),
                    "off" => (tmux.is_quiet, tmux.keeps_answers) = (true, false),
                    "as before" => {}
                    _ => panic!("{messages}"),
                }
                assert!(script.contains("claude agents --json"), "{script}");
                tmux.looks.0 += 1;
                return match &tmux.look {
                    Some((code, text)) => (text.clone(), *code),
                    None => (look(&tmux), 0),
                };
            }
            ["sh", "-c", script, "triple-c-calls", word, again] => {
                assert_eq!(script, again);
                let mut voice = tmux.voice.lock();
                voice.asked.push(word.into());
                let ready = || ("state ready\n".into(), 0);
                return voice.installer.clone().unwrap_or_else(ready);
            }
            ["timeout", "-k", "2", "25", "sh", "-c", script] => {
                assert!(script.contains("#{window_activity}"), "{script}");
                tmux.asked_who_works += 1;
                return match &tmux.at_work {
                    Some((code, text)) => (text.clone(), *code),
                    None => (who_works(&tmux), 0),
                };
            }
            // It obeys nobody, as somebody's own system can do.
            ["sh", "-c", script, "triple-c-said", id] => {
                assert!(script.contains("./$1.said"), "{script}");
                let said = tmux.answers.get(id).or(tmux.answers.get(ANY)).cloned();
                return said.map_or((String::new(), 4), |said| (said, 0));
            }
            ["timeout", "-k", "2", "25", "sh", "-c", script, "say", id, how] => {
                assert!(script.contains("send-keys"), "{script}");
                assert!(tmux.sessions.contains_key(id), "no such terminal");
                let word = if how == "put" { "put" } else { "sent" };
                let truth = || (format!("{word}\n"), 0);
                return tmux.message.clone().unwrap_or_else(truth);
            }
            // Of a folder with nothing in it. More of it in `tests/files.rs`.
            ["timeout", "-k", "1", "10", "/usr/bin/python3", "-I", "-c", script, _, folder, ..]
                if script.contains("BROWSE") =>
            {
                // And of an upload of which nothing is there.
                let empty = json!({ "ok": true, "path": folder, "rows": [], "next": null,
                    "received": 0, "chain": "0".repeat(64),
                    "are_all": true, "version": "0", "can_change": true, "size": 1, "count": 1, "fits": true,
                    "secrets": [], "more_secrets": 0, "left": {} });
                return (empty.to_string(), 0);
            }
            ["timeout", "-k", "1", "10", "/usr/bin/python3", "-I", "-c", script, ref what @ ..] => {
                assert!(script.contains(".jsonl"), "{script}");
                let is_wanted = |one: &&Value| match what {
                    ["list"] => true,
                    ["find", id] => one["id"] == *id,
                    _ => panic!("{what:?}"),
                };
                let found: Vec<_> = tmux.conversations.iter().filter(is_wanted).collect();
                let truth = json!({ "conversations": found, "are_all": true }).to_string();
                let (code, text) = tmux.no_conversations.clone().unwrap_or((0, truth));
                return (text, code);
            }
            ["sh", "-c", script, "triple-c-picture", _, "/tmp/triple-c-pictures"] => {
                assert!(script.contains("mkdir"), "{script}");
                return match tmux.no_room {
                    Some(code) => (String::new(), code),
                    None => ("1000 1001\n".into(), 0),
                };
            }
            ["rm", "-rf", "--", folder] => {
                assert!(folder.starts_with("/tmp/triple-c-pictures/"), "{folder}");
                return (String::new(), 0);
            }
            ["timeout", "-k", "1", "8", "curl", "-q", .., "--url", address] => {
                tmux.asked_servers.push(address.into());
                let (code, exit) = tmux.server.unwrap_or(("", 127));
                return (code.into(), exit);
            }
            ["timeout", "3", "bash", "-c", _, _, _] => {
                return (String::new(), tmux.probe.unwrap_or(1))
            }
            ["sh", "-c", script, "triple-c-git", _] if script.contains("TRIPLE_C_GIT") => {
                if tmux.broken == Some("git") {
                    return ("it is broken".into(), 1);
                }
                if let Some(code) = tmux.git_exit {
                    return ("it is broken".into(), code);
                }
                let text = env
                    .iter()
                    .find_map(|pair| pair.strip_prefix("TRIPLE_C_GIT="));
                tmux.git = text.filter(|text| !text.is_empty()).map(String::from);
                return (String::new(), 0);
            }
            ["sh", "-c", script, "triple-c-keys"] if script.contains("TRIPLE_C_SSH_KEY_") => {
                if tmux.broken == Some("ssh keys") {
                    return ("it is broken".into(), 1);
                }
                let all = env
                    .iter()
                    .filter(|pair| pair.starts_with("TRIPLE_C_SSH_KEY_"));
                let each = all.map(|pair| {
                    let (_, text) = pair.split_once('=').unwrap();
                    let (name, file) = text.split_once('\n').unwrap();
                    (name.to_owned(), file.to_owned())
                });
                let all: BTreeMap<_, _> = each.collect();
                let is_withdrawn = |config: &str| {
                    let mut named = config.split("IdentityFile /dev/shm/triple-c-keys/").skip(1);
                    all.is_empty() || named.any(|it| !all.contains_key(it.lines().next().unwrap()))
                };
                let says = match &tmux.ssh {
                    Some((config, _)) if is_withdrawn(config) => "there\nthere\nread\nwithdrawn\n",
                    Some(_) => "there\nthere\nread\n",
                    None => "",
                };
                let code = tmux.ssh_keys_exit.unwrap_or(0);
                tmux.ssh_keys = if code == 0 { all } else { BTreeMap::new() };
                return (says.into(), code);
            }
            ["/bin/sh", "-c", script, "triple-c-ssh", _] => {
                assert!(script.contains("TRIPLE_C_SSH_CONFIG"), "{script}");
                if let Some(code) = tmux.ssh_exit {
                    // Then it could be taken away at least.
                    if code == 3 {
                        tmux.ssh = None;
                    }
                    return ("it is broken".into(), code);
                }
                let of = |name| env.iter().find_map(|pair| pair.strip_prefix(name));
                let texts = ["TRIPLE_C_SSH_CONFIG=", "TRIPLE_C_KNOWN_HOSTS="];
                let [config, mut known] = texts.map(|name| of(name).unwrap_or("").to_owned());
                assert_eq!(config.is_empty(), known.is_empty());
                // Those of the keys, too.
                let more = env
                    .iter()
                    .filter(|pair| pair.starts_with("TRIPLE_C_KNOWN_HOSTS_"));
                known.extend(more.map(|pair| pair.split_once('\n').unwrap().1));
                tmux.ssh = Some((config, known)).filter(|(config, _)| !config.is_empty());
                return (String::new(), 0);
            }
            ["/bin/sh", "-c", script, "triple-c-settings"] => {
                assert!(script.contains("TRIPLE_C_SETTINGS"), "{script}");
                if let Some(code) = tmux.settings_exit.filter(|code| *code != 4) {
                    return ("it is broken".into(), code);
                }
                let of = |name| env.iter().find_map(|pair| pair.strip_prefix(name));
                assert!(of("TRIPLE_C_TIME_ZONE=").is_some());
                // As Claude Code sees the two.
                let texts =
                    ["TRIPLE_C_SETTINGS=", "TRIPLE_C_CLAUDE_MD="].map(|name| of(name).unwrap());
                let read = |text: &&str| serde_json::from_str::<Map<String, Value>>(text).unwrap();
                let all: Map<String, Value> = texts
                    .iter()
                    .filter(|text| !text.is_empty())
                    .flat_map(read)
                    .collect();
                let rule = match all.get("claudeMd") {
                    Some(text) => format!("\n{}", text.as_str().unwrap()),
                    None => String::new(),
                };
                assert_eq!(of("TRIPLE_C_INSTRUCTIONS="), Some(&*rule));
                tmux.settings = Some(Value::from(all).to_string()).filter(|text| text != "{}");
                return (String::new(), tmux.settings_exit.unwrap_or(0));
            }
            ["/bin/sh", "-c", script, "triple-c-pages"] => {
                assert!(script.contains("TRIPLE_C_OPEN"), "{script}");
                let text = env
                    .iter()
                    .find_map(|pair| pair.strip_prefix("TRIPLE_C_OPEN="));
                let code = tmux.browser_exit.unwrap_or(0);
                tmux.browser = text.map(String::from).filter(|_| code == 0);
                return (String::new(), code);
            }
            ["/bin/sh", "-c", script, "triple-c-editor", word, .., extension, how, itself] => {
                assert!(script.contains("code-server") && script == itself);
                let asked = [word, extension, how].map(str::to_owned);
                let asked: Vec<String> =
                    asked.into_iter().filter(|part| !part.is_empty()).collect();
                let asked = asked.join(" ");
                tmux.editor.2.push(asked);
                return (tmux.editor.0.clone(), tmux.editor.1);
            }
            _ => {}
        }
        if let ["sh", "-c", script] = words[..] {
            assert!(script.contains("display-message"), "not the listing");
            let is_other = tmux.has_newer && !script.contains("-t '$0:'");
            let line = |(key, session): (&String, &Session)| {
                if is_other {
                    return format!("{key}\tdev\t1766500001\t0\t\t\n");
                }
                let Session {
                    kind,
                    name,
                    backend,
                    clients,
                    ..
                } = session;
                let backend = backend.as_deref().unwrap_or_default();
                format!("{key}\t{kind}\t1766500000\t{clients}\t{backend}\t{name}\n")
            };
            let truth = || tmux.sessions.iter().map(line).collect();
            return (tmux.listing.clone().unwrap_or_else(truth), 0);
        }
        let ["tmux", "-L", socket, rest @ ..] = &words[..] else {
            return ("no such program".into(), 127);
        };
        let key = socket.strip_prefix("triple-c-").unwrap().to_owned();
        match rest {
            ["-f", "/etc/triple-c/tmux.conf", "new-session", "-d", "-s", kind, "--", inner @ ..] => {
                if tmux.fails_to_start > 0 {
                    tmux.fails_to_start -= 1;
                    return ("it is broken".into(), 1);
                }
                let end = inner.iter().position(|word| *word == ";").unwrap();
                let (name, backend) = match inner[end + 1..] {
                    ["set-option", "-q", "@triple_c_name", name] => (name, None),
                    ["set-option", "-q", "@triple_c_name", name, ";", "set-option", "-q", "@triple_c_backend", backend] => {
                        (name, Some(backend.to_owned()))
                    }
                    _ => panic!("{inner:?}"),
                };
                let session = Session {
                    kind: kind.to_string(),
                    name: name.into(),
                    backend,
                    inner: inner[..end].iter().map(|word| word.to_string()).collect(),
                    env: env.to_vec(),
                    typed: Vec::new(),
                    clients: 0,
                    front: if *kind == "claude" { "claude" } else { "shell" },
                    showed_at: chrono::Utc::now().timestamp(),
                    shown: broadcast::channel(ROOM).0,
                };
                assert!(tmux.sessions.insert(key, session).is_none());
                (String::new(), 0)
            }
            ["display-message", "-p", ref which @ .., "#{session_name}"] => {
                let is_ours = match which {
                    ["-t", "$0:"] => true,
                    [] => !tmux.has_newer,
                    _ => panic!("{which:?}"),
                };
                match tmux.sessions.get(&key) {
                    Some(session) if is_ours => (format!("{}\n", session.kind), 0),
                    Some(_) => ("dev\n".into(), 0),
                    None => (no_server(&key), 1),
                }
            }
            ["kill-server"] => match tmux.sessions.remove(&key) {
                Some(session) => {
                    let _ = session.shown.send(Shown::Exit);
                    (String::new(), 0)
                }
                None => (no_server(&key), 1),
            },
            _ => panic!("an unexpected command: {command:?}"),
        }
    }
}

/// As tmux says it, on its standard error.
fn no_server(key: &str) -> String {
    format!("no server running on /tmp/tmux-1000/triple-c-{key}\n")
}

/// The same with the time of its hook, which is `ago` seconds, instead of that: it
/// must not be another one at each look.
fn at_its_time(mut says: Value) -> Value {
    if let Some(hook) = says["hook"].as_object_mut() {
        let ago = hook.remove("ago").and_then(|ago| ago.as_i64()).unwrap_or(0);
        let at = chrono::Utc::now().timestamp_millis() - ago * 1000;
        hook.insert("at".into(), json!(at));
    }
    says
}

/// What `src/updates/in_use.sh` prints of these terminals.
fn who_works(tmux: &Tmux) -> String {
    let now = chrono::Utc::now().timestamp();
    let line = |(key, session): (&String, &Session)| {
        let (kind, front, name) = (&session.kind, session.front, &session.name);
        format!("T\t{key}\t{kind}\t{}\t{front}\t{name}\n", session.showed_at)
    };
    let lines: String = tmux.sessions.iter().map(line).collect();
    format!("N\t{now}\n{lines}")
}

/// What `src/reports/look.sh` prints of these terminals.
fn look(tmux: &Tmux) -> String {
    let now = chrono::Utc::now().timestamp_millis();
    let (mut answers, mut hooks) = (Vec::new(), Vec::new());
    let mut text = format!("N\t{now}\n");
    let agents = tmux.sessions.iter().filter(|(_, s)| s.kind == "claude");
    for (pid, (key, session)) in agents.enumerate() {
        let name = &session.name;
        text += &format!("P\t{key}\t{pid}\tthere\t1766500000\t\t{name}\n");
        let idle = json!({ "status": "idle" });
        let says = tmux.agents.get(key).unwrap_or(&idle);
        if !says["status"].is_null() {
            let waits = &says["waitingFor"];
            answers.push(json!({ "pid": pid, "status": says["status"], "waitingFor": waits }));
        }
        if let Some(hook) = says["hook"].as_object() {
            let mut hook = hook.clone();
            hook.extend([("id".into(), json!(key)), ("v".into(), json!(1))]);
            hooks.push(hook);
        }
    }
    text + &format!("A\t0\t{}\nR\t{}\n", json!(answers), json!(hooks))
}

async fn health(State(fake): State<Fake>) -> Json<Value> {
    let protocol = fake.tmux().protocol.unwrap_or(1);
    Json(json!({ "agent": "fake", "version": "0.0.0", "protocol": protocol }))
}

async fn put_file(
    State(fake): State<Fake>,
    RawQuery(asked): RawQuery,
    bytes: Bytes,
) -> Result<Json<Value>, StatusCode> {
    let mut tmux = fake.tmux();
    if tmux.takes_no_files {
        return Err(StatusCode::NOT_FOUND);
    }
    let asked = asked.unwrap_or_default();
    let asked = url::form_urlencoded::parse(asked.as_bytes());
    let asked: HashMap<String, String> = asked.into_owned().collect();
    let path = format!("{}/{}", asked["dir"], asked["name"]);
    tmux.files.push((asked, bytes));
    Ok(Json(json!({ "path": path })))
}

async fn exec(
    State(fake): State<Fake>,
    headers: HeaderMap,
    Json(spec): Json<Value>,
) -> Result<Response, StatusCode> {
    let tree = fake.tmux().tree.clone();
    if let Some(tree) = tree.filter(|_| Tree::is_for(&spec)) {
        return Ok(files::answer(tree, spec).await);
    }
    let answered = exec_here(fake, headers, spec).await;
    answered.map(IntoResponse::into_response)
}

async fn exec_here(fake: Fake, headers: HeaderMap, spec: Value) -> Result<Json<Value>, StatusCode> {
    let command: Vec<String> = serde_json::from_value(spec["cmd"].clone()).unwrap();
    let user = spec["user"].as_str().unwrap().to_owned();
    let env: Vec<String> = serde_json::from_value(spec["env"].clone()).unwrap();
    if command.iter().any(|word| word == "triple-c-update") {
        assert!(headers.get("x-triple-c-background").is_some());
        assert_eq!(user, "root");
        let answer = fake.tmux().kit.exec(&command, &env);
        let Some((output, code)) = answer else {
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        };
        let output = STANDARD.encode(output);
        let answer = json!({ "chunks": [{ "s": "out", "d": output }], "exit_code": code });
        return Ok(Json(answer));
    }
    // Only what the user of the system is not to change is done as root.
    let of_root = [
        "triple-c-settings",
        "triple-c-pages",
        "triple-c-ssh",
        "triple-c-calls",
    ];
    let is_of_root = command
        .get(3)
        .is_some_and(|word| of_root.contains(&&**word));
    assert_eq!(user == "root", is_of_root, "{command:?}");
    if is_of_root && fake.tmux().is_not_root {
        return Err(StatusCode::FORBIDDEN);
    }
    if headers.get("x-triple-c-background").is_some() {
        fake.tmux().looks.1 += 1;
    }
    let lost = fake.tmux().lost;
    let stuck = fake.tmux().stuck;
    let has = |one: Option<&str>| one.is_some_and(|one| command.iter().any(|word| word == one));
    let is_lost = has(lost) || has(stuck);
    let (output, code) = match has(stuck) {
        true => (String::new(), 0),
        false => fake.run(&command, &env),
    };
    let command_is_of_tmux = command[0] == "tmux";
    let is_for_answer = command.iter().any(|word| word == "triple-c-said");
    fake.tmux().commands.push((user, command));
    fake.tmux().environments.push(env);
    let held = match is_for_answer {
        true => fake.tmux().held_answer.take(),
        false => fake.tmux().held.take(),
    };
    if let Some((asked, may_go_on)) = held {
        let _ = asked.send(());
        let _ = may_go_on.await;
    }
    if is_lost {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let is_error = command_is_of_tmux && code != 0;
    let output = STANDARD.encode(output);
    let stream = if is_error { "err" } else { "out" };
    let answer = json!({ "chunks": [{ "s": stream, "d": output }], "exit_code": code });
    Ok(Json(answer))
}

async fn resize(
    State(fake): State<Fake>,
    Path(id): Path<String>,
    Json(size): Json<Value>,
) -> StatusCode {
    fake.tmux().resized.push((id, size));
    StatusCode::NO_CONTENT
}

async fn attach(State(fake): State<Fake>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(async move |mut socket| {
        let Some(Ok(AgentMessage::Text(spec))) = socket.recv().await else {
            return;
        };
        let spec: Value = serde_json::from_str(&spec).unwrap();
        let tree = fake.tmux().tree.clone();
        if let Some(tree) = tree.filter(|_| Tree::is_for(&spec)) {
            return files::given(tree, spec, socket).await;
        }
        let command: Vec<String> = serde_json::from_value(spec["cmd"].clone()).unwrap();
        if command.iter().any(|word| word == "socat") {
            assert_eq!(spec["tty"], false);
            let to = command.last().unwrap();
            let port = to.strip_prefix("TCP6:[::1]:").unwrap();
            let port = port.split(',').next().unwrap().parse().unwrap();
            fake.tmux().commands.push(("claude".into(), command));
            let started = json!({ "type": "started", "exec_id": "relay" });
            let _ = socket.send(text(started)).await;
            return program(&fake, socket, true, port).await;
        }
        let env = spec["env"].as_array().unwrap();
        let is_voice = |pair: &Value| pair.as_str().unwrap().starts_with("VOICE=");
        if env.iter().any(is_voice) {
            assert_eq!(
                (&spec["user"], &spec["tty"]),
                (&json!("claude"), &json!(false))
            );
            let voice = fake.tmux().voice.clone();
            return voice.run(socket, &command).await;
        }
        let key = command[2].strip_prefix("triple-c-").unwrap().to_owned();
        assert!(command.iter().any(|word| word == "attach-session"));
        let (id, shown) = {
            let mut tmux = fake.tmux();
            tmux.attached.push(spec);
            let id = format!("exec-{}", tmux.attached.len());
            let shown = tmux.sessions.get_mut(&key).map(|session| {
                session.clients += 1;
                session.shown.subscribe()
            });
            (id, shown)
        };
        let started = json!({ "type": "started", "exec_id": id });
        let _ = socket.send(text(started)).await;
        let Some(shown) = shown else {
            let _ = socket.send(output(b"no sessions")).await;
            let _ = socket
                .send(text(json!({ "type": "exit", "code": 1 })))
                .await;
            return;
        };
        terminal(&fake, &key, &mut socket, shown).await;
        if let Some(session) = fake.tmux().sessions.get_mut(&key) {
            session.clients -= 1;
        }
        fake.gone.fetch_add(1, Ordering::SeqCst);
    })
}

async fn tunnel(
    State(fake): State<Fake>,
    RawQuery(query): RawQuery,
    upgrade: WebSocketUpgrade,
) -> Response {
    let query = query.unwrap();
    let port = query.strip_prefix("port=").unwrap().parse().unwrap();
    upgrade.on_upgrade(async move |socket| program(&fake, socket, false, port).await)
}

/// Whether that is a request with all of its body.
fn is_whole(asked: &[u8]) -> bool {
    let asked = String::from_utf8_lossy(asked).to_ascii_lowercase();
    let Some((head, body)) = asked.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "));
    body.len() >= length.map_or(0, |length| length.parse().unwrap())
}

/// Joins somebody who calls to the program there, as the agent's tunnel does,
/// or the program between it and `::1`.
async fn program(fake: &Fake, mut socket: WebSocket, is_v6: bool, port: u16) {
    let wrapped = |bytes: &[u8]| match is_v6 {
        true => output(bytes),
        false => AgentMessage::Binary(bytes.to_vec().into()),
    };
    let found = fake.tmux().programs.get(&(is_v6, port)).cloned();
    let Some(program) = found else {
        let wait = fake.tmux().refuses_after;
        tokio::time::sleep(wait).await;
        let error = match is_v6 {
            true => {
                let complaint = AgentMessage::Binary(
                    b"\x02W connect(5, AF=10 [::1]:5): Connection refused"
                        .to_vec()
                        .into(),
                );
                let _ = socket.send(complaint).await;
                json!({ "type": "exit", "code": 1 })
            }
            false => json!({ "type": "error", "error": "Connection refused" }),
        };
        let _ = socket.send(text(error)).await;
        let _ = socket.send(AgentMessage::Close(None)).await;
        return;
    };
    if let Some(talk) = program.talks {
        let (near, far) = tokio::io::duplex(16 * 1024);
        let mut talk = tokio::spawn(talk(far));
        let (mut said, mut heard) = tokio::io::split(near);
        let mut piece = vec![0; 16 * 1024];
        loop {
            tokio::select! {
                message = socket.recv() => match message {
                    Some(Ok(AgentMessage::Binary(bytes))) => {
                        // It may listen no more, and still have something to say.
                        let _ = heard.write_all(&bytes).await;
                    }
                    Some(Ok(_)) => {}
                    _ => break,
                },
                count = said.read(&mut piece) => {
                    let count = count.unwrap_or(0);
                    if count == 0 || socket.send(wrapped(&piece[..count])).await.is_err() {
                        break;
                    }
                }
            }
        }
        talk.abort();
        let _ = (&mut talk).await;
        fake.gone.fetch_add(1, Ordering::SeqCst);
        if is_v6 {
            let _ = socket
                .send(text(json!({ "type": "exit", "code": 0 })))
                .await;
        }
        let _ = socket.send(AgentMessage::Close(None)).await;
        return;
    }
    let mut asked = Vec::new();
    while !is_whole(&asked) {
        match socket.recv().await {
            Some(Ok(AgentMessage::Binary(bytes))) => asked.extend_from_slice(&bytes),
            Some(Ok(_)) => {}
            _ => return,
        }
    }
    let asked = String::from_utf8(asked).unwrap();
    fake.tmux().called.push(asked);
    if program.resets {
        if is_v6 {
            // As socat does.
            let complaint = b"\x02E read(5): Connection reset by peer".to_vec();
            let _ = socket.send(AgentMessage::Binary(complaint.into())).await;
            let exit = json!({ "type": "exit", "code": 1 });
            let _ = socket.send(text(exit)).await;
        }
        let _ = socket.send(AgentMessage::Close(None)).await;
        return;
    }
    for piece in program.answer.chunks(16 * 1024) {
        if socket.send(wrapped(piece)).await.is_err() {
            return;
        }
    }
    if let Some(piece) = program.floods {
        // Until nobody takes it any more.
        while fake.taken.fetch_add(piece.len(), Ordering::SeqCst) < FLOOD {
            if socket.send(wrapped(&piece)).await.is_err() {
                break;
            }
        }
    }
    if program.stays {
        while let Some(Ok(_)) = socket.recv().await {}
        fake.gone.fetch_add(1, Ordering::SeqCst);
        return;
    }
    if is_v6 {
        let _ = socket
            .send(text(json!({ "type": "exit", "code": 0 })))
            .await;
    }
    let _ = socket.send(AgentMessage::Close(None)).await;
}

/// One client of a terminal, until it goes or the terminal ends.
async fn terminal(
    fake: &Fake,
    key: &str,
    socket: &mut WebSocket,
    mut shown: broadcast::Receiver<Shown>,
) {
    loop {
        tokio::select! {
            next = shown.recv() => match next.unwrap() {
                Shown::Output(bytes) => {
                    for piece in bytes.chunks(16 * 1024) {
                        if socket.send(output(piece)).await.is_err() {
                            return;
                        }
                    }
                }
                Shown::Exit => {
                    // As the real one, which keeps the connection open until
                    // the other side has closed it too.
                    let _ = socket.send(text(json!({ "type": "exit", "code": 0 }))).await;
                    while let Some(Ok(_)) = socket.recv().await {}
                    return;
                }
            },
            message = socket.recv() => {
                let bytes = match message {
                    Some(Ok(AgentMessage::Binary(bytes))) => bytes,
                    Some(Ok(AgentMessage::Text(text))) => panic!("typed as text: {text}"),
                    Some(Ok(_)) => continue,
                    _ => return,
                };
                if &bytes[..] == b"flood" {
                    let piece = [b'.'; 16 * 1024];
                    while fake.taken.load(Ordering::SeqCst) < FLOOD {
                        if socket.send(output(&piece)).await.is_err() {
                            return;
                        }
                        fake.taken.fetch_add(piece.len(), Ordering::SeqCst);
                    }
                    continue;
                }
                let mut tmux = fake.tmux();
                let Some(session) = tmux.sessions.get_mut(key) else { return };
                session.typed.extend_from_slice(&bytes);
                session.showed_at = chrono::Utc::now().timestamp();
                let _ = session.shown.send(Shown::Output(bytes));
            }
        }
    }
}

fn text(value: Value) -> AgentMessage {
    AgentMessage::Text(value.to_string().into())
}

fn output(bytes: &[u8]) -> AgentMessage {
    AgentMessage::Binary([b"\x01", bytes].concat().into())
}

/// The running service, and its user Ann with a connected system.
pub struct Setup {
    pub pool: PgPool,
    pub state: AppState,
    pub router: Router,
    pub address: SocketAddr,
    pub ann: Uuid,
    pub system: SystemId,
    pub fake: Fake,
    pub machine: Option<Machine>,
    pub stop: Option<oneshot::Sender<()>>,
    pub server: JoinHandle<()>,
}

impl Setup {
    pub async fn new() -> Setup {
        Setup::with(TerminalTiming::default()).await
    }

    pub async fn with(timing: TerminalTiming) -> Setup {
        let mut setup = Setup::empty(|state| state.terminal_timing = timing).await;
        let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
        (setup.system, setup.machine) = (system, Some(machine));
        setup
    }

    /// Without a system. `change` has the last word on the service's state.
    pub async fn empty(change: impl FnOnce(&mut AppState)) -> Setup {
        Setup::empty_at(Ipv4Addr::LOCALHOST, change).await
    }

    /// As [`Self::empty`], at an address of this machine's.
    pub async fn empty_at(ip: Ipv4Addr, change: impl FnOnce(&mut AppState)) -> Setup {
        Setup::with_limits(ip, change, |_| {}).await
    }

    /// And `limit` has it on the connections.
    pub async fn with_limits(
        ip: Ipv4Addr,
        change: impl FnOnce(&mut AppState),
        limit: impl FnOnce(&mut Limits),
    ) -> Setup {
        let pool = super::test_db().await;
        let mut state = super::state(pool.clone());
        state.installation = triple_c_web::platforms::installation(&pool).await.unwrap();
        state.connect_timing = ConnectTiming {
            goodbye: Duration::from_millis(300),
            ..ConnectTiming::default()
        };
        change(&mut state);
        // As the program does it: ports of systems have names of their own.
        let router = triple_c_web::app(state.clone());
        let socket = TcpSocket::new_v4().unwrap();
        // Those it accepts have the same.
        socket.set_send_buffer_size(SOCKET_BUFFER).unwrap();
        socket.bind((ip, 0).into()).unwrap();
        let listener = socket.listen(64).unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let closing = {
            let state = state.clone();
            async move { state.close_sockets().await }
        };
        let hour = Duration::from_secs(3600);
        let stopped = async move {
            let _ = stopped.await;
        };
        let mut limits = Limits::from(hour);
        limits.known = triple_c_web::hosts::known(&state);
        limit(&mut limits);
        let server = serve(listener, router.clone(), stopped, closing, limits, hour);
        let server = tokio::spawn(server);
        let ann = add_user(&pool, "ann", false, &[]).await;
        Setup {
            pool,
            state,
            router,
            address,
            ann,
            system: SystemId(Uuid::nil()),
            fake: Fake::default(),
            machine: None,
            stop: Some(stop),
            server,
        }
    }

    /// A connected system of `owner`.
    pub async fn system(&self, owner: Uuid, name: &str, fake: &Fake) -> (SystemId, Machine) {
        let system = add_system(&self.pool, owner, name).await;
        let (credential, ..) = enrol(&self.pool, system).await;
        let authorization = with_credential(&credential);
        let machine = Machine::connect(self.address, &authorization, fake.agent()).await;
        (system, machine)
    }

    pub async fn client(&self, user: Uuid) -> Client {
        Client::signed_in(&self.router, &self.pool, user).await
    }

    pub async fn ann(&self) -> Client {
        self.client(self.ann).await
    }

    /// Where the terminals of Ann's system are.
    pub fn path(&self) -> String {
        format!("/api/systems/{}/terminals", self.system.0)
    }

    pub fn attach_path(&self, terminal: Uuid) -> String {
        format!("{}/{terminal}/attach?cols=80&rows=24", self.path())
    }

    /// A new terminal on Ann's system.
    pub async fn terminal(&self) -> Uuid {
        let body = json!({ "kind": "bash", "name": "work" });
        let reply = self.ann().await;
        let reply = reply.send(Method::POST, &self.path(), Some(body)).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.text());
        serde_json::from_value(reply.json()["id"].clone()).unwrap()
    }

    /// Ann, attached to her terminal.
    pub async fn attached(&self, terminal: Uuid) -> Browser {
        self.attached_as(&self.ann().await, terminal).await
    }

    pub async fn attached_as(&self, client: &Client, terminal: Uuid) -> Browser {
        let before = self.fake.clients(terminal).unwrap_or(0);
        let browser = self.open(client, &self.attach_path(terminal)).await;
        let browser = browser.expect("refused");
        super::machine::until(|| self.fake.clients(terminal).unwrap_or(1) > before).await;
        browser
    }

    /// Opens the WebSocket as the service's own page does, or says with what
    /// status it was refused.
    pub async fn open(&self, client: &Client, path: &str) -> Result<Browser, u16> {
        self.open_from(client, path, &[ORIGIN]).await
    }

    pub async fn open_from(
        &self,
        client: &Client,
        path: &str,
        origins: &[&str],
    ) -> Result<Browser, u16> {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(SOCKET_BUFFER).unwrap();
        let stream = socket.connect(self.address).await.unwrap();
        let mut request = format!("ws://{}{path}", self.address)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        for origin in origins {
            headers.append(header::ORIGIN, origin.parse().unwrap());
        }
        if let Some(token) = &client.token {
            let cookie = format!("{COOKIE}={token}").parse().unwrap();
            headers.insert(header::COOKIE, cookie);
        }
        match soon(client_async(request, stream)).await {
            Ok((socket, _)) => Ok(Browser {
                socket,
                shown: 0,
                confirms: true,
            }),
            Err(Error::Http(reply)) => Err(reply.status().as_u16()),
            Err(error) => panic!("{error}"),
        }
    }

    /// The activity about terminals, oldest first: what was done, how it went,
    /// and the details.
    pub async fn activity(&self) -> Vec<(String, String, Value)> {
        let rows = triple_c_web::activity::list(&self.pool, None, 200).await;
        let mut rows = rows.unwrap();
        rows.reverse();
        rows.retain(|row| row.action.ends_with("_terminal"));
        let each = rows.into_iter().map(|row| {
            assert_eq!(row.target_kind.as_deref(), Some("system"));
            assert_eq!(row.target_id, Some(self.system.0));
            assert_eq!(row.target_label.as_deref(), Some("box"));
            (row.action, row.result, row.detail)
        });
        each.collect()
    }

    pub async fn finish(self) {
        self.server.abort();
        let _ = self.server.await;
        super::drop_test_db(self.pool).await;
    }
}

/// A browser's end of an attached terminal.
pub struct Browser {
    pub socket: Socket,
    /// How much output it has read.
    pub shown: u64,
    /// Whether it says so, as the page does.
    pub confirms: bool,
}

/// How the service closed a connection, if it said so.
pub type End = Option<(u16, String)>;

impl Browser {
    pub async fn types(&mut self, text: &str) {
        self.send(Message::binary(text.to_owned())).await
    }

    pub async fn says(&mut self, control: Value) {
        self.send(Message::text(control.to_string())).await
    }

    pub async fn send(&mut self, message: Message) {
        soon(self.socket.send(message)).await.unwrap();
    }

    /// The next message that is no ping.
    pub async fn next(&mut self) -> Option<Message> {
        soon(async {
            loop {
                match self.socket.next().await?.ok()? {
                    Message::Ping(_) | Message::Pong(_) => {}
                    Message::Binary(bytes) => {
                        self.shown += bytes.len() as u64;
                        if self.confirms {
                            let shown = json!({ "type": "shown", "bytes": self.shown });
                            // The service may just have closed.
                            let _ = self.socket.send(Message::text(shown.to_string())).await;
                        }
                        return Some(Message::Binary(bytes));
                    }
                    message => return Some(message),
                }
            }
        })
        .await
    }

    /// Reads for as long as output comes, and returns how much that was.
    pub async fn takes_all(&mut self) -> usize {
        let quiet = Duration::from_millis(300);
        let before = self.shown;
        while let Ok(next) = tokio::time::timeout(quiet, self.next()).await {
            assert!(matches!(next, Some(Message::Binary(_))), "{next:?}");
        }
        (self.shown - before) as usize
    }

    /// Reads until exactly this has been shown.
    pub async fn shows(&mut self, expected: &str) {
        let mut shown = Vec::new();
        while shown.len() < expected.len() {
            match self.next().await {
                Some(Message::Binary(bytes)) => shown.extend_from_slice(&bytes),
                other => panic!("{other:?} after {shown:?}"),
            }
        }
        assert!(shown == expected.as_bytes(), "something else was shown");
    }

    /// Reads to the end: what was still shown, what the service said, and how
    /// it closed.
    pub async fn rest(&mut self) -> (Vec<u8>, Vec<String>, End) {
        let (mut shown, mut said) = (Vec::new(), Vec::new());
        loop {
            match self.next().await {
                Some(Message::Binary(bytes)) => shown.extend_from_slice(&bytes),
                Some(Message::Text(text)) => said.push(text.to_string()),
                Some(Message::Close(frame)) => {
                    let end = frame.map(|f| (f.code.into(), f.reason.to_string()));
                    // Nothing at all after it.
                    assert!(self.next().await.is_none());
                    return (shown, said, end);
                }
                Some(other) => panic!("{other:?}"),
                None => return (shown, said, None),
            }
        }
    }

    /// The code the service closed with, or 0 if it just went.
    pub async fn closed(&mut self) -> u16 {
        self.rest().await.2.map_or(0, |(code, _)| code)
    }
}
