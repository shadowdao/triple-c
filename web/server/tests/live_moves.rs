//! A copy from the desktop app into a real workspace: the real agent as root, and the real
//! `triple-c-move` as `claude`, both in the workspace image without privileges and mounts.
//! How long it takes, and how long a key in a terminal of the same system takes to show
//! meanwhile, is printed. It runs only when asked for, inside of such a container:
//!
//! ```sh
//! docker network create NAME-net && docker network connect NAME-net POSTGRES
//! docker create --name NAME --network NAME-net --memory 4g --cpus 4 \
//!     --entrypoint sleep ghcr.io/shadowdao/triple-c-sandbox:latest 1800
//! docker cp target/release/deps/live_moves-… NAME:/usr/local/bin/live_moves
//! docker cp triple-c-agent NAME:/usr/local/bin/live-agent      # from container/triple-c-agent
//! docker start NAME
//! docker exec -d -u root -e TRIPLEC_AGENT_TOKEN=stand-in-agent-token-0123456789abcdef \
//!     NAME live-agent
//! docker exec -u claude -e TCW_TEST_DATABASE_URL=postgres://… \
//!     -e SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt \
//!     NAME live_moves --ignored --nocapture --test-threads=1
//! ```

use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep_until, Instant};
use triple_c_web::agent::{AgentClient, Attached, ExecSpec, Output};
use triple_c_web::systems::SystemId;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::machine::{agent, Machine};
use common::moves::{sum, App};
use common::send;
use common::terminals::Setup;

const AGENT: &str = "127.0.0.1:47900";
const MOVE: &str = "00000000-0000-4000-8000-000000000001";
const PIECE: usize = 512 * 1024;
const ARCHIVES: &str = include_str!("../../moves/tests/archives.py");
/// 40 conversations of 5 MB, which packing makes a quarter smaller, and 5000 small files.
const BUNDLES: &str = r#"
import base64, os, sys, types
kit = types.ModuleType("archives"); kit.__file__ = "/tmp/a/b/c"
exec(sys.argv[1], kit.__dict__)
def talk(n):
    name = f"{n:08x}-1111-4111-8111-111111111111"
    said = kit.talk(name, *[base64.b64encode(os.urandom(60000)).decode() for _ in range(62)])
    return kit.File(f"{kit.FOLDER}/{name}.jsonl", said)
def small(n):
    return kit.File(f"{kit.FOLDER}/{1:08x}-1111-4111-8111-111111111111/tool-results/t{n}.txt", os.urandom(1000) * 8)
import gzip
for number, files in ((1, [talk(n) for n in range(1, 41)]), (2, [small(n) for n in range(5000)])):
    with open(f"{sys.argv[2]}/{number}", "wb") as out:
        out.write(gzip.compress(kit.tar(files, move=sys.argv[3], bundle=number), 1, mtime=0))
    print(len(files), sum(len(one.data) for one in files))
"#;

/// Half of the way that something takes, and how many bytes get through in a second.
#[derive(Clone, Copy)]
struct Line {
    delay: Duration,
    rate: f64,
}

/// A line of its own between the service and the system.
async fn line(to: SocketAddr, line: Line) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((near, _)) = listener.accept().await {
            let far = TcpStream::connect(to).await.unwrap();
            near.set_nodelay(true).unwrap();
            far.set_nodelay(true).unwrap();
            let ((from_near, to_near), (from_far, to_far)) = (near.into_split(), far.into_split());
            tokio::spawn(carry(from_near, to_far, line));
            tokio::spawn(carry(from_far, to_near, line));
        }
    });
    address
}

