//! How much memory the machines of all users together can make the service
//! hold, and whether one user can keep the others from their terminals. In a
//! test binary of its own, which counts what is allocated.
//!
//! Run it with a limit on its memory: `prlimit --data=6442450944`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::future::Future;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::WebSocketUpgrade;
use axum::routing::{any, get};
use axum::Router;
use bytes::Bytes;
use futures_util::future::join_all;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, Instant};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use triple_c_mux::{drive_service, Opener, Timing};
use triple_c_web::agent::{
    AgentClient, AgentError, AgentToken, Attached, ExecSpec, Loopback, Output,
};
use triple_c_web::hub::{
    Hub, Registration, MOST_CONNECTIONS, MOST_PER_USER, MOST_STREAMS, MOST_STREAMS_PER_USER,
    MOST_TERMINALS, MOST_TERMINALS_PER_USER,
};
use triple_c_web::memory::{CONNECTION, MOST_PLAIN, PLAIN, STREAM};
use triple_c_web::serve::serve;
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use triple_c_web::terminals::MOST_ATTACHED;
use uuid::Uuid;

#[path = "common/machine.rs"]
mod machine;

use machine::{agent, forever, stand_in, wire, AGENT_TOKEN};

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

/// What glibc takes for an allocation: 8 bytes more, in steps of 16, and never
/// less than 32.
fn cost(layout: Layout) -> usize {
    (layout.size() + 8).next_multiple_of(16).max(32)
}

// SAFETY: it only passes everything on to the system's allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(cost(layout), Relaxed) + cost(layout);
        PEAK.fetch_max(held, Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD.fetch_sub(cost(layout), Relaxed);
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Runs a test while no other runs, since each needs the allocator to itself:
/// until its runtime is gone, with all that is left in it.
fn alone(test: impl Future<Output = ()>) {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    let runtime = runtime.enable_all().start_paused(true).build().unwrap();
    runtime.block_on(test);
}

/// A machine of a new system of `owner`.
fn machine_of(owner: Uuid) -> Caller {
    Caller {
        owner,
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    }
}

fn register(hub: &Hub, caller: Caller, opener: Opener) -> Option<(AgentClient, Registration)> {
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let registration = hub.register(caller, opener, token).ok()?;
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    Some((hub.agent(caller.system).unwrap(), registration))
}

fn spec() -> ExecSpec {
    ExecSpec {
        cmd: vec!["bash".into()],
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    }
}

/// Polls once, without waiting.
fn poll<F: Future>(what: F) -> Poll<F::Output> {
    pin!(what).poll(&mut Context::from_waker(Waker::noop()))
}

const DATA: u8 = 0;

/// Sends a multiple of 128 frames with `body`, or one. Says whether the
/// connection is still there.
async fn frames(
    to_service: &mut WriteHalf<DuplexStream>,
    id: u32,
    count: usize,
    body: &[u8],
) -> bool {
    let mut frame = vec![0, DATA, 0, 0];
    frame.extend_from_slice(&id.to_be_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(body);
    let some = frame.repeat(count.min(128));
    for _ in 0..count.div_ceil(128) {
        if to_service.write_all(&some).await.is_err() {
            return false;
        }
    }
    true
}

/// A connector that starts `most` terminals and commands, sends as much as it
/// may on each, in the pieces that cost most, and then reads nothing more. It
/// answers pings before it gets them.
async fn hostile(service: DuplexStream, most: usize) {
    let (mut from_service, mut to_service) = tokio::io::split(service);
    let mut requests = HashMap::<u32, Vec<u8>>::new();
    let (mut started, mut last) = (0, 0);
    while started < most {
        let Some((id, body)) = frame(&mut from_service).await else {
            return;
        };
        last = last.max(id);
        let request = requests.entry(id).or_default();
        request.extend(body);
        if request == b"p" {
            frames(&mut to_service, id, 1, b"p").await;
        }
        let text = String::from_utf8_lossy(request);
        let Some((head, _)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let key = head.lines().find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("sec-websocket-key")
                .then_some(value)
        });
        let answer = match key {
            Some(key) => {
                let accept = derive_accept_key(key.as_bytes());
                let mut answer = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\
                     Upgrade: websocket\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                )
                .into_bytes();
                let message = br#"{"type":"started","exec_id":"1"}"#;
                answer.extend_from_slice(&[0x81, message.len() as u8]);
                answer.extend_from_slice(message);
                answer
            }
            // A command, whose answer never ends.
            None => b"HTTP/1.1 200 OK\r\nContent-Length: 540672\r\n\r\n".to_vec(),
        };
        frames(&mut to_service, id, 1, &answer).await;
        // What comes on it now is no new request.
        requests.insert(id, vec![0]);
        started += 1;
        // All of the window but what the answer took.
        frames(&mut to_service, id, 8064, &[b'x'; 32]).await;
    }
    loop {
        // A connection may live as long as its pings are answered.
        for id in (last + 1..last + 40).filter(|id| id % 2 == 1) {
            if !frames(&mut to_service, id, 1, b"p").await {
                return;
            }
        }
        sleep(Duration::from_secs(5)).await;
    }
}

