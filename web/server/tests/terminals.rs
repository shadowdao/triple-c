//! Terminals on a system, through the service, as a browser uses them.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use bytes::Bytes;
use futures_util::SinkExt;
use serde_json::{json, Value};
use tokio::io::{copy, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio_tungstenite::tungstenite::Message;
use triple_c_web::agent::AgentError;
use triple_c_web::hub::MOST_TERMINALS_PER_USER;
use triple_c_web::jobs::{enqueue, JobKind};
use triple_c_web::memory::{MORE_FROM_HERE, MOST_PLAIN};
use triple_c_web::routes::TerminalTiming;
use triple_c_web::serve::health;
use triple_c_web::terminals::MOST_ATTACHED;
use uuid::Uuid;

mod common;

use common::add_user;
use common::enrol::{add_system, enrol, with_credential};
use common::jobs::actor;
use common::machine::{agent, dial, soon, until, Machine};
use common::terminals::{Fake, Setup, FLOOD};

const KIB: usize = 1024;

fn ended(code: i64) -> Vec<String> {
    vec![format!(r#"{{"code":{code},"type":"ended"}}"#)]
}

#[test]
fn the_limits_on_time_are_as_designed() {
    let timing = TerminalTiming::default();
    assert_eq!(timing.check_every, Duration::from_secs(10));
    assert_eq!(timing.unchecked, Duration::from_secs(30));
    assert_eq!(timing.ping_every, Duration::from_secs(25));
    assert_eq!(timing.silent, Duration::from_secs(60));
    assert_eq!(timing.stuck, Duration::from_secs(60));
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_reaches_the_terminal_and_output_returns() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    assert_eq!(ann.get(&setup.path()).await.json(), json!([]));

    let terminal = setup.terminal().await;

    let listed = |attached: bool| {
        json!([{
            "id": terminal,
            "kind": "bash",
            "name": "work",
            "created_at": "2025-12-23T14:26:40Z",
            "attached": attached,
            "backend": null,
        }])
    };
    assert_eq!(ann.get(&setup.path()).await.json(), listed(false));
    let mut browser = setup.attached(terminal).await;
    assert_eq!(ann.get(&setup.path()).await.json(), listed(true));
    browser.types("ls\r").await;
    browser.shows("ls\r").await;
    // The largest message there may be, and bytes that are no text.
    let paste = "0123456789abcdef".repeat(4 * KIB);
    browser.types(&paste).await;
    browser.shows(&paste).await;
    let bytes = Bytes::from_static(b"\x00\xff\x1b[A\xc3");
    browser.send(Message::Binary(bytes.clone())).await;
    assert_eq!(browser.next().await, Some(Message::Binary(bytes)));

    {
        let tmux = setup.fake.tmux();
        // But for the file with the settings, and the stand-in for a browser.
        let is_of_root = |command: &[String]| {
            ["triple-c-settings", "triple-c-pages"].contains(&&**command.last().unwrap())
        };
        let mut commands = tmux.commands.iter();
        assert!(commands.all(|(user, command)| user == "claude" || is_of_root(command)));
        let [spec] = &tmux.attached[..] else { panic!() };
        assert_eq!(
            (&spec["user"], &spec["tty"]),
            (&json!("claude"), &json!(true))
        );
        assert_eq!((&spec["cols"], &spec["rows"]), (&json!(80), &json!(24)));
        assert_eq!(spec["env"], json!(["TERM=xterm-256color"]));
        let socket = format!("triple-c-{terminal}");
        let attach = json!([
            "tmux",
            "-L",
            socket,
            "-f",
            "/etc/triple-c/tmux.conf",
            "attach-session",
            "-t",
            "$0"
        ]);
        assert_eq!(spec["cmd"], attach);
        let session = &tmux.sessions[&terminal.to_string()];
        assert_eq!(session.inner, ["bash", "-l"]);
    }
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_terminal_runs_claude() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    // tmux would take the end of the name for the end of a command.
    let body = json!({ "kind": "claude", "name": " $(id) 'x' ;\\;" });

    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;

    assert_eq!(reply.status, StatusCode::CREATED);
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(
        reply.json(),
        json!({ "id": id, "git_problem": null, "ssh_key_problem": null, "backend_problem": null, "settings_problem": null, "memory_problem": null })
    );
    {
        let tmux = setup.fake.tmux();
        let session = &tmux.sessions[&id];
        assert_eq!((&*session.kind, &*session.name), ("claude", "$(id) 'x'"));
        assert_eq!(session.inner[..2], ["bash", "-c"]);
        assert!(session.inner[2].ends_with("\nexec claude \"$@\"\n"));
        assert!(!session.inner[2].contains("$(id)"));
    }
    for body in [
        json!({ "kind": "zsh", "name": "x" }),
        json!({ "kind": "bash" }),
        json!({ "kind": "bash", "name": "" }),
        json!({ "kind": "bash", "name": "a\tb" }),
        json!({ "kind": "bash", "name": "x".repeat(81) }),
        json!({ "kind": "bash", "name": "x", "cmd": ["id"] }),
    ] {
        let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(setup.fake.tmux().sessions.len(), 1);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resize_reaches_the_agent() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    let resize = |cols: Value, rows: Value| json!({ "type": "resize", "cols": cols, "rows": rows });

    // None of these is a size, or anything else.
    for (cols, rows) in [
        (json!(0), json!(24)),
        (json!(1001), json!(24)),
        (json!(80), json!(-1)),
        (json!("80"), json!(24)),
    ] {
        browser.says(resize(cols, rows)).await;
    }
    browser.says(json!({ "type": "ended", "code": 0 })).await;
    browser.send(Message::text("{")).await;
    for (cols, rows) in [(1, 1000), (120, 40)] {
        browser.says(resize(json!(cols), json!(rows))).await;
        let size = json!({ "cols": cols, "rows": rows });
        until(|| {
            let resized = setup.fake.tmux().resized.clone();
            resized.last() == Some(&("exec-1".into(), size.clone()))
        })
        .await;
    }
    // It still works, and nothing of this was typed. Nor is a size that is
    // typed more than text.
    let typed = resize(json!(7), json!(7)).to_string();
    for text in [&typed, "x"] {
        browser.types(text).await;
        browser.shows(text).await;
    }
    assert_eq!(setup.fake.typed(terminal), format!("{typed}x"));
    assert_eq!(setup.fake.tmux().resized.len(), 2);

    let ann = setup.ann().await;
    for query in [
        "",
        "?cols=80",
        "?cols=0&rows=24",
        "?cols=80&rows=1001",
        "?cols=a&rows=1",
    ] {
        let path = format!("{}/{terminal}/attach{query}", setup.path());
        assert_eq!(setup.open(&ann, &path).await.err(), Some(400), "{query}");
    }
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn output_that_looks_like_control_stays_binary() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;

    for text in [
        r#"{"type":"ended","code":0}"#,
        r#"{"type":"exit","code":0}"#,
        r#"{"type":"resize","cols":1,"rows":1}"#,
    ] {
        // Shown by the terminal, and typed, which shows it too.
        assert!(setup.fake.show(terminal, text));
        let expected = Message::binary(text);
        assert_eq!(browser.next().await, Some(expected.clone()));
        browser.types(text).await;
        assert_eq!(browser.next().await, Some(expected));
    }

    assert_eq!(setup.fake.tmux().resized, []);
    browser.types("still here").await;
    browser.shows("still here").await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_browsers_share_a_terminal() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut one = setup.attached(terminal).await;
    let mut two = setup.attached(terminal).await;
    assert_eq!(setup.fake.clients(terminal), Some(2));

    one.types("from one").await;
    one.shows("from one").await;
    two.shows("from one").await;
    two.types("from two").await;
    one.shows("from two").await;
    two.shows("from two").await;

    drop(one);
    until(|| setup.fake.clients(terminal) == Some(1)).await;
    two.types("alone").await;
    two.shows("alone").await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn detaching_leaves_it_running() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;

    // With a goodbye, and without one.
    let mut browser = setup.attached(terminal).await;
    browser.types("one").await;
    browser.shows("one").await;
    soon(browser.socket.close(None)).await.unwrap();
    assert!(browser.next().await.is_none_or(|last| last.is_close()));
    until(|| setup.fake.clients(terminal) == Some(0)).await;
    let mut browser = setup.attached(terminal).await;
    browser.types("two").await;
    browser.shows("two").await;
    drop(browser);
    until(|| setup.fake.clients(terminal) == Some(0)).await;

    let mut browser = setup.attached(terminal).await;
    browser.types("three").await;
    browser.shows("three").await;
    assert_eq!(setup.fake.typed(terminal), "onetwothree");
    {
        let tmux = setup.fake.tmux();
        let ended = |(_, command): &(String, Vec<String>)| command.contains(&"kill-server".into());
        assert!(!tmux.commands.iter().any(ended));
    }
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attaching_to_a_missing_terminal_creates_nothing() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let missing = Uuid::new_v4();

    let mut browser = setup.open(&ann, &setup.attach_path(missing)).await.unwrap();

    let (shown, said, end) = browser.rest().await;
    assert_eq!((shown, said), (vec![], vec![]));
    assert_eq!(end, Some((4404, "the terminal is gone".into())));
    {
        let tmux = setup.fake.tmux();
        assert!(tmux.sessions.is_empty() && tmux.attached.is_empty());
        let [(_, command)] = &tmux.commands[..] else {
            panic!("{:?}", tmux.commands)
        };
        let question = ["display-message", "-p", "-t", "$0:", "#{session_name}"];
        assert_eq!(command[3..], question);
    }
    let path = format!("{}/{missing}", setup.path());
    let reply = ann.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(setup.activity().await, []);

    // No ids at all, one of which would name another terminal's files.
    let commands = setup.fake.tmux().commands.len();
    for id in ["x", "..%2Fdefault", "-L", "%20", &format!("{missing}x")] {
        let path = format!("{}/{id}", setup.path());
        let attach = format!("{path}/attach?cols=80&rows=24");
        assert_eq!(setup.open(&ann, &attach).await.err(), Some(404), "{id}");
        let reply = ann.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{id}");
    }
    assert_eq!(setup.fake.tmux().commands.len(), commands);
    setup.finish().await;
}

/// A program in a terminal can begin a session beside it, as `tmux new-session -d` does there.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_session_beside_a_terminal_hides_nothing() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    setup.fake.tmux().has_newer = true;
    let ann = setup.ann().await;

    let listed = ann.get(&setup.path()).await.json();
    assert_eq!(listed[0]["id"], json!(terminal), "{listed}");
    assert_eq!(listed[0]["name"], "work");
    let mut browser = setup.attached(terminal).await;
    let path = format!("{}/{terminal}", setup.path());
    let reply = ann.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert!(setup.fake.tmux().sessions.is_empty());
    assert_eq!(browser.closed().await, 4404);
    setup.finish().await;
}

/// Whoever hears that it is gone hides it. So only tmux's own word counts for that.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_is_gone_only_if_tmux_says_so() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let ann = setup.ann().await;
    let path = format!("{}/{terminal}", setup.path());
    for broken in ["display-message", "kill-server"] {
        setup.fake.tmux().broken = Some(broken);
        let reply = ann.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{broken}");
        let expected = json!({ "error": "the system did not answer as expected" });
        assert_eq!(reply.json(), expected, "{broken}");
    }
    setup.fake.tmux().broken = Some("display-message");
    let mut browser = setup.open(&ann, &setup.attach_path(terminal)).await;
    assert_eq!(browser.as_mut().unwrap().closed().await, 4503);
    setup.fake.tmux().broken = None;
    // It ended, and the answer came too late.
    setup.fake.tmux().lost = Some("kill-server");
    let reply = ann.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    setup.fake.tmux().lost = None;
    let reply = ann.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    setup.finish().await;
}

/// Somebody has renamed it, or runs something under a name like ours. It is not ours to
/// touch, but it is not gone either.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_of_no_known_kind_is_no_terminal() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let key = terminal.to_string();
    let kind = "s3cret kind".to_owned();
    setup.fake.tmux().sessions.get_mut(&key).unwrap().kind = kind;
    let ann = setup.ann().await;

    assert_eq!(ann.get(&setup.path()).await.json(), json!([]));
    let mut browser = setup.open(&ann, &setup.attach_path(terminal)).await;
    assert_eq!(browser.as_mut().unwrap().closed().await, 4503);
    let path = format!("{}/{terminal}", setup.path());
    let reply = ann.send(Method::DELETE, &path, None).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(setup.fake.clients(terminal), Some(0));
    assert_eq!(setup.activity().await.len(), 1);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_user_and_an_admin_get_404_before_the_upgrade() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let commands = setup.fake.tmux().commands.len();
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let root = add_user(&setup.pool, "root", true, &["admins"]).await;
    let path = setup.path();

    for user in [bob, root] {
        let client = setup.client(user).await;
        let refused = setup.open(&client, &setup.attach_path(terminal)).await;
        assert_eq!(refused.err(), Some(404));
        // Also if something else is wrong: that would say that it exists.
        let refused = setup
            .open(&client, &format!("{path}/{terminal}/attach"))
            .await;
        assert_eq!(refused.err(), Some(404));
        let body = json!({ "kind": "bash", "name": "mine" });
        for (method, path, body) in [
            (Method::GET, path.clone(), None),
            (Method::POST, path.clone(), Some(body)),
            (Method::DELETE, format!("{path}/{terminal}"), None),
        ] {
            let reply = client.send(method, &path, body).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND);
            assert_eq!(reply.json(), json!({ "error": "not found" }));
        }
        // Nor through a system of their own.
        let own = add_system(&setup.pool, user, "own").await;
        let path = format!("/api/systems/{}/terminals/{terminal}", own.0);
        let reply = client.send(Method::DELETE, &path, None).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        let attach = format!("{path}/attach?cols=80&rows=24");
        let mut browser = setup.open(&client, &attach).await.unwrap();
        assert_eq!(browser.closed().await, 4503);
    }

    // The machine never heard of any of this.
    assert_eq!(setup.fake.tmux().commands.len(), commands);
    assert_eq!(setup.fake.clients(terminal), Some(0));
    let nobody = common::Client::anonymous(&setup.router);
    let refused = setup.open(&nobody, &setup.attach_path(terminal)).await;
    assert_eq!(refused.err(), Some(401));
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_site_upgrade_is_refused() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let commands = setup.fake.tmux().commands.len();
    let ann = setup.ann().await;
    let path = setup.attach_path(terminal);

    for origins in [
        &[][..],
        &["https://evil.example"],
        &["null"],
        &["http://tcw.example.com"],
        &["https://tcw.example.com.evil.example"],
        &[common::ORIGIN, "https://evil.example"],
    ] {
        let refused = setup.open_from(&ann, &path, origins).await;
        assert_eq!(refused.err(), Some(403), "{origins:?}");
    }

    assert_eq!(setup.fake.tmux().commands.len(), commands);
    setup.attached_as(&ann, terminal).await;
    setup.finish().await;
}

