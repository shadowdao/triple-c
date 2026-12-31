//! How long a key in a terminal takes to show while files are downloaded or uploaded, with the real agent
//! and the real program, over lines that are far or narrow: between the service and the system,
//! or between the browser and the service. What it finds is printed, and the goal is checked:
//! 99 of 100 keys at most 50 ms slower at 40 ms and 20 Mbit a second. It is not checked in front
//! of the browser: what waits there when somebody begins to type is out of the service's reach. It runs only when asked
//! for, in a release build, as `claude` beside an agent:
//!
//! ```sh
//! TRIPLEC_AGENT_TOKEN=stand-in-agent-token-0123456789abcdef triple-c-agent   # port 47900
//! # LIVE_FILES_ONLY="20 Mbit" measures only the lines with that in their names.
//! TCW_LIVE_AGENT=127.0.0.1:47900 cargo test --release --test live_files -- --ignored --nocapture
//! # Only a spoken call during an upload, on narrow lines:
//! LIVE_FILES_ONLY="5 Mbit" TCW_LIVE_AGENT=127.0.0.1:47900 cargo test --release --test live_files -- --ignored --nocapture a_call
//! ```

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::mpsc;
use tokio::time::{sleep, sleep_until, Instant};
use tokio_tungstenite::client_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use triple_c_web::agent::{Attached, ExecSpec, Output};
use triple_c_web::systems::SystemId;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::machine::{agent, Machine, Socket};
use common::terminals::Setup;
use common::Client;

/// What waits at the beginning of a line, as in a router.
const ROOM: f64 = 256.0 * 1024.0;

/// A line that all connections through it share, each direction by itself.
#[derive(Clone)]
struct Line {
    delay: Duration,
    /// Bytes in a second.
    rate: f64,
    is_free: [Arc<Mutex<Instant>>; 2],
}

impl Line {
    fn new(there_and_back: u64, mbit: f64) -> Line {
        let now = Arc::new(Mutex::new(Instant::now()));
        Line {
            delay: Duration::from_millis(there_and_back / 2),
            rate: mbit * 1e6 / 8.0,
            is_free: [now, Arc::new(Mutex::new(Instant::now()))],
        }
    }

    /// Another address for `to`, at the other end of the line.
    async fn to(&self, to: SocketAddr) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let line = self.clone();
        tokio::spawn(async move {
            while let Ok((near, _)) = listener.accept().await {
                let far = TcpStream::connect(to).await.unwrap();
                near.set_nodelay(true).unwrap();
                far.set_nodelay(true).unwrap();
                let (near, far) = (near.into_split(), far.into_split());
                line.carry(near.0, far.1, 0);
                line.carry(far.0, near.1, 1);
            }
        });
        address
    }

    fn carry(&self, mut from: OwnedReadHalf, mut to: OwnedWriteHalf, direction: usize) {
        let (line, is_free) = (self.clone(), self.is_free[direction].clone());
        let (enter, mut leave) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
        tokio::spawn(async move {
            let mut piece = vec![0; 16 * 1024];
            while let Ok(size @ 1..) = from.read(&mut piece).await {
                let arrives = loop {
                    let wait = {
                        let mut free = is_free.lock().unwrap();
                        let now = Instant::now();
                        let queue = free.saturating_duration_since(now);
                        let most = Duration::from_secs_f64(ROOM / line.rate);
                        if queue <= most {
                            let takes = Duration::from_secs_f64(size as f64 / line.rate);
                            *free = (*free).max(now) + takes;
                            break *free + line.delay;
                        }
                        now + (queue - most)
                    };
                    sleep_until(wait).await;
                };
                if enter.send((arrives, piece[..size].to_vec())).is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            while let Some((at, piece)) = leave.recv().await {
                sleep_until(at).await;
                if to.write_all(&piece).await.is_err() {
                    return;
                }
            }
        });
    }
}