/// The next frame with data: its stream and body.
async fn frame(from_service: &mut ReadHalf<DuplexStream>) -> Option<(u32, Vec<u8>)> {
    loop {
        let mut header = [0; 12];
        from_service.read_exact(&mut header).await.ok()?;
        let number = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
        if header[1] == DATA && number(8) > 0 {
            let mut body = vec![0; number(8) as usize];
            from_service.read_exact(&mut body).await.ok()?;
            return Some((number(4), body));
        }
    }
}

#[test]
fn hostile_systems_of_many_users_stay_within_the_budget() {
    alone(hostile_systems_of_many_users());
}

async fn hostile_systems_of_many_users() {
    let hub = Hub::default();
    let before = HELD.load(Relaxed);
    PEAK.store(before, Relaxed);
    // More users than can use everything up, and all connections.
    let greedy = MOST_STREAMS.div_ceil(MOST_STREAMS_PER_USER);
    let mut left = MOST_STREAMS;
    let users = greedy + 3;
    let each = MOST_CONNECTIONS / users;
    let mut systems = Vec::new();
    let mut live = Vec::new();
    let mut all_terminals = 0;
    for _ in 0..users {
        let owner = Uuid::new_v4();
        let share = MOST_STREAMS_PER_USER.min(left);
        left -= share;
        all_terminals += MOST_TERMINALS_PER_USER.min(share);
        for n in 0..each {
            let (service, connector) = tokio::io::duplex(16 * KIB);
            let (opener, driver) = drive_service(service, Timing::default());
            let mine = (share + n) / each;
            live.push((tokio::spawn(driver), mine));
            tokio::spawn(hostile(connector, mine));
            let (client, registration) = register(&hub, machine_of(owner), opener).unwrap();
            let terminals = (MOST_TERMINALS_PER_USER.min(share) + n) / each;
            systems.push((
                client,
                registration,
                mine,
                terminals,
                share == MOST_STREAMS_PER_USER,
            ));
        }
    }
    let (opener, _driver) = drive_service(tokio::io::duplex(1).0, Timing::default());
    let another = register(&hub, machine_of(Uuid::new_v4()), opener);
    assert!(another.is_none(), "there is no end of connections");

    let start = Instant::now();
    sleep(Duration::from_millis(1)).await;
    let idle = HELD.load(Relaxed) - before;
    assert!(idle < MOST_CONNECTIONS * CONNECTION, "{idle}");
    let spec = spec();
    let attached = systems.iter().flat_map(|(client, _, _, terminals, _)| {
        let attach = || client.attach(&spec, 80, 24);
        std::iter::repeat_with(attach).take(*terminals)
    });
    let attached: Vec<_> = join_all(attached).await;
    let mut attached: Vec<Attached> = attached.into_iter().map(Result::unwrap).collect();
    assert_eq!(attached.len(), all_terminals);
    assert!(all_terminals > MOST_TERMINALS / 10 * 9);
    let mut commands = Vec::new();
    for (client, _, mine, terminals, _) in &systems {
        for _ in *terminals..*mine {
            let (client, spec) = (client.clone(), spec.clone());
            let command = async move { client.exec(&spec, usize::MAX).await };
            commands.push(tokio::spawn(command));
        }
    }
    assert_eq!(attached.len() + commands.len(), MOST_STREAMS);
    // Until everything has come that can.
    sleep(Duration::from_millis(1)).await;
    assert!(commands.iter().all(|command| !command.is_finished()));
    let received = HELD.load(Relaxed) - before;
    // Now as much as they take the other way.
    for terminal in &mut attached {
        let typed = Bytes::from_static(&[b'x'; 64 * KIB]);
        while poll(terminal.input.send(typed.clone())) == Poll::Ready(Ok(())) {}
        tokio::task::yield_now().await;
        let _ = poll(terminal.input.send(typed));
    }
    let full = HELD.load(Relaxed) - before;
    // Neither those who have all of theirs nor anybody else gets one more.
    let nobody_gets_one = || {
        systems.iter().all(|(client, .., has_all)| {
            let why = match has_all {
                true => AgentError::Busy,
                false => AgentError::Full,
            };
            poll(client.health()) == Poll::Ready(Err(why))
        })
    };
    assert!(nobody_gets_one());

    // Giving them up does not help as long as the machines take nothing.
    attached.truncate(MOST_STREAMS / 2);
    for _ in 0..3 {
        sleep(Duration::from_millis(1)).await;
        assert!(nobody_gets_one());
    }
    assert_eq!(start.elapsed().as_secs(), 0);
    assert!(live.iter().all(|(driver, _)| !driver.is_finished()));

    // The connections that cannot send end, though their pings are answered.
    for (driver, mine) in live {
        if mine == 0 {
            driver.abort();
        }
        let _ = driver.await;
    }
    assert!(start.elapsed() < Duration::from_secs(60));
    let peak = PEAK.load(Relaxed) - before;
    eprintln!(
        "idle {} MiB, received {} MiB, full {} MiB, at most {} MiB",
        idle / MIB,
        received / MIB,
        full / MIB,
        peak / MIB
    );
    // Without what the connections may take, which is not tried here: that would
    // hide a stream that takes more than it should.
    let (streams, budget) = (peak - idle, MOST_STREAMS * STREAM);
    assert!(streams < budget, "{streams} of {budget}");
    // It was worth trying.
    assert!(streams > budget / 4 * 3, "{streams} of {budget}");

    // Everything is there again, once nobody holds what is left.
    commands.iter().for_each(|command| command.abort());
    drop((attached, commands, systems));
    sleep(Duration::from_secs(60)).await;
    let left = HELD.load(Relaxed) - before;
    assert!(left < MIB, "{left}");
    let mut open = Vec::new();
    for _ in 0..greedy {
        let owner = Uuid::new_v4();
        for _ in 0..2 {
            let silent = agent(async |stream| match forever(stream).await {});
            open.push(register(&hub, machine_of(owner), wire(silent)).unwrap());
        }
    }
    let mut waiting = Vec::new();
    for (client, _) in &open {
        for _ in 0..MOST_STREAMS_PER_USER / 2 {
            let mut call = Box::pin(client.health());
            if poll(call.as_mut()).is_pending() {
                waiting.push(call);
            }
        }
    }
    assert_eq!(waiting.len(), MOST_STREAMS);
}

