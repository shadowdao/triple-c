//! How long the sound of a call takes, from the microphone's worklet in a real browser to a program
//! in the system that listens as Claude does, and from that to the speaker's worklet; and what of
//! it is lost. Through the service, a connector's connection, the real agent, and the real sound
//! programs. For `triple-c-voice`, and for the trial that it is measured against, which goes
//! through the address of a port. `web/e2e/calls/measure.sh` sees to all that it needs:
//!
//! ```sh
//! web/e2e/calls/measure.sh       # says how to choose what is measured
//! ```
//!
//! For `triple-c-voice` the WebSocket of the page ends in this test, not in the service, which has
//! no route for it yet. What it then does is what the route will do.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::header;
use axum::response::Html;
use axum::routing::get;
use axum::serve::ListenerExt;
use axum::Router;
use bytes::{Buf, Bytes, BytesMut};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio::time::{interval, sleep, timeout};
use triple_c_web::agent::{AgentClient, Attached, ExecSpec, Output, TerminalInput};
use triple_c_web::updates::door::Leaf;

mod common;

use common::enrol::{enrol, with_credential};
use common::machine::{agent, Machine};
use common::ports::World;
use common::slow_line::{at, dial, download, echo, upload, Line, Typist};
use common::Client;

const STARTER: &str =
    r#"import os; exec(compile(os.environ.pop("VOICE"), "triple-c-voice", "exec"))"#;
/// From click to click, in samples and in milliseconds.
const EVERY: i64 = 47 * 510;
const PER_MS: f64 = 48.0;
/// Longer than anything takes, unless it hangs.
const HANGS: Duration = Duration::from_secs(90);

fn calls(name: &str) -> PathBuf {
    let here = std::env::var("CALLS").expect("CALLS is not set: use web/e2e/calls/measure.sh");
    PathBuf::from(here).join(name)
}

fn spec(cmd: &[&str], env: Vec<String>) -> ExecSpec {
    ExecSpec {
        cmd: cmd.iter().map(|word| word.to_string()).collect(),
        user: "claude".into(),
        working_dir: None,
        env,
    }
}

/// A click where it was found, or a place where the hum broke.
#[derive(Clone, Copy, Debug)]
struct Click {
    which: i64,
    at: f64,
    sample: i64,
}

#[derive(Default, Clone)]
struct Heard {
    clicks: Vec<Click>,
    /// When the hum broke.
    breaks: Vec<f64>,
    /// For how many samples there was none, and when that was over.
    silent: Vec<(f64, i64)>,
}

impl Heard {
    /// Milliseconds of the sound that never came, and those in which there was silence: in place
    /// of what is lost, or put in between.
    fn lost(&self) -> (f64, f64) {
        let silent: i64 = self.silent.iter().map(|one| one.1).sum();
        // By how much what comes later is later than it was, or earlier.
        let mut later = 0;
        for two in self.clicks.windows(2) {
            let mut steps = (two[1].which - two[0].which + 3) % 4 + 1;
            // Of a long time without any click this is only a part.
            let went_by = (two[1].at - two[0].at) * PER_MS / EVERY as f64;
            while (steps + 2) as f64 <= went_by {
                steps += 4;
            }
            later += two[1].sample - two[0].sample - steps * EVERY;
        }
        let lost = (silent - later).max(0);
        (lost as f64 / PER_MS, silent as f64 / PER_MS)
    }

    /// Without the silence before that: there was no sound yet, and it is said only when some comes.
    fn since(mut self, from: f64) -> Heard {
        for (at, count) in &mut self.silent {
            *count = (*count).min(((*at - from) * PER_MS).max(0.0) as i64);
        }
        self
    }

    fn between(&self, from: f64, to: f64) -> Heard {
        let is_in = |click: &&Click| (from..to).contains(&click.at);
        let is_in_too = |at: &&f64| (from..to).contains(*at);
        Heard {
            clicks: self.clicks.iter().filter(is_in).copied().collect(),
            breaks: self.breaks.iter().filter(is_in_too).copied().collect(),
            silent: self
                .silent
                .iter()
                .filter(|one| is_in_too(&&one.0))
                .copied()
                .collect(),
        }
    }
}