/// The test proves a bound by what the machine got rid of. The most there can
/// be on the way: 256 KiB in the service, 256 KiB in the stream's window, and
/// what the two small buffers of the browser's connection hold.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_that_stops_reading_uses_bounded_memory_and_blocks_nobody() {
    let setup = Setup::new().await;
    let (flooded, other) = (setup.terminal().await, setup.terminal().await);
    let mut stuck = setup.attached(flooded).await;
    let mut lively = setup.attached(other).await;
    let taken = || setup.fake.taken.load(Ordering::SeqCst);

    stuck.types("flood").await;

    // Until nothing more goes for a while.
    let settled = soon(async {
        let mut last = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let now = taken();
            if now > 0 && now == last {
                break now;
            }
            last = now;
        }
    })
    .await;
    println!("{} KiB were taken", settled / KIB);
    assert!(settled >= 256 * KIB, "it stopped too early: {settled}");
    assert!(settled <= 560 * KIB, "too much was taken: {settled}");
    // On the same system, over the same connection.
    for _ in 0..50 {
        let start = Instant::now();
        lively.types("x").await;
        lively.shows("x").await;
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    assert_eq!(taken(), settled);

    // Once it reads again, it gets on.
    let mut read = 0;
    while read < 4 * 1024 * KIB {
        let Some(Message::Binary(bytes)) = stuck.next().await else {
            panic!("it ended after {read}")
        };
        assert!(bytes.iter().all(|byte| *byte == b'.'));
        read += bytes.len();
    }
    assert!(taken() > settled && taken() < FLOOD);
    drop(stuck);
    until(|| setup.fake.clients(flooded) == Some(0)).await;
    setup.finish().await;
}