/// Attaches to as many terminals as a person can, and does everything else
/// that can go on beside them.
async fn works(client: &AgentClient) {
    let spec = spec();
    let attached = join_all((0..MOST_ATTACHED).map(|_| client.attach(&spec, 80, 24))).await;
    let mut attached: Vec<Attached> = attached.into_iter().map(Result::unwrap).collect();
    // As when every window is resized at once, and the lists are looked at.
    let resized = attached.iter().map(|terminal| &terminal.id);
    let resized = join_all(resized.map(|id| client.resize(id, 100, 30)));
    let commands = join_all((0..20).map(|_| client.exec(&spec, 1000)));
    let (resized, commands) = tokio::join!(resized, commands);
    // The stand-in does not know how to.
    assert!(resized.iter().all(|r| *r == Err(AgentError::Refused(404))));
    assert!(commands.iter().all(|done| done.is_ok()));
    for terminal in &mut attached {
        terminal.input.send(Bytes::from("typed")).await.unwrap();
        let shown = terminal.output.next().await.unwrap();
        assert_eq!(shown, Output::Data(Bytes::from("typed")));
    }
}

#[test]
fn one_user_cannot_use_up_the_streams_of_all() {
    alone(one_user());
}

async fn one_user() {
    let hub = Hub::default();
    let (mallory, ann) = (Uuid::new_v4(), Uuid::new_v4());
    let (anns, _live) = register(&hub, machine_of(ann), wire(stand_in("ann"))).unwrap();
    // Machines that take every request and answer none.
    let silent = || wire(agent(async |stream| match forever(stream).await {}));
    let machines: Vec<_> = (0..MOST_PER_USER)
        .map(|_| (machine_of(mallory), silent()))
        .map(|(machine, opener)| (machine, register(&hub, machine, opener).unwrap()))
        .collect();
    assert!(register(&hub, machine_of(mallory), silent()).is_none());

    let spec = spec();
    /// Why it failed, which it always does here.
    type Call<'a> = Pin<Box<dyn Future<Output = Option<AgentError>> + 'a>>;
    let ask_all = || {
        let mut waiting: Vec<Call> = Vec::new();
        // First as many terminals as there can be, then everything else.
        for (is_terminal, most) in [
            (true, MOST_TERMINALS_PER_USER),
            (false, MOST_STREAMS_PER_USER),
        ] {
            for _ in 0..10 {
                for (_, (client, _)) in &machines[1..] {
                    let mut call: Call = match is_terminal {
                        true => Box::pin(async { client.attach(&spec, 80, 24).await.err() }),
                        false => Box::pin(async { client.health().await.err() }),
                    };
                    match poll(call.as_mut()) {
                        Poll::Pending => waiting.push(call),
                        Poll::Ready(refused) => assert_eq!(refused, Some(AgentError::Busy)),
                    }
                }
            }
            assert_eq!(waiting.len(), most);
        }
        waiting
    };
    let waiting = ask_all();
    works(&anns).await;

    // Connecting again gives nobody more.
    let (machine, (old, _)) = &machines[0];
    let (new, _live) = register(&hub, *machine, silent()).unwrap();
    assert_eq!(new.health().await, Err(AgentError::Busy));
    assert_eq!(old.health().await, Err(AgentError::NotConnected));
    works(&anns).await;

    // Once those are given up there is room for as many again.
    for refused in join_all(waiting).await {
        assert_eq!(refused, Some(AgentError::TimedOut));
    }
    sleep(Duration::from_millis(1)).await;
    assert_eq!(new.health().await, Err(AgentError::TimedOut));
    sleep(Duration::from_millis(1)).await;
    let waiting = ask_all();
    works(&anns).await;
    drop(waiting);
}