#[test]
fn silence_in_place_of_sound_is_lost_and_what_is_put_in_is_not() {
    let piece = 960;
    let heard = |later: i64, silent: i64, gone_by: i64| {
        let click = |n: i64, sample| Click {
            which: n % 4,
            at: (n * EVERY) as f64 / PER_MS,
            sample,
        };
        let after = |n: i64| click(n, n * EVERY + later);
        Heard {
            clicks: vec![
                click(0, 0),
                click(1, EVERY),
                after(2 + gone_by),
                after(3 + gone_by),
            ],
            silent: vec![(600.0, silent)],
            ..Heard::default()
        }
    };
    for (later, silent, gone_by, found) in [
        (0, 0, 0, (0.0, 0.0)),
        // Gone, replaced, put in, and put in where as much is gone.
        (-piece, 0, 0, (20.0, 0.0)),
        (0, piece, 0, (20.0, 20.0)),
        (piece, piece, 0, (0.0, 20.0)),
        (0, 5 * piece, 0, (100.0, 100.0)),
        // Two seconds that are gone, and two of silence.
        (-4 * EVERY, 0, 4, (1997.5, 0.0)),
        (0, 4 * EVERY, 4, (1997.5, 1997.5)),
    ] {
        assert_eq!(heard(later, silent, gone_by).lost(), found);
    }
}

#[test]
fn silence_before_a_call_is_not_lost() {
    // Of a second of silence that ends at 600, a tenth lies in the call.
    let heard = Heard {
        silent: vec![(600.0, 48_000), (400.0, 4_800), (900.0, 960)],
        ..Heard::default()
    };
    assert_eq!(heard.since(500.0).lost(), (120.0, 120.0));
}

/// How long each click of `from` took to `to`, the shortest first, and how many never came.
fn ways(from: &Heard, to: &Heard) -> (Vec<f64>, usize) {
    let (mut took, mut missing) = (Vec::new(), 0);
    for click in &from.clicks {
        let is_it = |one: &&Click| {
            one.which == click.which && (-1.0..1900.0).contains(&(one.at - click.at))
        };
        match to.clicks.iter().find(is_it) {
            Some(one) => took.push(one.at - click.at),
            None => missing += 1,
        }
    }
    took.sort_by(f64::total_cmp);
    (took, missing)
}

fn part(sorted: &[f64], share: f64) -> f64 {
    match sorted.len() {
        0 => f64::NAN,
        _ => at(sorted, share),
    }
}

/// One line of `call-echo`, or one thing that `probe.js` found.
#[derive(Deserialize)]
struct Said {
    name: Option<String>,
    heard: Option<i64>,
    played: Option<i64>,
    click: Option<i64>,
    broken: Option<i64>,
    silent: Option<i64>,
    #[serde(default)]
    at: f64,
    #[serde(default)]
    sample: i64,
    listens: Option<bool>,
}

/// `call-echo` in the system.
struct Claude {
    program: Child,
    heard: Arc<Mutex<(Heard, Heard)>>,
}

impl Claude {
    async fn new(what: &str) -> Claude {
        let mut program = Command::new("python3")
            .args(["-I", calls("call-echo").to_str().unwrap(), what])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(program.stdout.take().unwrap()).lines();
        let heard = Arc::<Mutex<(Heard, Heard)>>::default();
        let (all, (listens, is_there)) = (heard.clone(), tokio::sync::oneshot::channel());
        let mut listens = Some(listens);
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let said: Said = serde_json::from_str(&line).unwrap();
                let (at, sample) = (said.at, said.sample);
                let mut all = all.lock().unwrap();
                if let Some(which) = said.heard {
                    all.0.clicks.push(Click { which, at, sample });
                }
                if let Some(which) = said.played {
                    all.1.clicks.push(Click { which, at, sample });
                }
                all.0.breaks.extend(said.broken.map(|_| at));
                all.0.silent.extend(said.silent.map(|count| (at, count)));
                if said.listens.is_some() {
                    listens.take().map(|told| told.send(()));
                }
            }
        });
        timeout(HANGS, is_there).await.unwrap().unwrap();
        Claude { program, heard }
    }

    /// What it heard, and what it played.
    async fn ends(mut self) -> (Heard, Heard) {
        self.program.kill().await.unwrap();
        let heard = self.heard.lock().unwrap().clone();
        heard
    }
}

/// A browser on a page.
struct Browser {
    program: Child,
    lines: Lines<BufReader<ChildStdout>>,
}

