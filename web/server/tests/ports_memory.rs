//! How much memory the service holds for what is passed on to ports, if both sides send all
//! they can and take nothing. In a test binary of its own, which counts what is allocated by
//! the service, and not what the browsers and the machine beside it take.
//!
//! Run it with a limit on its memory: `prlimit --data=6442450944`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use axum::http::HeaderMap;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::time::{sleep, Instant};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use triple_c_mux::{drive_connector, drive_service, MuxStream, Timing};
use triple_c_web::hosts::PortName;
use triple_c_web::memory::{ADMISSIONS, PORT_REQUEST, PORT_STREAM};
use triple_c_web::ports::NotAdmitted;

mod common;

use common::machine::{agent, forever, soon, until};
use common::ports::*;

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

static HELD: AtomicUsize = AtomicUsize::new(0);
/// How many streams the machine got for the program.
static BEGUN: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// Whether this thread is no part of the service.
    static IS_OTHER: Cell<bool> = const { Cell::new(false) };
}

/// Notes before each allocation what it counts, so that it is taken off by whichever thread
/// frees it.
struct Counting;

/// As in `tests/memory.rs`: what glibc takes.
fn cost(layout: Layout) -> usize {
    (layout.size() + 8).next_multiple_of(16).max(32)
}

fn with_note(layout: Layout) -> (Layout, usize) {
    let before = layout.align().max(16);
    let whole = Layout::from_size_align(layout.size() + before, before);
    (whole.expect("it is a little larger"), before)
}

// SAFETY: what is returned is within an allocation of the system's that is larger by the
// note before it, which is a multiple of the alignment and has room for a `usize`.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let counts = match IS_OTHER.try_with(Cell::get) {
            Ok(true) => 0,
            _ => cost(layout),
        };
        let (whole, before) = with_note(layout);
        let pointer = System.alloc(whole);
        if pointer.is_null() {
            return pointer;
        }
        pointer.cast::<usize>().write(counts);
        HELD.fetch_add(counts, Relaxed);
        pointer.add(before)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let (whole, before) = with_note(layout);
        let pointer = pointer.sub(before);
        HELD.fetch_sub(pointer.cast::<usize>().read(), Relaxed);
        System.dealloc(pointer, whole);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A runtime for what is not the service.
fn elsewhere() -> Handle {
    let (sender, handle) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        IS_OTHER.set(true);
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_all().build().unwrap();
        sender.send(runtime.handle().clone()).unwrap();
        runtime.block_on(forever(()))
    });
    handle.recv().unwrap()
}

/// Waits until no more comes, and says how much there is.
async fn settled() -> usize {
    soon(async {
        let (mut last, mut since) = (0, Instant::now());
        while since.elapsed() < Duration::from_secs(2) {
            sleep(Duration::from_millis(20)).await;
            let held = HELD.load(Relaxed);
            if held.abs_diff(last) > 64 * KIB {
                (last, since) = (held, Instant::now());
            }
        }
        HELD.load(Relaxed)
    })
    .await
}

/// The same once there is more than `least`. A busy machine may send nothing for longer than
/// [`settled`] waits, and not all would have come.
async fn settled_above(least: usize) -> usize {
    until(|| HELD.load(Relaxed) > least).await;
    settled().await
}