#[test]
fn ports_take_nothing_from_terminals() {
    alone(ports_beside_terminals());
}

/// With every place for ports taken by one user, and then by five, which are more than can
/// have all. That user's are all on the connection that the terminals are on.
async fn ports_beside_terminals() {
    let hub = Hub::default();
    let rooms = hub.ports();
    let spec = spec();
    let machines: Vec<_> = (0..5)
        .map(|_| {
            let owner = Uuid::new_v4();
            let (client, live) = register(&hub, machine_of(owner), wire(stand_in("one"))).unwrap();
            (owner, client, live)
        })
        .collect();
    let another = machine_of(Uuid::new_v4());
    let (anothers, _live) = register(&hub, another, wire(stand_in("another"))).unwrap();
    let mut held = Vec::new();
    let mut requests = Vec::new();
    let mut waiting = Vec::new();
    while let Ok(place) = rooms.waiting() {
        waiting.push(place);
    }
    for (number, (owner, client, _)) in machines.iter().enumerate() {
        while let Ok(request) = rooms.request(*owner) {
            requests.push(request);
        }
        for lasts in [true, false] {
            while let Ok(room) = rooms.stream(*owner, lasts, Duration::ZERO).await {
                let channel = client.dial_in(room, 3000, Loopback::V4, 60 * MINUTE).await;
                held.push(channel.unwrap());
            }
        }
        if number == 0 {
            assert_eq!((requests.len(), held.len()), (112, 18));
            // All else that a person can have at once, on this system and another of theirs.
            let second = machine_of(*owner);
            let (second, _live) = register(&hub, second, wire(stand_in("second"))).unwrap();
            let here = join_all((0..46).map(|_| client.attach(&spec, 80, 24)));
            let there = MOST_TERMINALS_PER_USER - 46;
            let there = join_all((0..there).map(|_| second.attach(&spec, 80, 24)));
            let (here, there) = tokio::join!(here, there);
            assert!(here.iter().chain(&there).all(Result::is_ok));
            let calls = MOST_STREAMS_PER_USER - MOST_TERMINALS_PER_USER;
            let calls = join_all((0..calls).map(|_| second.exec(&spec, 1000))).await;
            assert!(calls.iter().all(Result::is_ok));
            drop((here, there));
            sleep(Duration::from_secs(1)).await;
        }
        if number == 0 || number == 4 {
            for (_, client, _) in &machines {
                // As many terminals as a person can have, and a list of them.
                let attached = (0..MOST_ATTACHED).map(|_| client.attach(&spec, 80, 24));
                let attached = join_all(attached).await;
                assert!(attached.iter().all(Result::is_ok));
                assert!(client.exec(&spec, 1000).await.is_ok());
                // And as many calls as the connection still has places for.
                let ids = attached.iter().flatten().map(|terminal| &terminal.id);
                let resized = join_all(ids.map(|id| client.resize(id, 100, 30))).await;
                assert!(resized.iter().all(|r| *r == Err(AgentError::Refused(404))));
                drop(attached);
                sleep(Duration::from_secs(1)).await;
            }
            works(&anothers).await;
            sleep(Duration::from_secs(1)).await;
        }
    }
    assert_eq!((requests.len(), held.len()), (200, 64));
    drop(waiting);
}