/// The connector's own connection: its buffers decide what waits before a line.
async fn dial(service: SocketAddr, authorization: &str) -> Socket {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_send_buffer_size(256 * 1024).unwrap();
    let stream = socket.connect(service).await.unwrap();
    stream.set_nodelay(true).unwrap();
    let mut request = format!("ws://{service}/connect")
        .into_client_request()
        .unwrap();
    let authorization = authorization.parse().unwrap();
    request.headers_mut().insert("authorization", authorization);
    let config = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(3 * 64 * 1024);
    client_async_with_config(request, stream, Some(config))
        .await
        .unwrap()
        .0
}

/// Somebody at a terminal: a key goes to the service, on to the system, and back.
struct Typist {
    near: TcpStream,
    terminal: Attached,
}

impl Typist {
    /// How long one key takes to show, in milliseconds.
    async fn types(&mut self) -> f64 {
        let begin = Instant::now();
        // As long as a key and what a terminal shows for it.
        self.near.write_all(&[b'x'; 64]).await.unwrap();
        self.near.read_exact(&mut [0; 64]).await.unwrap();
        self.terminal.input.send("x".into()).await.unwrap();
        loop {
            match self.terminal.output.next().await.unwrap() {
                Output::Data(shown) if shown.contains(&b'x') => break,
                Output::Data(_) => {}
                Output::Ended(code) => panic!("the terminal ended with {code}"),
            }
        }
        begin.elapsed().as_secs_f64() * 1000.0
    }

    /// Types on, and says how long each key took, the shortest first.
    async fn types_for(&mut self, time: Duration) -> Vec<f64> {
        let (begin, mut took) = (Instant::now(), Vec::new());
        while begin.elapsed() < time {
            took.push(self.types().await);
            sleep(Duration::from_millis(
                40 + u64::from(rand::random::<u8>() / 2),
            ))
            .await;
        }
        took.sort_by(f64::total_cmp);
        took
    }
}

/// A spoken call, as it will go: a piece of sound every 20 ms in both directions, and all the
/// time it counts as typing. How long each piece was on its way there and back, in milliseconds.
async fn talks_for(typist: &mut Typist, time: Duration) -> Vec<f64> {
    const PIECE: usize = 1940;
    let (mut from, mut to) = typist.near.split();
    let (input, output) = (&mut typist.terminal.input, &mut typist.terminal.output);
    let count = (time.as_millis() / 20) as u32;
    let begin = Instant::now() + Duration::from_millis(20);
    let says = async {
        for number in 0..count {
            sleep_until(begin + number * Duration::from_millis(20)).await;
            if number % 25 == 0 {
                input.send("x".into()).await.unwrap();
            }
            to.write_all(&[0; PIECE]).await.unwrap();
        }
    };
    let hears = async {
        let mut took = Vec::new();
        for number in 0..count {
            from.read_exact(&mut [0; PIECE]).await.unwrap();
            let sent = begin + number * Duration::from_millis(20);
            took.push(sent.elapsed().as_secs_f64() * 1000.0);
        }
        took
    };
    let shows = async {
        while let Ok(Output::Data(_)) = output.next().await {}
        panic!("the terminal ended");
    };
    tokio::select! {
        ((), took) = async { tokio::join!(says, hears) } => took,
        () = shows => unreachable!(),
    }
}

fn at(keys: &[f64], part: f64) -> f64 {
    keys[((keys.len() - 1) as f64 * part).ceil() as usize]
}

async fn echo() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            stream.set_nodelay(true).unwrap();
            tokio::spawn(async move {
                let (mut from, mut to) = stream.split();
                let _ = tokio::io::copy(&mut from, &mut to).await;
            });
        }
    });
    address
}

async fn download(ann: &Client, system: SystemId, file: &str, through: SocketAddr) -> TcpStream {
    let path = format!("/api/systems/{}/files/download", system.0);
    let reply = ann
        .send(Method::POST, &path, Some(json!({ "path": file })))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let url = reply.json()["url"].as_str().unwrap().to_owned();
    let request = ann.request(Method::GET, &url).body(()).unwrap();
    let mut head = format!("GET {url} HTTP/1.1\r\n");
    for (name, value) in request.headers() {
        head += &format!("{name}: {}\r\n", value.to_str().unwrap());
    }
    if !request.headers().contains_key("host") {
        head += "Host: localhost\r\n";
    }
    let mut stream = TcpStream::connect(through).await.unwrap();
    stream
        .write_all(format!("{head}\r\n").as_bytes())
        .await
        .unwrap();
    stream
}