/// An agent that is as hostile as the program: something listens on port 3000, which says
/// this, in the pieces that cost most, and takes nothing after the head.
async fn hostile(mut stream: MuxStream, begins: Vec<u8>, is_silent: bool) {
    let asked = head(&mut stream).await;
    let begin = |answer: String| answer.into_bytes();
    if asked.starts_with("POST /v1/exec ") {
        let listing = ": 0100007F:0BB8 00000000:0000 0A\n";
        let out = STANDARD.encode(listing);
        let body = json!({ "chunks": [{ "s": "out", "d": out }], "exit_code": 0 }).to_string();
        let answer = begin(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ));
        let _ = stream.write_all(&answer).await;
        let _ = stream.read_to_end(&mut Vec::new()).await;
        return;
    }
    let key = asked.lines().find_map(|line| {
        let (name, value) = line.split_once(": ")?;
        name.eq_ignore_ascii_case("sec-websocket-key")
            .then_some(value)
    });
    let accept = derive_accept_key(key.unwrap().as_bytes());
    let answer = begin(format!(
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    ));
    stream.write_all(&answer).await.unwrap();
    BEGUN.fetch_add(1, Relaxed);
    if is_silent {
        match forever(stream).await {}
    }
    // Messages as large as may be, of which the first begins the answer.
    let mut message = begins;
    message.resize(64 * KIB, b'x');
    let mut frame = vec![0x82, 127];
    frame.extend_from_slice(&(message.len() as u64).to_be_bytes());
    frame.extend_from_slice(&message);
    loop {
        // Each is a frame of its own on the connection.
        for piece in frame.chunks(32) {
            if stream.write_all(piece).await.is_err() || stream.flush().await.is_err() {
                return;
            }
        }
        let start = frame.len() - 64 * KIB;
        frame[start..].fill(b'x');
    }
}

/// Connects such a machine for the system of `world`.
fn connects(world: &World, other: &Handle, begins: &str, is_silent: bool) -> impl Sized {
    let (service, connector) = tokio::io::duplex(16 * KIB);
    let (opener, driver) = drive_service(service, Timing::default());
    tokio::spawn(driver);
    let begins = begins.as_bytes().to_vec();
    other.spawn(async move {
        let hostile = agent(move |stream| hostile(stream, begins.clone(), is_silent));
        drive_connector(connector, Timing::default(), move |stream| hostile(stream)).await
    });
    world.connects_to(opener)
}

/// Sends `head` and then all that is taken, and takes nothing.
async fn floods(address: std::net::SocketAddr, head: String) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let piece = [b'x'; 16 * KIB];
    while stream.write_all(&piece).await.is_ok() {}
    forever(stream).await;
}

/// Headers of nearly 32 KiB, in the pieces that cost most.
fn large(most: usize) -> String {
    let mut headers = String::new();
    for number in 0..60 {
        headers.push_str(&format!(
            "X-Large-{number}: {}\r\n",
            "a".repeat(most / 60 - 20)
        ));
    }
    headers
}

/// One after the other, since both count what the whole process holds.
#[tokio::test]
async fn what_ports_hold_is_what_is_counted() {
    let other = elsewhere();
    a_port_connection_holds_what_is_counted(&other, false).await;
    a_port_connection_holds_what_is_counted(&other, true).await;
    a_request_that_waits_holds_what_is_counted(&other).await;
    who_may_see_ports_takes_what_is_counted().await;
}

async fn a_port_connection_holds_what_is_counted(other: &Handle, is_websocket: bool) {
    let count = if is_websocket { 12 } else { 6 };
    BEGUN.store(0, Relaxed);
    let world = World::new().await;
    let begins = match is_websocket {
        true => format!(
            "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{}\r\n",
            large(30 * KIB)
        ),
        false => format!("HTTP/1.1 200 OK\r\n{}\r\n", large(30 * KIB)),
    };
    let _machine = connects(&world, other, &begins, false);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let served = world.serves(|_| ()).await;
    let more = match is_websocket {
        true => {
            "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n"
        }
        false => "Content-Length: 1000000000\r\n",
    };
    let method = if is_websocket { "GET /" } else { "POST /" };
    let head = browser.head(&name, method, &format!("{more}{}", large(24 * KIB)));
    let before = settled().await;
    let browsers: Vec<_> = (0..count)
        .map(|_| other.spawn(floods(served.address, head.clone())))
        .collect();
    // Once every one of them has a stream.
    until(|| BEGUN.load(Relaxed) == count).await;
    let budget = PORT_STREAM + PORT_REQUEST;
    // Less than this was not worth trying.
    let held = settled_above(before + count * (budget / 3 + 1)).await;
    let rooms = world.state.hub.ports();
    let another = rooms.stream(world.ann, is_websocket, Duration::ZERO).await;
    assert!(another.is_err(), "some of them are gone");
    let each = (held - before) / count;
    eprintln!(
        "a port connection: {} KiB, a WebSocket: {is_websocket}",
        each / KIB
    );
    assert!(each <= budget, "{each} of {budget}");
    assert!(each > budget / 3, "{each} of {budget}");
    browsers.iter().for_each(|browser| browser.abort());
    world.finish().await;
}