const MINUTE: Duration = Duration::from_secs(60);

#[test]
fn an_answer_takes_no_more_room_than_it_may() {
    alone(an_answer_in_small_pieces());
}

/// The room for it is there from the start: growing would take twice as much
/// while everything moves, and the last time more than is needed.
async fn an_answer_in_small_pieces() {
    const MOST: usize = 528 * KIB;
    let opener = wire(agent(async |mut stream| {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {MOST}\r\n\r\n");
        stream.write_all(head.as_bytes()).await.unwrap();
        for _ in 0..520 {
            stream.write_all(&[b' '; KIB]).await.unwrap();
            // So that the reader keeps up.
            sleep(Duration::from_millis(1)).await;
        }
        forever(stream).await;
    }));
    let hub = Hub::default();
    let (client, _live) = register(&hub, machine_of(Uuid::new_v4()), opener).unwrap();
    let spec = spec();
    let mut command = pin!(client.exec(&spec, usize::MAX));
    let _ = poll(command.as_mut());
    let before = HELD.load(Relaxed);
    PEAK.store(before, Relaxed);

    let waited = tokio::time::timeout(Duration::from_secs(5), command.as_mut()).await;

    assert!(waited.is_err(), "it has not said everything yet");
    let peak = PEAK.load(Relaxed) - before;
    assert!(
        (MOST..MOST + 200 * KIB).contains(&peak),
        "{} KiB",
        peak / KIB
    );
}