/// What goes on while somebody types.
#[derive(Clone, Copy)]
enum Load {
    Nothing,
    Downloads(usize),
    /// In pieces of so many KiB, and of so many while the person types. More than 512 only while
    /// the line is quick enough for them, as a page does.
    Upload(u64, u64),
}

impl Load {
    fn name(self) -> String {
        match self {
            Load::Nothing => "nothing".into(),
            Load::Downloads(count) => format!("downloads: {count}"),
            Load::Upload(most, typing) => format!("upload: {most}, {typing} KiB"),
        }
    }
}

/// Uploads as a page does, and counts what has come.
async fn upload(
    ann: Client,
    (system, folder): (SystemId, String),
    through: SocketAddr,
    [most, typing]: [u64; 2],
    come: Arc<AtomicU64>,
) {
    let mut stream = TcpStream::connect(through).await.unwrap();
    stream.set_nodelay(true).unwrap();
    let about = json!({
        "folder": folder, "name": "up", "source": "up", "size": 4u64 << 30, "changed": 1
    });
    let path = format!("/api/systems/{}/files/uploads", system.0);
    let request = ann.request(Method::PUT, &path).body(()).unwrap();
    let mut headers = String::new();
    for (name, value) in request.headers() {
        headers += &format!("{name}: {}\r\n", value.to_str().unwrap());
    }
    let (mut from, mut sum, mut is_typing) = (0, [0; 32], false);
    let mut is_quick = false;
    loop {
        let most = if is_quick { most } else { most.min(512) };
        let size = 1024 * if is_typing { typing } else { most };
        let hex = |sum: &[u8]| sum.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let before = hex(&sum);
        let piece = vec![0; size as usize];
        for block in piece.chunks(32 << 10) {
            sum = Sha256::digest([&sum, block].concat()).into();
        }
        let head = json!({ "upload": about, "from": from, "before": before, "after": hex(&sum) });
        let body = [format!("{head}\n").as_bytes(), &piece].concat();
        let head = format!(
            "PUT {path} HTTP/1.1\r\nhost: localhost\r\ncontent-length: {}\r\n{headers}\r\n",
            body.len()
        );
        let begin = Instant::now();
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
        let mut said = Vec::new();
        while !said.ends_with(b"\r\n\r\n") {
            said.push(stream.read_u8().await.unwrap());
        }
        let said = String::from_utf8(said).unwrap().to_lowercase();
        let length = said.split("content-length: ").nth(1).unwrap();
        let length = length.split("\r\n").next().unwrap().parse().unwrap();
        let mut answer = vec![0; length];
        stream.read_exact(&mut answer).await.unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        let most = if is_quick { 500 } else { 250 };
        is_quick = begin.elapsed() < Duration::from_millis(most) && (is_quick || size == 512 << 10);
        from += size;
        assert_eq!(answer["received"], from, "{answer}");
        is_typing = answer["typing"].as_bool().unwrap();
        come.fetch_add(size, Ordering::Relaxed);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "needs a real agent: see above"]
async fn keys_stay_quick_while_files_are_downloaded() {
    measure(
        &[Load::Nothing, Load::Downloads(1), Load::Downloads(2)],
        false,
    )
    .await;
}

fn uploads() -> Vec<Load> {
    let loads = std::env::var("LIVE_FILES_PIECES").unwrap_or("992-32".into());
    let mut all = vec![Load::Nothing];
    all.extend(loads.split(',').map(|load| {
        let (most, typing) = load.split_once('-').unwrap();
        Load::Upload(most.parse().unwrap(), typing.parse().unwrap())
    }));
    all
}

/// What a page does decides what waits in front of its own line, so the goal is checked there
/// too, but for the first keys after a pause.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "needs a real agent: see above"]
async fn keys_stay_quick_while_files_are_uploaded() {
    measure(&uploads(), false).await;
}

/// Its sound goes in front of the browser's line, where a piece of a file is before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "needs a real agent: see above"]
async fn a_call_is_measured_while_files_are_uploaded() {
    measure(&uploads(), true).await;
}

async fn measure(loads: &[Load], is_call: bool) {
    let to: SocketAddr = std::env::var("TCW_LIVE_AGENT").unwrap().parse().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("large");
    std::fs::File::create(&file)
        .unwrap()
        .set_len(15 << 30)
        .unwrap();
    let file = file.to_str().unwrap();
    let mut missed = Vec::new();
    let only = std::env::var("LIVE_FILES_ONLY").unwrap_or_default();
    println!("| line | load | MB/s alone | while typing | key 50 % | 90 % | 99 % | longest | first key after a pause: middle, longest | longest in the second after it |");
    for (name, narrow, delay, mbit) in [
        ("same machine", "system", 0, 1e6),
        ("system 40 ms, wide", "system", 40, 1e6),
        ("system 40 ms, 100 Mbit", "system", 40, 100.0),
        ("system 40 ms, 20 Mbit", "system", 40, 20.0),
        ("browser 40 ms, 100 Mbit", "browser", 40, 100.0),
        ("browser 40 ms, 20 Mbit", "browser", 40, 20.0),
        ("browser 40 ms, 5 Mbit", "browser", 40, 5.0),
        ("browser 80 ms, 5 Mbit", "browser", 80, 5.0),
    ]
    .into_iter()
    .filter(|(name, ..)| name.contains(&*only))
    {
        let setup = Setup::empty(|_| {}).await;
        let (line, wide) = (Line::new(delay, mbit), Line::new(0, 1e6));
        let (of_system, of_browser) = match narrow {
            "system" => (&line, &wide),
            _ => (&wide, &line),
        };
        let system = add_system(&setup.pool, setup.ann, "box").await;
        let (credential, ..) = enrol(&setup.pool, system).await;
        let connector = agent(move |mut stream| async move {
            let mut agent = TcpStream::connect(to).await.unwrap();
            agent.set_nodelay(true).unwrap();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
        });
        let service = of_system.to(setup.address).await;
        let socket = dial(service, &with_credential(&credential)).await;
        let _machine = Machine::on(socket, connector).await;
        let client = loop {
            match setup.state.hub.agent(system) {
                Ok(client) => break client,
                Err(_) => sleep(Duration::from_millis(20)).await,
            }
        };
        let spec = ExecSpec {
            cmd: vec!["cat".into()],
            user: "claude".into(),
            working_dir: None,
            env: Vec::new(),
        };
        let near = TcpStream::connect(of_browser.to(echo().await).await)
            .await
            .unwrap();
        near.set_nodelay(true).unwrap();
        let mut typist = Typist {
            near,
            terminal: client.attach(&spec, 80, 24).await.unwrap(),
        };
        let ann = setup.ann().await;
        let through = of_browser.to(setup.address).await;
        let mut before = 0.0;
        for load in loads.iter().copied() {
            // From here on nobody has typed for a while.
            sleep(Duration::from_millis(5500)).await;
            let (come, mut tasks) = (Arc::new(AtomicU64::new(0)), Vec::new());
            if let Load::Upload(most, typing) = load {
                let to = (system, folder.path().to_str().unwrap().to_owned());
                let sizes = [most, typing];
                let client = setup.ann().await;
                tasks.push(tokio::spawn(upload(
                    client,
                    to,
                    through,
                    sizes,
                    come.clone(),
                )));
            }
            let count = match load {
                Load::Downloads(count) => count,
                _ => 0,
            };
            for _ in 0..count {
                let (mut stream, come) =
                    (download(&ann, system, file, through).await, come.clone());
                tasks.push(tokio::spawn(async move {
                    let mut piece = vec![0; 64 * 1024];
                    while let Ok(size @ 1..) = stream.read(&mut piece).await {
                        come.fetch_add(size as u64, Ordering::Relaxed);
                    }
                }));
            }
            sleep(Duration::from_secs(1)).await;
            let speed = async |time: Duration| {
                let (begin, had) = (Instant::now(), come.load(Ordering::Relaxed));
                sleep(time).await;
                (come.load(Ordering::Relaxed) - had) as f64 / begin.elapsed().as_secs_f64() / 1e6
            };
            let alone = speed(Duration::from_secs(3)).await;
            assert!(
                alone > 0.0 || matches!(load, Load::Nothing),
                "nothing comes"
            );
            if is_call {
                // The first second is by itself: a large piece may be on its way.
                for _ in 0..5 {
                    let begin = come.load(Ordering::Relaxed);
                    let took = talks_for(&mut typist, Duration::from_secs(8)).await;
                    let meanwhile = (come.load(Ordering::Relaxed) - begin) as f64 / 8e6;
                    let (first, rest) = took.split_at(50);
                    let late = first.iter().filter(|took| **took > delay as f64 + 100.0);
                    let (first_most, late) =
                        (first.iter().copied().fold(0.0, f64::max), late.count());
                    let mut rest = rest.to_vec();
                    rest.sort_by(f64::total_cmp);
                    let [middle, nearly, longest] = [0.5, 0.99, 1.0].map(|part| at(&rest, part));
                    println!("| {name} | {} | {alone:.2} | {meanwhile:.2} | first second: longest {first_most:.0}, {late} pieces over 100 late | then {middle:.0} | {nearly:.0} | {longest:.0} |", load.name());
                    sleep(Duration::from_millis(7000)).await;
                }
            }
            let (mut firsts, mut seconds) = (Vec::new(), Vec::new());
            for _ in 0..if matches!(load, Load::Nothing) { 0 } else { 5 } {
                firsts.push(typist.types().await);
                seconds.extend(typist.types_for(Duration::from_secs(1)).await);
                sleep(Duration::from_millis(5500)).await;
            }
            firsts.sort_by(f64::total_cmp);
            seconds.sort_by(f64::total_cmp);
            let (keys, meanwhile) = tokio::join!(
                typist.types_for(Duration::from_secs(25)),
                speed(Duration::from_secs(25))
            );
            let [middle, most, nearly, longest] = [0.5, 0.9, 0.99, 1.0].map(|part| at(&keys, part));
            let firsts = match load {
                Load::Nothing => String::new(),
                _ => format!(
                    "{:.0}, {:.0} | {:.0}",
                    at(&firsts, 0.5),
                    at(&firsts, 1.0),
                    at(&seconds, 1.0)
                ),
            };
            println!(
                    "| {name} | {} | {alone:.1} | {meanwhile:.1} | {middle:.0} | {most:.0} | {nearly:.0} | {longest:.0} | {firsts} |",
                    load.name()
                );
            if matches!(load, Load::Nothing) {
                before = nearly;
            } else if narrow == "system" && nearly > before + 50.0 {
                missed.push(format!(
                    "{name}, {}: {:.0} ms",
                    load.name(),
                    nearly - before
                ));
            }
            tasks.iter().for_each(|task| task.abort());
            if matches!(load, Load::Upload(..)) {
                // The piece that is on its way comes to its end.
                sleep(Duration::from_secs(2)).await;
                let path = format!("/api/systems/{}/files/uploads/give-up", system.0);
                let folder = folder.path().to_str().unwrap();
                let about = json!({
                    "folder": folder, "name": "up", "source": "up", "size": 4u64 << 30, "changed": 1
                });
                let reply = ann.send(Method::POST, &path, Some(about)).await;
                assert_eq!(reply.status, StatusCode::NO_CONTENT, "{}", reply.text());
            }
        }
        setup.finish().await;
    }
    assert!(missed.is_empty(), "keys are slower: {missed:?}");
}