/// What a proxy with large buffers does on a slow link: it takes all there is
/// at once, and passes it on later. `held` is what it has.
struct Hoarder {
    address: SocketAddr,
    held: Arc<AtomicUsize>,
    /// Whether it passes anything on.
    passes: watch::Sender<bool>,
}

impl Hoarder {
    async fn start(service: SocketAddr) -> Hoarder {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let held = Arc::new(AtomicUsize::new(0));
        let (passes, mut may_pass) = watch::channel(true);
        let count = held.clone();
        tokio::spawn(async move {
            let (browser, _) = listener.accept().await.unwrap();
            let service = TcpStream::connect(service).await.unwrap();
            let (mut from_browser, mut to_browser) = browser.into_split();
            let (mut from_service, mut to_service) = service.into_split();
            tokio::spawn(async move { copy(&mut from_browser, &mut to_service).await });
            let (keep, mut kept) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                let mut piece = vec![0; 64 * KIB];
                while let Ok(length @ 1..) = from_service.read(&mut piece).await {
                    count.fetch_add(length, Ordering::SeqCst);
                    // The browser may be gone.
                    let _ = keep.send((piece[..length].to_vec(), count.clone()));
                }
            });
            while let Some((piece, count)) = kept.recv().await {
                may_pass.wait_for(|passes| *passes).await.unwrap();
                if to_browser.write_all(&piece).await.is_err() {
                    break;
                }
                count.fetch_sub(piece.len(), Ordering::SeqCst);
            }
        });
        Hoarder {
            address,
            held,
            passes,
        }
    }
}

/// Otherwise the answers to pings take longer and longer on a slow link, until
/// the browser is let go, and Ctrl+C shows only when all of it has arrived.
#[tokio::test(flavor = "multi_thread")]
async fn little_is_on_its_way_to_a_browser_however_much_a_proxy_takes() {
    let mut setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let proxy = Hoarder::start(setup.address).await;
    setup.address = proxy.address;
    let mut browser = setup.attached(terminal).await;
    // Everything so far has arrived.
    browser.types("x").await;
    browser.shows("x").await;
    proxy.passes.send_replace(false);

    browser.types("flood").await;

    let held = || proxy.held.load(Ordering::SeqCst);
    until(|| held() >= 256 * KIB).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    // With the headers of the messages.
    assert!(held() <= 260 * KIB, "{}", held());

    // It goes on as fast as the browser gets it.
    proxy.passes.send_replace(true);
    let mut read = 0;
    while read < 4 * 1024 * KIB {
        let Some(Message::Binary(bytes)) = browser.next().await else {
            panic!("it ended after {read}")
        };
        read += bytes.len();
    }
    setup.finish().await;
}