#[derive(Deserialize)]
struct Session {
    #[serde(default)]
    on: f64,
    found: Option<Vec<Said>>,
    numbers: Option<BTreeMap<String, f64>>,
    state: Option<String>,
    error: Option<String>,
}

impl Browser {
    fn new(page: SocketAddr, sessions: usize, seconds: u64) -> Browser {
        let mut program = Command::new("node")
            .arg(calls("listen.mjs"))
            // Only there a page may have the microphone without TLS.
            .arg(format!("http://localhost:{}/", page.port()))
            .arg(calls("signal.wav"))
            .args([sessions.to_string(), seconds.to_string()])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let lines = BufReader::new(program.stdout.take().unwrap()).lines();
        Browser { program, lines }
    }

    async fn says(&mut self, longest: Duration) -> Session {
        let line = timeout(longest, self.lines.next_line()).await;
        let line = line.expect("the browser hangs").unwrap();
        let said: Session = serde_json::from_str(&line.expect("the browser ended")).unwrap();
        assert!(said.error.is_none(), "{:?}", said.error);
        said
    }

    /// When the sound was on, what the microphone had and what the speaker gave.
    async fn session(&mut self, seconds: u64) -> (f64, Heard, Heard, String) {
        let all = self.says(HANGS + Duration::from_secs(seconds)).await;
        let (mut mic, mut speaker) = (Heard::default(), Heard::default());
        for one in all.found.unwrap() {
            let heard = match one.name.as_deref() {
                Some("mic") => &mut mic,
                _ => &mut speaker,
            };
            heard.breaks.extend(one.broken.map(|_| one.at));
            heard.silent.extend(one.silent.map(|count| (one.at, count)));
            if let Some(which) = one.click {
                let (at, sample) = (one.at, one.sample);
                heard.clicks.push(Click { which, at, sample });
            }
        }
        let numbers = format!("{:?} {:?}", all.state.unwrap(), all.numbers);
        (all.on, mic, speaker, numbers)
    }
}

/// What has the sound: the trial at its port, or `triple-c-voice`.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Which {
    Trial,
    Ours,
}

/// The page of the trial for a browser that has the way in already: only the heads of its
/// requests are made to what the browser would say at the address of the port.
async fn trial(world: &World, service: SocketAddr) -> SocketAddr {
    let port = std::env::var("TRIAL_PORT").unwrap().parse().unwrap();
    let name = world.open(port).await;
    let browser = world.let_in(&name).await;
    let cookie = format!("__Host-tcw-port={}", browser.token());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut near, _)) = listener.accept().await {
            let (name, cookie) = (name.clone(), cookie.clone());
            tokio::spawn(async move {
                near.set_nodelay(true).unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    match near.read_u8().await {
                        Ok(byte) => head.push(byte),
                        Err(_) => return,
                    }
                }
                let head = String::from_utf8(head).unwrap();
                let is_socket = head.to_lowercase().contains("\r\nupgrade: websocket");
                let mut sent = String::new();
                for line in head.trim_end().split("\r\n") {
                    let what = line.split(':').next().unwrap().to_lowercase();
                    match &*what {
                        "host" => sent += &format!("Host: {name}.example.com\r\n"),
                        "origin" => sent += &format!("Origin: https://{name}.example.com\r\n"),
                        // Or the next request would come without being changed.
                        "connection" if !is_socket => sent += "Connection: close\r\n",
                        _ => sent += &format!("{line}\r\n"),
                    }
                }
                sent += &format!("Cookie: {cookie}\r\n\r\n");
                let mut far = TcpStream::connect(service).await.unwrap();
                far.set_nodelay(true).unwrap();
                far.write_all(sent.as_bytes()).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut near, &mut far).await;
            });
        }
    });
    address
}

/// A page with a route that starts `triple-c-voice` in the system.
async fn ours(client: AgentClient) -> SocketAddr {
    let page = async || Html(std::fs::read_to_string(calls("page.html")).unwrap());
    let worklet = async || {
        let text = std::fs::read_to_string(calls("worklet.js")).unwrap();
        ([(header::CONTENT_TYPE, "text/javascript")], text)
    };
    let sound = async move |upgrade: WebSocketUpgrade| {
        upgrade.on_upgrade(async move |socket| call(socket, client).await)
    };
    let routes = Router::new()
        .route("/", get(page))
        .route("/worklet.js", get(worklet))
        .route("/sound", get(sound));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let listener = listener.tap_io(|stream| stream.set_nodelay(true).unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await });
    address
}