async fn a_request_that_waits_holds_what_is_counted(other: &Handle) {
    const COUNT: usize = 80;
    let world = World::new().await;
    let _machine = connects(&world, other, "", true);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let served = world.serves(|_| ()).await;
    // It is known who comes, or most of them would have to wait for that.
    let mut known = HeaderMap::new();
    let cookie = format!("__Host-tcw-port={}", browser.token());
    known.insert("cookie", cookie.parse().unwrap());
    let (state, parsed) = (&world.state, PortName::parse(&name).unwrap());
    let admitted = state.ports.admit(state, &parsed, &known, None).await;
    assert!(admitted.is_ok());
    // All streams are taken.
    let rooms = world.state.hub.ports();
    let mut taken = Vec::new();
    while let Ok(room) = rooms.stream(world.ann, false, Duration::ZERO).await {
        taken.push(room);
    }
    let head = browser.head(
        &name,
        "POST /",
        &format!("Content-Length: 1000000000\r\n{}", large(30 * KIB)),
    );
    let before = settled().await;
    let browsers: Vec<_> = (0..COUNT)
        .map(|_| other.spawn(floods(served.address, head.clone())))
        .collect();
    soon(async {
        let is_full = || {
            let mut free = Vec::new();
            while let Ok(room) = rooms.request(world.ann) {
                free.push(room);
            }
            free.len() <= 112 - COUNT
        };
        while !is_full() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let held = settled_above(before + COUNT * (PORT_REQUEST / 4 + 1)).await;
    let each = (held - before) / COUNT;
    eprintln!("a request that waits: {} KiB", each / KIB);
    assert!(each <= PORT_REQUEST, "{each} of {PORT_REQUEST}");
    assert!(each > PORT_REQUEST / 4, "{each} of {PORT_REQUEST}");
    browsers.iter().for_each(|browser| browser.abort());
    drop(taken);
    world.finish().await;
}

/// With as many cookies as are remembered, and as many names held back as each can have.
async fn who_may_see_ports_takes_what_is_counted() {
    /// What the limit on wrong ones takes at most: see `AgentLimit`.
    const LIMIT_ON_WRONG_ONES: usize = MIB;
    let world = World::new().await;
    let name = world.open(3000).await;
    let session = world.client.token.clone().unwrap();
    let names: Vec<String> = (0..64).map(|number| format!("{number:0>128}")).collect();
    let tokens: Vec<String> = (0..200).map(|number| format!("{number:0>43}")).collect();
    for token in &tokens {
        let insert = "INSERT INTO port_sessions
                      SELECT $1, id, $2, $3, now() FROM ports";
        sqlx::query(insert)
            .bind(&Sha256::digest(token)[..])
            .bind(&Sha256::digest(&session)[..])
            .bind(&names)
            .execute(&world.pool)
            .await
            .unwrap();
    }
    let parsed = PortName::parse(&name).unwrap();
    let state = &world.state;
    let before = settled().await;
    for token in &tokens {
        let mut headers = HeaderMap::new();
        let cookie = format!("__Host-tcw-port={token}");
        headers.insert("cookie", cookie.parse().unwrap());
        soon(async {
            loop {
                match state.ports.admit(state, &parsed, &headers, None).await {
                    Ok(admitted) => break assert_eq!(admitted.held_back.names().len(), 64),
                    // Only so many are looked up in a second.
                    Err(NotAdmitted::TooMany(_)) => sleep(Duration::from_millis(50)).await,
                    Err(why) => panic!("{why:?}"),
                }
            }
        })
        .await;
    }
    let held = settled().await.saturating_sub(before);
    eprintln!("200 admissions: {} KiB", held / KIB);
    assert!(held + LIMIT_ON_WRONG_ONES <= ADMISSIONS, "{held}");
    assert!(held > MIB, "{held}");
    world.finish().await;
}