/// The browser has received it and answers pings, but its page may be slow to
/// draw it, as in a tab that is not shown. What it says is not to be trusted.
#[tokio::test(flavor = "multi_thread")]
async fn output_waits_until_the_page_says_it_has_shown_enough() {
    const WINDOW: usize = 256 * KIB;
    let silent = Duration::from_millis(500);
    let setup = Setup::with(TerminalTiming {
        ping_every: Duration::from_millis(50),
        silent,
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    browser.confirms = false;
    let says = |bytes: Value| json!({ "type": "shown", "bytes": bytes });

    browser.types("flood").await;

    assert_eq!(browser.takes_all().await, WINDOW);
    // None of these is a count, or says anything new.
    browser.says(json!({ "type": "shown" })).await;
    for bytes in [json!(-1), json!(1.5), json!("65536"), Value::Null, json!(0)] {
        browser.says(says(bytes)).await;
    }
    browser.says(says(json!(1e30))).await;
    let count = Bytes::copy_from_slice(&u64::MAX.to_be_bytes());
    browser.send(Message::Pong(count)).await;
    assert_eq!(browser.takes_all().await, 0);

    // Exactly as much more as it has shown, and an old count changes nothing.
    browser.says(says(json!(100_000))).await;
    browser.says(says(json!(1))).await;
    assert_eq!(browser.takes_all().await, 100_000);
    // More than was sent counts as what was sent, and not for what follows.
    browser.says(says(json!(u64::MAX))).await;
    assert_eq!(browser.takes_all().await, WINDOW);
    assert_eq!(browser.takes_all().await, 0);
    // It was not let go meanwhile, and goes on.
    browser.confirms = true;
    browser.says(says(json!(browser.shown))).await;
    let before = browser.shown;
    while browser.shown - before < 4 * WINDOW as u64 {
        assert!(browser.next().await.is_some_and(|next| next.is_binary()));
    }
    setup.finish().await;
}

/// Output in tiny pieces must not add up to more than large ones, nor break
/// the stream.
#[tokio::test(flavor = "multi_thread")]
async fn tiny_pieces_of_output_are_put_together() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;

    // More than a stream may have waiting, while the browser reads nothing.
    for _ in 0..100 {
        for _ in 0..200 {
            assert!(setup.fake.show(terminal, "ab"));
        }
        tokio::time::sleep(Duration::from_millis(3)).await;
    }

    browser.shows(&"ab".repeat(20_000)).await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_that_takes_nothing_is_let_go() {
    let stuck = Duration::from_millis(400);
    let setup = Setup::with(TerminalTiming {
        stuck,
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let mut reading = setup.attached(terminal).await;
    let mut browser = setup.attached(terminal).await;
    let start = Instant::now();

    browser.types("flood").await;

    until(|| setup.fake.clients(terminal) == Some(1)).await;
    assert!(start.elapsed() >= stuck);
    // The terminal lives on.
    reading.types("x").await;
    reading.shows("x").await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_browser_from_which_nothing_comes_is_let_go() {
    let silent = Duration::from_millis(500);
    let setup = Setup::with(TerminalTiming {
        ping_every: Duration::from_millis(100),
        silent,
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let mut answering = setup.attached(terminal).await;
    // Neither reads, and so neither answers. But one sends something, as when
    // its answers wait behind what was pasted.
    let mut pasting = setup.attached(terminal).await;
    let start = Instant::now();
    let _deaf = setup.attached(terminal).await;

    let mut pings = 0;
    while setup.fake.clients(terminal) == Some(3) {
        assert!(start.elapsed() < Duration::from_secs(5));
        pasting.types("x").await;
        let next = futures_util::StreamExt::next(&mut answering.socket);
        if let Some(Ok(Message::Ping(_))) = soon(next).await {
            pings += 1;
        }
    }

    assert!(start.elapsed() >= silent);
    assert!(pings >= 3, "{pings}");
    let start = Instant::now();
    while start.elapsed() < 2 * silent {
        // Which this one is shown, too, though not each by itself.
        pasting.types("x").await;
        let shown = answering.next().await;
        let Some(Message::Binary(shown)) = shown else {
            panic!("{shown:?}")
        };
        assert!(shown.iter().all(|byte| *byte == b'x'), "{shown:?}");
        tokio::time::sleep(silent / 20).await;
    }
    assert_eq!(setup.fake.clients(terminal), Some(2));
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn too_large_a_message_ends_the_connection() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;

    let large = Message::binary(vec![b'x'; 64 * KIB + 1]);
    let _ = soon(browser.socket.send(large)).await;

    until(|| setup.fake.clients(terminal) == Some(0)).await;
    assert_eq!(setup.fake.typed(terminal), "");
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_answer_409() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let create = async || {
        let body = json!({ "kind": "bash", "name": "one more" });
        let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
        (reply.status, reply.json())
    };
    let terminal = setup.terminal().await;
    for _ in 1..19 {
        setup.terminal().await;
    }

    // There is room for one. The first of two has just been told so when the
    // second comes.
    let (asked, go_on) = setup.fake.hold();
    let second = async {
        asked.await.unwrap();
        let hurry = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            go_on.send(()).unwrap();
        };
        tokio::join!(create(), hurry).0
    };
    let (first, second) = tokio::join!(create(), second);
    assert_eq!(first.0, StatusCode::CREATED);
    assert_eq!(second.0, StatusCode::CONFLICT);
    let full = json!({ "error": "there are already 20 terminals on this system" });
    assert_eq!(create().await, (StatusCode::CONFLICT, full));
    assert_eq!(setup.fake.tmux().sessions.len(), 20);
    assert_eq!(setup.activity().await.len(), 20);

    // The other limit is on the user, wherever the terminals are.
    let fake = Fake::default();
    let (elsewhere, _machine) = setup.system(setup.ann, "other", &fake).await;
    let path = format!("/api/systems/{}/terminals", elsewhere.0);
    let body = json!({ "kind": "bash", "name": "elsewhere" });
    let reply = ann.send(Method::POST, &path, Some(body)).await;
    let id = reply.json()["id"].as_str().unwrap().to_owned();
    let elsewhere = format!("{path}/{id}/attach?cols=80&rows=24");
    let mut browsers = Vec::new();
    for _ in 0..20 {
        browsers.push(setup.attached(terminal).await);
    }
    for path in [&setup.attach_path(terminal), &elsewhere] {
        assert_eq!(setup.open(&ann, path).await.err(), Some(409));
    }
    // Not on others.
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let theirs = Fake::default();
    let (system, _bobs) = setup.system(bob, "box", &theirs).await;
    let missing = Uuid::new_v4();
    let path = format!(
        "/api/systems/{}/terminals/{missing}/attach?cols=1&rows=1",
        system.0
    );
    assert!(setup.open(&setup.client(bob).await, &path).await.is_ok());

    browsers.pop();
    until(|| setup.fake.clients(terminal) == Some(19)).await;
    let opened = soon(async {
        loop {
            if let Ok(browser) = setup.open(&ann, &elsewhere).await {
                break browser;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let _browser = opened.await;
    // It is recorded by then.
    let id = Uuid::parse_str(&id).unwrap();
    until(|| fake.clients(id) == Some(1)).await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_listing_is_cleaned() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let listing = async |listing: String| {
        setup.fake.tmux().listing = Some(listing);
        ann.get(&setup.path()).await
    };
    let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
    let long = "n".repeat(500);
    let lines = [
        // A name with an escape sequence, a tab and a line end.
        format!("{a}\tbash\t0\t2\t\t \x1b]0;x\x07na\u{9b}me\tand more\r"),
        format!("{b}\tclaude\t1766500000\t0\t\x1b[2J{long}\t{long}"),
        format!("{c}\tbash\t1766500000\t0\t\t"),
        // The same again, and nothing we made.
        format!("{a}\tclaude\t1\t0\t\tagain"),
        "../../x\tbash\t1\t0\t\tx".into(),
        format!("{{{}}}\tbash\t1\t0\t\tx", Uuid::from_u128(4)),
        format!("{}\tzsh\t1\t0\t\tx", Uuid::from_u128(5)),
        format!("{}\tbash\t-1\t0\t\tx", Uuid::from_u128(6)),
        format!("{}\tbash\t99999999999999\t0\t\tx", Uuid::from_u128(7)),
        format!("{}\tbash\t1\tyes\t\tx", Uuid::from_u128(8)),
        format!("{}\tbash\t1", Uuid::from_u128(9)),
        String::new(),
    ];

    let reply = listing(lines.join("\n")).await;

    let expected = json!([
        {
            "id": a, "kind": "bash", "name": "]0;xnameand more", "backend": null,
            "created_at": "1970-01-01T00:00:00Z", "attached": true,
        },
        {
            "id": b, "kind": "claude", "name": "n".repeat(80),
            "backend": format!("[2J{}", "n".repeat(97)),
            "created_at": "2025-12-23T14:26:40Z", "attached": false,
        },
        {
            "id": c, "kind": "bash", "name": null, "backend": null,
            "created_at": "2025-12-23T14:26:40Z", "attached": false,
        },
    ]);
    assert_eq!(reply.json(), expected);

    let many = |count: u128| -> String {
        let line = |n| format!("{}\tbash\t1\t0\t\tx\n", Uuid::from_u128(n));
        (0..count).map(line).collect()
    };
    let reply = listing(many(150)).await;
    assert_eq!(reply.json().as_array().unwrap().len(), 100);
    // More than 64 KiB is not read.
    let reply = listing(many(3000)).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    let expected = json!({ "error": "the system sent too much output" });
    assert_eq!(reply.json(), expected);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_a_terminal_tells_who_is_attached() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    // Does not read yet, so most of this still waits in the service.
    let mut slow = setup.attached(terminal).await;
    let output = "0123456789".repeat(15 * KIB);
    assert!(setup.fake.show(terminal, output.clone()));
    browser.shows(&output).await;

    let path = format!("{}/{terminal}", setup.path());
    let reply = setup.ann().await.send(Method::DELETE, &path, None).await;

    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(setup.fake.clients(terminal), None);
    let gone = Some((4404, "the terminal is gone".to_owned()));
    assert_eq!(browser.rest().await, (vec![], ended(0), gone.clone()));
    // The machine's streams are free again, also that of the slow one.
    until(|| setup.fake.gone.load(Ordering::SeqCst) == 2).await;
    let (shown, said, end) = slow.rest().await;
    assert!(shown == output.as_bytes(), "{} bytes", shown.len());
    assert_eq!((said, end), (ended(0), gone));
    let listed = setup.ann().await.get(&setup.path()).await.json();
    assert_eq!(listed, json!([]));
    setup.finish().await;
}

/// Its page says nothing about what it has shown, so that the rest would wait
/// for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_has_only_so_long_to_take_the_last_output() {
    let stuck = Duration::from_millis(500);
    let setup = Setup::with(TerminalTiming {
        stuck,
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    browser.confirms = false;
    // More than may be on the way, but not more than fits in the service.
    assert!(setup.fake.show(terminal, "x".repeat(400 * KIB)));
    assert_eq!(browser.takes_all().await, 256 * KIB);
    let ann = setup.ann().await;
    let start = Instant::now();

    let path = format!("{}/{terminal}", setup.path());
    ann.send(Method::DELETE, &path, None).await;

    // What it leaves in the service counts after the stream is gone, too.
    let agent = setup.state.hub.agent(setup.system).unwrap();
    let room = || {
        let taken: Vec<_> = std::iter::from_fn(|| agent.terminal_room().ok()).collect();
        taken.len()
    };
    until(|| setup.fake.gone.load(Ordering::SeqCst) == 1).await;
    tokio::time::sleep(stuck / 5).await;
    assert_eq!(room(), 59);
    assert_eq!(browser.closed().await, 4404);
    assert!(start.elapsed() >= stuck);
    until(|| room() == 60).await;
    setup.finish().await;
}

/// `tmux detach` in the shell ends the attachment as the end of the terminal
/// does, but the browser may attach again.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_was_only_detached_has_not_ended() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let output = "0123456789".repeat(15 * KIB);
    let detached = (4410, "detached from the terminal".to_owned());
    let lost = (4503, "the system is not connected".to_owned());
    // The second time nobody can say whether it is still there.
    for (question, end) in [(None, detached), (Some("display-message"), lost)] {
        let mut browser = setup.attached(terminal).await;
        assert!(setup.fake.show(terminal, output.clone()));
        setup.fake.tmux().lost = question;

        setup.fake.detach(terminal);

        // All of this still waited in the service.
        until(|| setup.fake.clients(terminal) == Some(0)).await;
        let (shown, said, closed) = browser.rest().await;
        assert!(shown == output.as_bytes(), "{} bytes", shown.len());
        assert_eq!((said, closed), (vec![], Some(end)));
        setup.fake.tmux().lost = None;
    }

    // Nor does it hide that the session is over.
    let mut browser = setup.attached(terminal).await;
    setup.fake.tmux().lost = Some("display-message");
    sqlx::query("DELETE FROM sessions")
        .execute(&setup.pool)
        .await
        .unwrap();
    setup.fake.detach(terminal);
    assert_eq!(browser.closed().await, 4401);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_goes_away_closes_with_4503() {
    let mut setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    let lost = Some((4503, "the system is not connected".to_owned()));

    setup.machine = None;

    assert_eq!(browser.rest().await, (vec![], vec![], lost.clone()));
    // Told as a close code, because a page cannot see why an upgrade failed.
    let ann = setup.ann().await;
    let mut browser = setup
        .open(&ann, &setup.attach_path(terminal))
        .await
        .unwrap();
    assert_eq!(browser.rest().await.2, lost);
    let path = format!("{}/{terminal}", setup.path());
    let body = json!({ "kind": "bash", "name": "x" });
    for (method, path, body) in [
        (Method::GET, setup.path(), None),
        (Method::POST, setup.path(), Some(body)),
        (Method::DELETE, path, None),
    ] {
        let reply = ann.send(method, &path, body).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        let expected = json!({ "error": "the system is not connected" });
        assert_eq!(reply.json(), expected);
    }
    setup.finish().await;
}

/// Its connector is there before its agent listens.
#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_is_still_starting_says_so() {
    let mut setup = Setup::empty(|_| {}).await;
    let (terminal, folder) = (Uuid::new_v4(), tempfile::tempdir().unwrap());
    setup.fake.add(terminal);
    setup.fake.tmux().absent = Some(folder.path().into());
    let (system, machine) = setup.system(setup.ann, "box", &setup.fake).await;
    (setup.system, setup.machine) = (system, Some(machine));

    let ann = setup.ann().await;
    let path = format!("{}/{terminal}", setup.path());
    let body = json!({ "kind": "bash", "name": "x" });
    for (method, path, body) in [
        (Method::GET, setup.path(), None),
        (Method::POST, setup.path(), Some(body)),
        (Method::DELETE, path, None),
    ] {
        let reply = ann.send(method, &path, body).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        let error = "the workspace of the system is still starting; try again in a moment";
        assert_eq!(reply.json(), json!({ "error": error, "code": "starting" }));
    }
    let attach = setup.attach_path(terminal);
    let mut browser = setup.open(&ann, &attach).await.unwrap();
    let not_yet = Some((4425, "the workspace is still starting".to_owned()));
    assert_eq!(browser.rest().await.2, not_yet);

    setup.fake.tmux().absent = None;
    assert_eq!(ann.get(&setup.path()).await.status, StatusCode::OK);
    setup.attached(terminal).await;
    setup.finish().await;
}

/// Whoever may not come back is not told to try again.
#[tokio::test(flavor = "multi_thread")]
async fn a_start_does_not_hide_that_a_terminal_is_over() {
    let mut setup = Setup::empty(|_| {}).await;
    setup.system = add_system(&setup.pool, setup.ann, "box").await;
    let (credential, ..) = enrol(&setup.pool, setup.system).await;
    // Each stream ends without an answer, once it is told to.
    let (asked, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(Semaphore::new(0)));
    let (count, may_go) = (asked.clone(), go.clone());
    let silent = agent(move |stream| {
        count.fetch_add(1, Ordering::Relaxed);
        let may_go = may_go.clone();
        async move {
            may_go.acquire().await.unwrap().forget();
            drop(stream);
        }
    });
    let authorization = with_credential(&credential);
    setup.machine = Some(Machine::connect(setup.address, &authorization, silent).await);
    let path = setup.attach_path(Uuid::new_v4());

    let ann = setup.ann().await;
    let mut browser = setup.open(&ann, &path).await.unwrap();
    until(|| asked.load(Ordering::Relaxed) == 1).await;
    sqlx::query("DELETE FROM sessions")
        .execute(&setup.pool)
        .await
        .unwrap();
    go.add_permits(1);
    assert_eq!(browser.closed().await, 4401);

    let ann = setup.ann().await;
    let mut browser = setup.open(&ann, &path).await.unwrap();
    until(|| asked.load(Ordering::Relaxed) == 2).await;
    let mut tx = setup.pool.begin().await.unwrap();
    enqueue(&mut tx, setup.system, JobKind::Delete, json!({}), actor())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    go.add_permits(1);
    assert_eq!(browser.closed().await, 4404);
    setup.finish().await;
}

/// That is not the same as a system that is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_service_says_so_and_still_answers_short_calls() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let ann = setup.ann().await;
    let agent = setup.state.hub.agent(setup.system).unwrap();
    let is_refused = async |end: (u16, &str)| {
        let mut browser = setup
            .open(&ann, &setup.attach_path(terminal))
            .await
            .unwrap();
        let end = Some((end.0, end.1.to_owned()));
        assert_eq!(browser.rest().await, (vec![], vec![], end));
        let listed = ann.get(&setup.path()).await;
        assert_eq!(listed.status, StatusCode::OK, "{}", listed.text());
    };

    // First Ann's own terminals are too many, on whichever systems.
    let mut taken = Vec::new();
    while let Ok(room) = agent.terminal_room() {
        taken.push(room);
    }
    assert_eq!(taken.len(), 60);
    is_refused((4429, "too much is going on on your systems")).await;
    taken.clear();

    // Then those of the others.
    let mut machines = Vec::new();
    for n in 0..8 {
        let user = add_user(&setup.pool, &format!("user-{n}"), false, &[]).await;
        let (system, machine) = setup.system(user, "box", &setup.fake).await;
        let agent = setup.state.hub.agent(system).unwrap();
        while let Ok(room) = agent.terminal_room() {
            taken.push(room);
        }
        machines.push(machine);
    }
    assert_eq!(taken.len(), 400);
    is_refused((4513, "the service is full")).await;

    // One place is enough.
    taken.pop();
    let mut browser = setup.attached(terminal).await;
    browser.types("x").await;
    browser.shows("x").await;
    // It is taken until the browser is gone, not only the stream.
    assert_eq!(agent.terminal_room().err(), Some(AgentError::Full));
    drop(browser);
    until(|| agent.terminal_room().is_ok()).await;
    setup.finish().await;
}

/// Its owner cannot reach it any more, so neither can a terminal.
#[tokio::test(flavor = "multi_thread")]
async fn a_system_that_is_no_longer_theirs_closes_with_4404() {
    let setup = Setup::with(TerminalTiming {
        check_every: Duration::from_millis(100),
        ..TerminalTiming::default()
    })
    .await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    let bob = add_user(&setup.pool, "bob", false, &[]).await;

    sqlx::query("UPDATE systems SET owner_id = $1")
        .bind(bob)
        .execute(&setup.pool)
        .await
        .unwrap();

    assert_eq!(browser.closed().await, 4404);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_closes_terminals_with_1001() {
    let mut setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let mut browser = setup.attached(terminal).await;
    // This one never answers the goodbye.
    let mut deaf = setup.attached(terminal).await;

    let start = Instant::now();
    setup.stop.take().unwrap().send(()).unwrap();
    let (rest, server) = tokio::join!(browser.rest(), soon(&mut setup.server));
    server.unwrap();

    let stopping = Some((1001, "the service is stopping".to_owned()));
    assert_eq!(rest, (vec![], vec![], stopping.clone()));
    // Said before `serve` returned, and so before the process ends.
    assert!(start.elapsed() >= setup.state.connect_timing.goodbye);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(setup.state.sockets.is_empty());
    assert_eq!(deaf.rest().await.2, stopping);
    until(|| setup.fake.clients(terminal) == Some(0)).await;
    common::drop_test_db(setup.pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn activity_names_terminals_by_id_and_kind_only() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let body = json!({ "kind": "claude", "name": "s3cret name" });
    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
    let terminal: Uuid = serde_json::from_value(reply.json()["id"].clone()).unwrap();
    let mut browser = setup.attached(terminal).await;
    browser.types("s3cret typing").await;
    browser.shows("s3cret typing").await;
    let path = format!("{}/{terminal}", setup.path());
    ann.send(Method::DELETE, &path, None).await;
    browser.closed().await;

    let detail = json!({ "terminal": terminal, "kind": "claude" });
    let done = |action: &str| (action.to_owned(), "ok".to_owned(), detail.clone());
    let expected = ["create_terminal", "attach_terminal", "end_terminal"].map(done);
    assert_eq!(setup.activity().await, expected);
    let rows = triple_c_web::activity::list(&setup.pool, None, 200).await;
    let rows = rows.unwrap();
    assert!(!format!("{rows:?}").contains("s3cret"));
    for row in rows.iter().filter(|row| row.action.ends_with("_terminal")) {
        assert_eq!(row.actor_id, Some(setup.ann));
        assert_eq!(
            row.address.as_deref(),
            match &*row.action {
                "attach_terminal" => Some("127.0.0.1"),
                _ => None,
            }
        );
    }
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_cannot_be_made_is_recorded_as_failed() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    setup.fake.tmux().broken = Some("new-session");
    let body = json!({ "kind": "bash", "name": "x" });

    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;

    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    // What the system said is not passed on.
    let expected = json!({ "error": "the system could not start the command" });
    assert_eq!(reply.json(), expected);
    let activity = setup.activity().await;
    let [(action, result, detail)] = &activity[..] else {
        panic!("{activity:?}")
    };
    assert_eq!((&**action, &**result), ("create_terminal", "failed"));
    assert_eq!(detail["kind"], "bash");
    setup.finish().await;
}

/// It may run all the same, though the log says that it failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_whose_start_is_uncertain_is_ended() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    setup.fake.tmux().lost = Some("new-session");
    let body = json!({ "kind": "bash", "name": "x" });

    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;

    assert!(reply.status.is_server_error());
    {
        let tmux = setup.fake.tmux();
        let made = |(_, command): &(_, Vec<String>)| command.iter().any(|w| w == "new-session");
        assert!(tmux.commands.iter().any(made));
        assert_eq!(tmux.sessions.len(), 0);
    }
    let activity = setup.activity().await;
    let [(action, result, _)] = &activity[..] else {
        panic!("{activity:?}")
    };
    assert_eq!((&**action, &**result), ("create_terminal", "failed"));
    setup.finish().await;
}

/// Nothing is done that the log does not know of.
#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_recorded_does_not_stay() {
    let setup = Setup::new().await;
    let terminal = setup.terminal().await;
    let ann = setup.ann().await;
    sqlx::query("ALTER TABLE activity ADD CHECK (action NOT LIKE '%_terminal') NOT VALID")
        .execute(&setup.pool)
        .await
        .unwrap();

    let body = json!({ "kind": "bash", "name": "x" });
    let reply = ann.send(Method::POST, &setup.path(), Some(body)).await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(setup.fake.tmux().sessions.len(), 1);
    // The second time it is no more recorded than the first.
    for _ in 0..2 {
        let mut browser = setup
            .open(&ann, &setup.attach_path(terminal))
            .await
            .unwrap();
        assert_eq!(browser.closed().await, 1011);
    }
    assert_eq!(setup.fake.tmux().attached.len(), 0);
    setup.finish().await;
}

/// A page attaches again by itself, and could fill the log with that.
#[tokio::test(flavor = "multi_thread")]
async fn attaching_again_is_not_recorded_again() {
    let setup = Setup::new().await;
    let (one, two) = (setup.terminal().await, setup.terminal().await);
    for terminal in [one, one, two, one, two] {
        let mut browser = setup.attached(terminal).await;
        browser.types("x").await;
        browser.shows("x").await;
        drop(browser);
        // Or it would be taken for the next one.
        until(|| setup.fake.clients(terminal) == Some(0)).await;
    }

    let activity = setup.activity().await;
    let attached = activity
        .iter()
        .filter(|(action, ..)| action == "attach_terminal");
    let terminals: Vec<_> = attached
        .map(|(.., detail)| detail["terminal"].clone())
        .collect();
    assert_eq!(terminals, [json!(one), json!(two)]);

    // The machine says that there is any terminal, so there is a limit on them
    // together too: 30 a minute.
    for number in 0..29 {
        let terminal = Uuid::from_u128(number);
        setup.fake.add(terminal);
        if number < 28 {
            drop(setup.attached(terminal).await);
            continue;
        }
        let ann = setup.ann().await;
        let refused = setup.open(&ann, &setup.attach_path(terminal)).await;
        let (.., end) = refused.unwrap().rest().await;
        assert_eq!(end, Some((1013, "too many attempts".into())));
        assert_eq!(setup.fake.clients(terminal), Some(0));
    }
    assert_eq!(setup.activity().await.len(), 2 + 30);
    // What is recorded already goes on.
    let mut browser = setup.attached(one).await;
    browser.types("x").await;
    browser.shows("x").await;
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_makes_at_most_30_changes_a_minute() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let terminal = setup.terminal().await;
    let other = add_system(&setup.pool, setup.ann, "other").await;
    let disconnect = |system: Uuid| format!("/api/systems/{system}/disconnect");
    let end = format!("{}/{terminal}", setup.path());
    for number in 0..28 {
        let path = match number % 2 {
            0 => format!("{}/{}", setup.path(), Uuid::new_v4()),
            _ => disconnect(other.0),
        };
        let method = if number % 2 == 0 {
            Method::DELETE
        } else {
            Method::POST
        };
        let reply = ann.send(method, &path, None).await;
        assert!(reply.status == StatusCode::NOT_FOUND || reply.status == StatusCode::NO_CONTENT);
    }
    // Refused for another reason, these are no changes.
    let body = |name: &str| Some(json!({ "kind": "bash", "name": name }));
    for _ in 0..3 {
        let reply = ann.send(Method::POST, &setup.path(), body("")).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        let theirs = disconnect(Uuid::new_v4());
        let reply = ann.send(Method::POST, &theirs, None).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    setup.terminal().await;
    let count = async || -> i64 {
        let count = sqlx::query_scalar("SELECT count(*) FROM activity");
        count.fetch_one(&setup.pool).await.unwrap()
    };
    let recorded = count().await;

    for (method, path, body) in [
        (Method::POST, setup.path(), body("one more")),
        (Method::DELETE, end.clone(), None),
        (Method::POST, disconnect(setup.system.0), None),
    ] {
        let reply = ann.send(method, &path, body).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS, "{path}");
        let wait = reply.headers["retry-after"].to_str().unwrap();
        assert!((1..=60).contains(&wait.parse().unwrap()), "{wait}");
    }

    assert_eq!(count().await, recorded);
    assert_eq!(setup.fake.tmux().sessions.len(), 2);
    setup.attached(terminal).await;
    // Bob has his own.
    let bob = add_user(&setup.pool, "bob", false, &[]).await;
    let theirs = add_system(&setup.pool, bob, "box").await;
    let bob = setup.client(bob).await;
    let reply = bob.send(Method::POST, &disconnect(theirs.0), None).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    setup.finish().await;
}

/// How long a browser takes to close its end is up to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_that_was_closed_counts_until_its_browser_is_gone() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let agent = setup.state.hub.agent(setup.system).unwrap();
    let rooms = || {
        let mut rooms = Vec::new();
        while let Ok(room) = agent.terminal_room() {
            rooms.push(room);
        }
        rooms.len()
    };
    assert_eq!(rooms(), MOST_TERMINALS_PER_USER);

    // There is no such terminal, and none of these answers when told so.
    let mut open = Vec::new();
    for _ in 0..MOST_ATTACHED {
        let path = setup.attach_path(Uuid::new_v4());
        open.push(setup.open(&ann, &path).await.unwrap());
    }
    // Longer than they are waited for to say goodbye.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let path = setup.attach_path(Uuid::new_v4());
    let one_more = setup.open(&ann, &path).await;
    assert_eq!(one_more.err(), Some(409));
    assert_eq!(rooms(), MOST_TERMINALS_PER_USER - MOST_ATTACHED);

    drop(open);
    until(|| rooms() == MOST_TERMINALS_PER_USER).await;

    // As little if it could not even ask for the terminal.
    let system = add_system(&setup.pool, setup.ann, "off").await;
    let path = format!(
        "/api/systems/{}/terminals/{}/attach?cols=80&rows=24",
        system.0,
        Uuid::new_v4()
    );
    let mut open = Vec::new();
    for _ in 0..MOST_ATTACHED {
        open.push(setup.open(&ann, &path).await.unwrap());
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let one_more = setup.open(&ann, &path).await;
    assert_eq!(one_more.err(), Some(409));
    drop(open);
    setup.finish().await;
}

/// Those have limits of their own. Whoever has not come that far yet counts
/// with the requests, or nothing would bound how many there are.
#[tokio::test(flavor = "multi_thread")]
async fn systems_and_terminals_leave_the_connections_to_requests() {
    let setup = Setup::new().await;
    // With one more there is no room for the health check.
    let some = MORE_FROM_HERE + 1;
    let fill = async || {
        let mut open = Vec::new();
        for _ in 0..MOST_PLAIN {
            open.push(TcpStream::connect(setup.address).await.unwrap());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        open
    };

    let mut machines = Vec::new();
    for n in 0..some {
        let name = format!("box {n}");
        let (_, machine) = setup.system(setup.ann, &name, &Fake::default()).await;
        machines.push(machine);
    }
    let terminal = setup.terminal().await;
    let mut browsers = Vec::new();
    for _ in 0..some {
        let mut browser = setup.attached(terminal).await;
        browser.types("here").await;
        browser.shows("here").await;
        browsers.push(browser);
    }
    let open = fill().await;
    health(setup.address).await.unwrap();
    assert!(machines.iter().all(|machine| machine.is_connected()));
    drop(open);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mut unknown = Vec::new();
    for n in 0..some {
        let system = add_system(&setup.pool, setup.ann, &format!("quiet {n}")).await;
        let (credential, ..) = enrol(&setup.pool, system).await;
        unknown.push(dial(setup.address, &with_credential(&credential)).await);
    }
    let open = fill().await;
    health(setup.address).await.unwrap_err();
    drop((open, unknown, browsers, machines));
    setup.finish().await;
}