fn record(kind: u8, data: &[u8]) -> Bytes {
    let size = u16::try_from(data.len()).unwrap().to_be_bytes();
    [&[kind], &size[..], data].concat().into()
}

/// Whether downloads and uploads are slower during a call, as they are while somebody types. Without
/// it one sees what the sound itself bears, at the speed that they have beside the trial.
fn holds_back() -> bool {
    std::env::var("CALL_HOLDS_BACK").as_deref() != Ok("no")
}

/// Somebody at a terminal, for which everything else goes slowly.
async fn typing(client: &AgentClient) -> (TerminalInput, JoinHandle<()>) {
    let terminal = client.attach(&spec(&["cat"], Vec::new()), 80, 24).await;
    let Attached {
        input, mut output, ..
    } = terminal.unwrap();
    let reads = tokio::spawn(async move { while output.next().await.is_ok() {} });
    (input, reads)
}

async fn call(mut socket: WebSocket, client: AgentClient) {
    let command = [
        "timeout",
        "-k",
        "1",
        "10800",
        "/usr/bin/python3",
        "-I",
        "-c",
        STARTER,
    ];
    let text = std::fs::read_to_string(calls("triple-c-voice")).unwrap();
    let spec = spec(&command, vec![format!("VOICE={text}")]);
    let (mut typed, reads) = typing(&client).await;
    let room = client.terminal_room().unwrap();
    let mut program = client.pipe_in(room, &spec).await.unwrap();
    let mut renews = interval(Duration::from_secs(4));
    let mut said = BytesMut::new();
    // How long the page sent nothing, if that is more than two pieces: so one can tell a gap that
    // the browser made from one of what comes after it.
    let (mut came, mut waits) = (None, Vec::new());
    'call: loop {
        tokio::select! {
            _ = renews.tick(), if holds_back() => typed.send(Bytes::new()).await.unwrap(),
            from_page = socket.recv() => {
                let record = match from_page {
                    Some(Ok(Message::Binary(piece))) => {
                        let before = came.replace(std::time::Instant::now());
                        let waited = before.map_or(0, |one| one.elapsed().as_millis());
                        waits.extend((waited > 45).then_some(waited));
                        record(1, &piece)
                    }
                    Some(Ok(Message::Text(text))) => record(2, text.as_bytes()),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break,
                };
                if program.send(record).await.is_err() {
                    break;
                }
            }
            printed = program.next() => {
                let Ok(Output::Data(data)) = printed else { break };
                said.extend_from_slice(&data);
                while said.len() >= 3 {
                    let size = usize::from(u16::from_be_bytes([said[1], said[2]]));
                    if said.len() < 3 + size {
                        break;
                    }
                    let kind = said.get_u8();
                    said.advance(2);
                    let data = said.split_to(size).freeze();
                    let message = match kind {
                        1 => Message::Binary(data),
                        _ => Message::Text(String::from_utf8(data.to_vec()).unwrap().into()),
                    };
                    if socket.send(message).await.is_err() {
                        break 'call;
                    }
                }
            }
        }
    }
    reads.abort();
    if let Some(longest) = waits.iter().max() {
        println!(
            "| Ours | the page sent nothing for over 45 ms {} times, {longest} ms at most",
            waits.len()
        );
    }
}

/// What goes on besides the call.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Load {
    Nothing,
    Download,
    Upload,
}