#[test]
fn connections_that_only_take_memory_stay_within_their_share() {
    alone(connections_that_only_take_memory());
}

/// As many as there may be, each with headers that do not end, or an answer
/// that nobody reads and as much of the next request as is taken.
async fn connections_that_only_take_memory() {
    static MUCH: [u8; 32 * KIB] = [b'x'; 32 * KIB];
    // The network does not wait for a clock that is stopped.
    tokio::time::resume();
    let endless = get(async || {
        // As an answer that was made for this request.
        let piece = || Ok::<_, std::convert::Infallible>(Bytes::copy_from_slice(&MUCH[..KIB]));
        Body::from_stream(futures_util::stream::repeat_with(piece))
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    // As those of systems and terminals are, before they count as such.
    let socket = any(async |upgrade: WebSocketUpgrade| {
        let upgrade = upgrade
            .max_message_size(64 * KIB)
            .max_frame_size(64 * KIB)
            .read_buffer_size(16 * KIB);
        upgrade.on_upgrade(async |mut socket| while let Some(Ok(_)) = socket.recv().await {})
    });
    let router = Router::new()
        .route("/endless", endless)
        .route("/ws", socket);
    let minute = Duration::from_secs(60);
    let forever = std::future::pending();
    let done = std::future::ready(());
    let server = tokio::spawn(serve(listener, router, forever, done, minute, minute));

    // Most of a message, and all of the next part but its last byte.
    let mut part = vec![0; 64 * KIB + 14 - 1];
    part[..10].copy_from_slice(&[0x02, 0xff, 0, 0, 0, 0, 0, 0, 0xff, 0xff]);
    let mut more = part.clone();
    more[0] = 0;
    let frames = [part, more[..64 * KIB + 12].to_vec()].concat();
    const UPGRADE: &str = "GET /ws HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
        Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n";

    // Longer headers are refused, and the connection with them.
    for (head, more) in [
        (UPGRADE, 0),
        ("GET /endless HTTP/1.1\r\n\r\n", 20 * MUCH.len()),
        ("GET / HTTP/1.1\r\nX: ", 31 * KIB),
    ] {
        let mut clients = Vec::with_capacity(MOST_PLAIN + 1);
        let before = HELD.load(Relaxed);
        PEAK.store(before, Relaxed);
        for _ in 0..MOST_PLAIN {
            clients.push(TcpStream::connect(address).await.unwrap());
        }
        for client in &mut clients {
            client.write_all(head.as_bytes()).await.unwrap();
        }
        if head == UPGRADE {
            sleep(Duration::from_millis(100)).await;
            for client in &mut clients {
                client.write_all(&frames).await.unwrap();
            }
            sleep(Duration::from_millis(100)).await;
        }
        for _ in 0..more.div_ceil(MUCH.len()) {
            for client in &clients {
                let _ = client.try_write(&MUCH[..more.min(MUCH.len())]);
            }
            sleep(Duration::from_millis(10)).await;
        }
        let held = HELD.load(Relaxed) - before;
        let peak = PEAK.load(Relaxed) - before;
        let each = (held / MOST_PLAIN / KIB, peak / MOST_PLAIN / KIB);
        eprintln!("{} and at most {} KiB each: {head:?}", each.0, each.1);
        assert!(peak < MOST_PLAIN * PLAIN, "{} KiB each", each.1);
        // It was worth trying.
        assert!(held > MOST_PLAIN * PLAIN / 8, "{} KiB each", each.0);
        drop(clients);
        sleep(Duration::from_millis(200)).await;
    }
    server.abort();
}