/// Up to 256 KiB wait at its beginning, as in a router.
async fn carry(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, line: Line) {
    let mut under_way: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
    let mut is_free = Instant::now();
    let mut piece = vec![0; 16 * 1024];
    loop {
        let waiting: usize = under_way.iter().map(|(_, piece)| piece.len()).sum();
        let room = 256 * 1024 + (line.rate * line.delay.as_secs_f64()).min(16e6) as usize;
        let first = under_way.front().map(|(at, _)| *at);
        tokio::select! {
            read = from.read(&mut piece), if waiting < room => match read {
                Ok(size) if size > 0 => {
                    let takes = Duration::from_secs_f64(size as f64 / line.rate);
                    is_free = is_free.max(Instant::now()) + takes;
                    under_way.push_back((is_free + line.delay, piece[..size].to_vec()));
                }
                _ => return,
            },
            () = sleep_until(first.unwrap_or_else(Instant::now)), if first.is_some() => {
                let (_, piece) = under_way.pop_front().unwrap();
                if to.write_all(&piece).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Types keys until it is stopped, and says how long each took to show, in milliseconds.
async fn type_keys(mut terminal: Attached, stop: Arc<AtomicBool>) -> Vec<f64> {
    let mut took = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let begin = Instant::now();
        terminal.input.send("x".into()).await.unwrap();
        loop {
            match terminal.output.next().await.unwrap() {
                Output::Data(shown) if shown.contains(&b'x') => break,
                Output::Data(_) => {}
                Output::Ended(code) => panic!("the terminal ended with {code}"),
            }
        }
        took.push(begin.elapsed().as_secs_f64() * 1000.0);
        // Not in step with the pieces, or all keys would fall between two or into one.
        let wait = 60 + u64::from(rand::random::<u8>() / 2);
        tokio::time::sleep(Duration::from_millis(wait)).await;
    }
    took
}

async fn terminal(client: &AgentClient) -> Attached {
    let spec = ExecSpec {
        cmd: vec!["cat".into()],
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    };
    client.attach(&spec, 80, 24).await.unwrap()
}

/// Does `what` while keys are typed, and prints how long both took: all of it, and what 99 of
/// 100 keys stay below.
async fn measured<T>(
    client: &AgentClient,
    name: &str,
    what: impl Future<Output = T>,
) -> (T, f64, f64) {
    let stop = Arc::new(AtomicBool::new(false));
    let keys = tokio::spawn(type_keys(terminal(client).await, stop.clone()));
    let begin = Instant::now();
    let done = what.await;
    let took = begin.elapsed().as_secs_f64();
    stop.store(true, Ordering::Relaxed);
    let mut keys = keys.await.unwrap();
    keys.sort_by(f64::total_cmp);
    let at = |part: f64| keys[((keys.len() - 1) as f64 * part) as usize];
    println!(
        "  {name}: {took:.1} s; {} keys, middle {:.0} ms, 90% {:.0} ms, 99% {:.0} ms, longest {:.0} ms",
        keys.len(),
        at(0.5),
        at(0.9),
        at(0.99),
        at(1.0)
    );
    (done, took, at(0.99))
}

fn accepted(status: StatusCode, text: &str) {
    assert!(status.is_success(), "{status}: {text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a workspace with the real agent: see above"]
async fn a_project_gets_into_a_real_system() {
    let there = Path::new("/tmp/live-moves");
    std::fs::create_dir_all(there).unwrap();
    let made = Command::new("/usr/bin/python3")
        .args(["-I", "-c", BUNDLES, ARCHIVES, "/tmp/live-moves", MOVE])
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    println!(
        "files and bytes: {:?}",
        String::from_utf8_lossy(&made.stdout)
    );
    let bundles = [1, 2].map(|n| std::fs::read(there.join(n.to_string())).unwrap());

    let setup = Setup::empty(|_| ()).await;
    let state = setup.state.clone();
    let worker = tokio::spawn(triple_c_web::moves::run(
        state.clone(),
        state.stopping.clone(),
    ));
    let far = f64::from(20_000_000 / 8);
    for (name, delay, rate) in [
        ("on the same machine", 0, 1e12),
        ("40 ms away", 20, 1e12),
        ("40 ms away, 20 Mbit a second", 20, far),
    ] {
        println!("{name}");
        let delay = Duration::from_millis(delay);
        let (system, _machine) = connected(&setup, name, Line { delay, rate }).await;
        let client = state.hub.agent(system).unwrap();
        let owner = setup.ann().await;
        let app = App::started(&setup.router, &owner, system).await;
        sqlx::query("UPDATE moves SET id = $1::uuid WHERE state = 'open'")
            .bind(MOVE)
            .execute(&setup.pool)
            .await
            .unwrap();
        measured(
            &client,
            "nothing else",
            tokio::time::sleep(Duration::from_secs(5)),
        )
        .await;
        let plan = json!({
            "format": 1, "project": "Garden", "files": 200_000, "bytes": 1u64 << 30,
            "memory": "beside",
        });
        let reply = app.send_json(Method::PUT, "/api/move/plan", plan).await;
        accepted(reply.status, reply.text());
        for (number, bundle) in (1..).zip(&bundles) {
            // Over the slow line a part of the first is enough to see what it does.
            let is_part = rate < 1e9 && number == 1;
            let most = Duration::from_secs(if is_part { 60 } else { 600 });
            if rate < 1e9 && number == 2 {
                break;
            }
            let reply = app.announce(number, bundle).await;
            accepted(reply.status, reply.text());
            let (mut each, whole) = (Vec::new(), sum(bundle));
            let (mut at, mut is_quiet) = (0, false);
            // As `move_to_web/run.rs` of the app goes on, with what the service says.
            let send = async {
                let started = Instant::now();
                while at < bundle.len() && started.elapsed() < most {
                    let begin = Instant::now();
                    let size = if is_quiet { 32 << 10 } else { PIECE };
                    let piece = &bundle[at..bundle.len().min(at + size)];
                    // Not `app.piece`, which goes over the whole bundle each time.
                    let own = sum(piece);
                    let path =
                        format!("/api/move/bundles/{number}/{at}?bundle={whole}&sha256={own}");
                    let mut request = app.request(Method::PUT, &path);
                    *request.body_mut() = Body::from(piece.to_vec());
                    let reply = send(&setup.router, request).await;
                    accepted(reply.status, reply.text());
                    each.push(begin.elapsed().as_millis());
                    let is_felt = is_quiet || begin.elapsed() > Duration::from_millis(200);
                    let said = reply.json();
                    is_quiet = is_felt && said["typing"] == true;
                    at += piece.len();
                    let pace = Duration::from_millis(said["pace"].as_u64().unwrap());
                    sleep_until(begin + pace).await;
                }
            };
            let (_, took, keys) = measured(&client, "sending", send).await;
            // What somebody who works in the system does not notice.
            let least = 2.0 * delay.as_secs_f64() * 1000.0;
            let good = if delay.is_zero() { 30.0 } else { 60.0 };
            assert!(
                (least..good).contains(&keys),
                "99% of keys took up to {keys} ms"
            );
            let shown: Vec<_> = each.iter().step_by(each.len().div_ceil(12)).collect();
            println!("    pieces took, in ms: {shown:?}");
            let speed = at as f64 / took / 1e6;
            println!("    {:.1} MB, {speed:.1} MB a second", at as f64 / 1e6);
            if is_part {
                continue;
            }
            let unpack = async {
                let reply = app.unpack(number).await;
                accepted(reply.status, reply.text());
                is_true(&setup, "work IS NULL").await;
                app.show().await.json()
            };
            let (shown, ..) = measured(&client, "unpacking", unpack).await;
            assert_eq!(shown["failure"], Value::Null, "{shown}");
        }
        if rate < 1e9 {
            // Given up with something there: that goes away.
            assert_eq!(app.give_up().await, StatusCode::NO_CONTENT);
            is_true(&setup, "NOT left_over").await;
        } else {
            let place = async {
                let reply = app.place(2).await;
                accepted(reply.status, reply.text());
                is_true(&setup, "work IS NULL").await;
                app.show().await.json()
            };
            let (shown, ..) = measured(&client, "placing", place).await;
            assert_eq!(shown["placed"]["files"], 5040, "{shown}");
            assert_eq!(
                shown["placed"]["counts"],
                json!({ "conversation": { "placed": 40 } })
            );
            let list = app.send(Method::GET, "/api/move/items").await;
            accepted(list.status, list.text());
            println!("    the list: {} KiB", list.body.len() / 1024);
            assert_eq!(app.finish().await, StatusCode::NO_CONTENT);
            // For the next, which would find the same there.
            let path = format!("/api/systems/{}/moves/{MOVE}/take-back", system.0);
            let back = async {
                let reply = owner.send(Method::POST, &path, None).await;
                accepted(reply.status, reply.text());
                is_true(&setup, "back IS NOT NULL").await;
            };
            measured(&client, "taking back", back).await;
        }
        let own = format!("/home/claude/.claude/.triple-c-moves/{MOVE}");
        for folder in ["pieces", "bundles"] {
            assert!(!Path::new(&own).join(folder).exists(), "{folder}");
        }
        let left = Command::new("find")
            .args(["/home/claude/.claude/projects", "-type", "f"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&left.stdout), "");
        // The samples have one ID, and a move is known by it.
        std::fs::rename(&own, format!("/tmp/live-moves/{}", system.0)).unwrap();
        sqlx::query("DELETE FROM moves")
            .execute(&setup.pool)
            .await
            .unwrap();
    }
    worker.abort();
    setup.finish().await;
}

/// A system behind such a line, whose agent is the real one.
async fn connected(setup: &Setup, name: &str, through: Line) -> (SystemId, Machine) {
    let system = add_system(&setup.pool, setup.ann, &name.replace(' ', "-")).await;
    let (credential, ..) = enrol(&setup.pool, system).await;
    let through = line(setup.address, through).await;
    let connector = agent(async |mut stream| {
        let mut agent = TcpStream::connect(AGENT).await.unwrap();
        agent.set_nodelay(true).unwrap();
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut agent).await;
    });
    let machine = Machine::connect(through, &with_credential(&credential), connector).await;
    while setup.state.hub.agent(system).is_err() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (system, machine)
}

/// How an app sends the pieces of a bundle.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// So many at once, whatever the service says.
    Always(usize),
    /// As many as the service says, and small ones while somebody types who would feel it.
    AsItSays,
}

/// Sends pieces for as long as `most`, and says how much of the bundle has come.
async fn send_for(app: &App, bundle: &Arc<Vec<u8>>, way: Way, most: Duration) -> usize {
    let reply = app.announce(1, bundle).await;
    accepted(reply.status, reply.text());
    let whole = sum(bundle);
    let (mut received, mut next) = (0, 0);
    let mut at_once = match way {
        Way::Always(count) => count,
        Way::AsItSays => reply.json()["at_once"].as_u64().unwrap() as usize,
    };
    let mut is_quiet = false;
    let mut under_way = tokio::task::JoinSet::new();
    let started = Instant::now();
    let mut may_begin = started;
    loop {
        let is_over = started.elapsed() >= most || next == bundle.len();
        // Only one can wait for the one in front of it, and no further away than one piece.
        let has_room = under_way.len() < at_once && next <= received + PIECE;
        if !is_over && has_room {
            sleep_until(may_begin).await;
            may_begin = Instant::now() + Duration::from_millis(26);
            let size = if is_quiet { 32 << 10 } else { PIECE };
            let end = bundle.len().min(next + size);
            let ahead = if under_way.is_empty() {
                ""
            } else {
                "&ahead=yes"
            };
            let (app, bundle, whole) = (app.clone(), bundle.clone(), whole.clone());
            under_way.spawn(async move {
                let begin = Instant::now();
                let piece = &bundle[next..end];
                let own = sum(piece);
                let path = format!("/api/move/bundles/1/{next}?bundle={whole}&sha256={own}{ahead}");
                let mut request = app.request(Method::PUT, &path);
                *request.body_mut() = Body::from(piece.to_vec());
                (send(&app.router, request).await, begin.elapsed())
            });
            next = end;
            continue;
        }
        let Some(done) = under_way.join_next().await else {
            return received;
        };
        let (reply, took) = done.unwrap();
        accepted(reply.status, reply.text());
        let said = reply.json();
        received = received.max(said["received"].as_u64().unwrap() as usize);
        if way == Way::AsItSays {
            at_once = said["at_once"].as_u64().unwrap() as usize;
            is_quiet = said["typing"] == true && (is_quiet || took > Duration::from_millis(200));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a workspace with the real agent: see above"]
async fn two_pieces_at_once_are_faster_and_keys_stay_as_quick() {
    let setup = Setup::empty(|state| state.copies_files = true).await;
    let worker = tokio::spawn(triple_c_web::moves::run(
        setup.state.clone(),
        setup.state.stopping.clone(),
    ));
    let megabit = 1e6 / 8.0;
    for (name, rate) in [
        ("40 ms away", 1e12),
        ("40 ms away, 100 Mbit a second", 100.0 * megabit),
        ("40 ms away, 20 Mbit a second", 20.0 * megabit),
    ] {
        println!("{name}");
        let delay = Duration::from_millis(20);
        let (system, _machine) = connected(&setup, name, Line { delay, rate }).await;
        let client = setup.state.hub.agent(system).unwrap();
        let app = App::started(&setup.router, &setup.ann().await, system).await;
        let plan = json!({
            "format": 2, "project": "Garden", "files": 200_000, "bytes": 1u64 << 30,
            "memory": "beside", "workspace_files": 190_000, "workspace_bytes": 1u64 << 29,
            "largest": 1u64 << 29,
        });
        let reply = app.send_json(Method::PUT, "/api/move/plan", plan).await;
        accepted(reply.status, reply.text());
        let mut speeds = Vec::new();
        for (way, how) in [
            (Way::Always(1), "one"),
            (Way::Always(2), "two at once"),
            (Way::AsItSays, "as the service says"),
        ] {
            // Another one each time, so that nothing of it is there.
            let bundle: Vec<u8> = (0..400 << 17)
                .flat_map(|_| rand::random::<[u8; 8]>())
                .collect();
            let bundle = Arc::new(bundle);
            let sent = send_for(&app, &bundle, way, Duration::from_secs(20));
            let (sent, took, keys) = measured(&client, how, sent).await;
            let speed = sent as f64 / took / 1e6;
            println!("    {:.1} MB, {speed:.1} MB a second", sent as f64 / 1e6);
            speeds.push(speed);
            if way == Way::AsItSays {
                // Whoever types hardly notices it, also over a narrow line.
                assert!((40.0..80.0).contains(&keys), "99% of keys took {keys} ms");
            }
        }
        // Nobody types, so an app that does as it is told is as fast as two at once.
        let bundle: Vec<u8> = (0..400 << 17)
            .flat_map(|_| rand::random::<[u8; 8]>())
            .collect();
        let begin = Instant::now();
        let most = Duration::from_secs(20);
        tokio::time::sleep(Duration::from_secs(12)).await;
        let sent = send_for(&app, &Arc::new(bundle), Way::AsItSays, most).await;
        let took = begin.elapsed().as_secs_f64() - 12.0;
        let speed = sent as f64 / took / 1e6;
        println!(
            "  nobody types: {:.1} MB, {speed:.1} MB a second",
            sent as f64 / 1e6
        );
        if rate > 1e9 {
            assert!(speeds[1] > 1.5 * speeds[0], "{speeds:?}");
            assert!(speed > 1.5 * speeds[0], "{speed} {speeds:?}");
        }
        assert_eq!(app.give_up().await, StatusCode::NO_CONTENT);
        is_true(&setup, "bool_and(NOT left_over)").await;
    }
    worker.abort();
    setup.finish().await;
}

async fn is_true(setup: &Setup, what: &str) {
    let query = format!("SELECT {what} FROM moves");
    while !sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(query.clone()))
        .fetch_one(&setup.pool)
        .await
        .unwrap()
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