fn chosen(name: &str, others: &str) -> Vec<String> {
    let given = std::env::var(name).ok().filter(|text| !text.is_empty());
    let given = given.unwrap_or(others.into());
    given.split(',').map(str::to_owned).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a real agent, a browser and the sound programs: see above"]
async fn the_sound_of_a_call_is_quick() {
    let seconds: u64 = chosen("CALL_SECONDS", "25")[0].parse().unwrap();
    println!("| what | line | besides | from | n | middle | 95 % | longest | clicks lost | ms lost | ms of silence | breaks |");
    for line in chosen("CALL_LINES", "same,20,5") {
        for which in chosen("CALL_WHICH", "trial,ours") {
            let which = match &*which {
                "trial" => Which::Trial,
                _ => Which::Ours,
            };
            for load in chosen("CALL_LOADS", "nothing,download,upload") {
                let load = match &*load {
                    "nothing" => Load::Nothing,
                    "download" => Load::Download,
                    _ => Load::Upload,
                };
                measure(which, &line, load, seconds).await;
            }
        }
    }
}

struct Place {
    world: World,
    _served: common::ports::Served,
    _machine: Machine,
    client: AgentClient,
    page: SocketAddr,
    service: SocketAddr,
}

async fn place(which: Which, line: &str) -> Place {
    let (delay, mbit) = match line {
        "same" => (0, 1e6),
        "20" => (40, 20.0),
        "5" => (80, 5.0),
        _ => panic!("same, 20 or 5"),
    };
    let to: SocketAddr = std::env::var("TCW_LIVE_AGENT").unwrap().parse().unwrap();
    let world = World::new().await;
    let served = world.serves(|_| {}).await;
    let (credential, ..) = enrol(&world.pool, world.system).await;
    let connector = agent(move |mut stream| async move {
        let mut agent = TcpStream::connect(to).await.unwrap();
        agent.set_nodelay(true).unwrap();
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
    });
    let service = Line::new(delay, mbit).to(served.address).await;
    let socket = dial(service, &with_credential(&credential)).await;
    let machine = Machine::on(socket, connector).await;
    world.state.hub.move_door(world.system, Leaf::Open);
    let client = loop {
        match world.state.hub.agent(world.system) {
            Ok(client) => break client,
            Err(_) => sleep(Duration::from_millis(20)).await,
        }
    };
    let page = match which {
        Which::Trial => trial(&world, served.address).await,
        Which::Ours => ours(client.clone()).await,
    };
    Place {
        service: served.address,
        world,
        _served: served,
        _machine: machine,
        client,
        page,
    }
}

async fn measure(which: Which, line: &str, load: Load, seconds: u64) {
    let place = place(which, line).await;
    let name = format!("| {which:?} | {line} | {load:?}");
    // Somebody who types slows everything else down, which nothing does for the trial.
    let types = load == Load::Nothing || (which == Which::Ours && holds_back());
    let besides = Besides::begin(&place, load, types).await;
    // PulseAudio of ours runs once a page has been there, and Claude comes after that.
    let mut first = Browser::new(place.page, 1, 1);
    first.says(HANGS).await;
    first.session(1).await;
    first.program.wait().await.unwrap();

    // How the sound begins, with Claude there already, and then the sound itself.
    for (what, sessions, seconds) in [
        ("measure", 5, 6),
        ("measure", 1, seconds),
        ("echo", 1, seconds),
    ] {
        let claude = Claude::new(what).await;
        let mut browser = Browser::new(place.page, sessions, seconds);
        let mut all = Vec::new();
        for _ in 0..sessions {
            browser.says(HANGS).await;
            all.push(browser.session(seconds).await);
        }
        let (heard, played) = claude.ends().await;
        browser.program.wait().await.unwrap();
        if sessions > 1 {
            let mut begins = [(0, 0.0, 0.0, 0); 2];
            let mut sum = |which: usize, from: Heard, to: &Heard, on: f64| {
                let till = on + 5000.0;
                let first = from.clicks.first().map_or(till, |one| one.at);
                let (took, missing) = ways(&from, &to.between(first, till + 1500.0));
                // What came in when the sound was just on is heard that much later, and not before.
                // Some time after the end the page is gone, and all is silence.
                let begin = on + took.first().copied().unwrap_or(0.0);
                let to = to.between(on, till + 500.0).since(begin);
                let ((lost, silent), one) = (to.lost(), &mut begins[which]);
                *one = (
                    one.0 + missing,
                    one.1 + lost,
                    one.2 + silent,
                    one.3 + to.breaks.len(),
                );
            };
            for (on, mic, speaker, _) in &all {
                sum(0, mic.between(*on, on + 5000.0), &heard, *on);
                sum(1, played.between(*on, on + 5000.0), speaker, *on);
            }
            for (from, (clicks, less, more, broken)) in ["in", "back"].iter().zip(begins) {
                println!("{name} | {from}, first 5 s of {sessions} | | | | | {clicks} | {less:.1} | {more:.1} | {broken} |");
            }
            continue;
        }
        let (on, mic, speaker, numbers) = all.pop().unwrap();
        // The first seconds are by themselves, and what is on its way at the end is not lost.
        let (from, to) = (on + 2000.0, on + 1000.0 * seconds as f64 - 2000.0);
        let mic = mic.between(from, to);
        let rows = match what {
            "echo" => vec![("round", mic, speaker)],
            _ => vec![
                ("in", mic, heard),
                ("back", played.between(from, to), speaker),
            ],
        };
        if let Some((_, from_page, _)) = rows.first() {
            let (less, more) = from_page.lost();
            let broken = from_page.breaks.len();
            println!("{name} | the browser's own microphone | | | | | | {less:.1} | {more:.1} | {broken} |");
        }
        for (way, from_there, there) in rows {
            let (took, missing) = ways(&from_there, &there);
            let there = there.between(from, to + 1000.0);
            let (broken, (less, more)) = (there.breaks.len(), there.lost());
            let [middle, most, longest] = [0.5, 0.95, 1.0].map(|share| part(&took, share));
            println!("{name} | {way} | {} | {middle:.0} | {most:.0} | {longest:.0} | {missing} | {less:.1} | {more:.1} | {broken} |", took.len());
        }
        println!("{name} | the page: {numbers}");
    }
    besides.end(&name).await;
    drop(place.client);
    drop(place._machine);
    drop(place._served);
    place.world.finish().await;
}

/// A file that comes or goes, and somebody who types, all the while.
struct Besides {
    tasks: Vec<JoinHandle<()>>,
    come: Arc<AtomicU64>,
    typist: JoinHandle<()>,
    keys: Arc<Mutex<Vec<f64>>>,
    before: Vec<f64>,
    begin: std::time::Instant,
    folder: tempfile::TempDir,
}

impl Besides {
    async fn begin(place: &Place, load: Load, types: bool) -> Besides {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("large");
        std::fs::File::create(&file)
            .unwrap()
            .set_len(15 << 30)
            .unwrap();
        let (come, mut tasks) = (Arc::new(AtomicU64::new(0)), Vec::new());
        let ann: Client =
            Client::signed_in(&place.world.router, &place.world.pool, place.world.ann).await;
        let system = place.world.system;
        match load {
            Load::Nothing => {}
            Load::Download => {
                let file = file.to_str().unwrap();
                let mut stream = download(&ann, system, file, place.service).await;
                let come = come.clone();
                tasks.push(tokio::spawn(async move {
                    let mut piece = vec![0; 64 * 1024];
                    while let Ok(size @ 1..) = stream.read(&mut piece).await {
                        come.fetch_add(size as u64, Ordering::Relaxed);
                    }
                }));
            }
            Load::Upload => {
                let to = (system, folder.path().to_str().unwrap().to_owned());
                tasks.push(tokio::spawn(upload(
                    ann,
                    to,
                    place.service,
                    [512, 32],
                    come.clone(),
                )));
            }
        }
        let terminal = place
            .client
            .attach(&spec(&["cat"], Vec::new()), 80, 24)
            .await;
        let near = TcpStream::connect(echo().await).await.unwrap();
        near.set_nodelay(true).unwrap();
        let mut typist = Typist {
            near,
            terminal: terminal.unwrap(),
        };
        let before = typist.types_for(Duration::from_secs(8)).await;
        let keys = Arc::<Mutex<Vec<f64>>>::default();
        let all = keys.clone();
        // Now and then: more often would keep everything else slow, also for the trial.
        let typist = tokio::spawn(async move {
            if !types {
                return;
            }
            loop {
                let took = typist.types().await;
                all.lock().unwrap().push(took);
                sleep(Duration::from_millis(900)).await;
            }
        });
        let begin = std::time::Instant::now();
        Besides {
            tasks,
            come,
            typist,
            keys,
            before,
            begin,
            folder,
        }
    }

    async fn end(self, name: &str) {
        self.typist.abort();
        self.tasks.iter().for_each(|task| task.abort());
        let speed =
            self.come.load(Ordering::Relaxed) as f64 / self.begin.elapsed().as_secs_f64() / 1e6;
        let mut keys = self.keys.lock().unwrap().clone();
        keys.sort_by(f64::total_cmp);
        println!(
            "{name} | keys: before {:.0}, {:.0}; in calls {:.0}, {:.0} (middle, 95 %); besides {speed:.2} MB/s",
            part(&self.before, 0.5), part(&self.before, 0.95), part(&keys, 0.5), part(&keys, 0.95),
        );
        // What nobody goes on with holds nothing but its folder, which goes now.
        drop(self.folder);
    }
}
