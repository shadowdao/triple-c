//! The client for a system's agent, against agents that misbehave. Time
//! limits pass at once: the clock is stopped, and moves when nothing else does.

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::RawQuery;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get, put};
use axum::{Json, Router};
use bytes::Bytes;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinSet;
use triple_c_web::agent::{
    AgentClient, AgentError, AgentToken, Attached, ExecSpec, Loopback, Output, MAX_OUTPUT,
};
use triple_c_web::error::ApiError;
use triple_c_web::hub::{Hub, Registration};
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use uuid::Uuid;

#[path = "common/machine.rs"]
mod machine;

use machine::{agent, forever, serving, stand_in, wire, Agent, AGENT_TOKEN};

/// A client for `agent`. The connection lasts as long as the registration.
fn client(agent: Agent) -> (AgentClient, Registration) {
    let caller = Caller {
        owner: Uuid::new_v4(),
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    };
    let hub = Hub::default();
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let registration = hub.register(caller, wire(agent), token).unwrap();
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    (hub.agent(caller.system).unwrap(), registration)
}

fn spec() -> ExecSpec {
    ExecSpec {
        cmd: vec!["tmux".into(), "ls".into()],
        user: "claude".into(),
        working_dir: Some("/workspace".into()),
        env: vec!["A=b".into()],
    }
}

/// An agent that answers every plain request like this.
fn answering(reply: impl IntoResponse + Clone + Send + Sync + 'static) -> Agent {
    let handler = any(move || std::future::ready(reply.clone().into_response()));
    serving(Router::new().fallback(handler))
}

/// An agent that reads a request and sends exactly these bytes back.
fn sending(bytes: &'static [u8]) -> Agent {
    agent(move |mut stream| async move {
        let _ = stream.read(&mut [0; 4096]).await;
        let _ = stream.write_all(bytes).await;
        let _ = stream.shutdown().await;
    })
}

/// An agent whose terminals are run by `run`, after the first message.
fn terminals<F>(run: impl Fn(WebSocket) -> F + Clone + Send + Sync + 'static) -> Agent
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let attach = get(async move |upgrade: WebSocketUpgrade| {
        upgrade.on_upgrade(async move |mut socket| {
            let _ = socket.recv().await;
            run(socket).await;
        })
    });
    serving(Router::new().route("/v1/attach", attach))
}

async fn say(socket: &mut WebSocket, value: Value) {
    let _ = socket.send(Message::Text(value.to_string().into())).await;
}

async fn started(socket: &mut WebSocket) {
    say(socket, json!({ "type": "started", "exec_id": "1" })).await;
}

#[tokio::test(start_paused = true)]
async fn requests_are_what_the_protocol_says() {
    let echo = any(async |headers: HeaderMap, body: String| {
        let authorization = headers[header::AUTHORIZATION].to_str().unwrap().to_owned();
        assert_eq!(authorization, format!("Bearer {AGENT_TOKEN}"));
        let spec: Value = serde_json::from_str(&body).unwrap();
        let expected = json!({
            "cmd": ["tmux", "ls"], "user": "claude", "working_dir": "/workspace",
            "env": ["A=b"], "tty": false, "limit": 5,
        });
        assert_eq!(spec, expected);
        Json(json!({
            "chunks": [
                { "s": "out", "d": "b25l" },
                { "s": "err", "d": "IQ==" },
                { "s": "out", "d": "Mg==" },
            ],
            "exit_code": 7,
        }))
    });
    let (client, _live) = client(serving(Router::new().route("/v1/exec", echo)));

    let done = client.exec(&spec(), 5).await.unwrap();

    assert_eq!(done.stdout, b"one2");
    assert_eq!(done.stderr, b"!");
    assert_eq!(done.exit_code, 7);
    // One byte more than was allowed, though the agent does not mind.
    let body = json!({ "chunks": [{ "s": "out", "d": "MTIzNDU2" }], "exit_code": 0 });
    let (client, _live) = self::client(answering(Json(body)));
    let done = client.exec(&spec(), 5).await;
    assert_eq!(done.unwrap_err(), AgentError::TooMuchOutput);
}

#[tokio::test(start_paused = true)]
async fn too_much_output_is_an_error_not_memory() {
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = sent.clone();
    let endless = any(async move || {
        let piece = Bytes::from(vec![b' '; 64 * 1024]);
        Body::from_stream(futures_util::stream::repeat_with(move || {
            counter.fetch_add(piece.len(), Ordering::Relaxed);
            Ok::<_, Infallible>(piece.clone())
        }))
    });
    let (client, _live) = client(serving(Router::new().fallback(endless)));
    // Whatever is asked for, there is an end.
    let done = client.exec(&spec(), usize::MAX).await;
    assert_eq!(done.unwrap_err(), AgentError::TooMuchOutput);
    assert_eq!(client.health().await.unwrap_err(), AgentError::Broken);
    // What it took, and what was on its way.
    assert!(sent.load(Ordering::Relaxed) < 8 * MAX_OUTPUT + (4 << 20));

    let (client, _live) = self::client(answering(StatusCode::PAYLOAD_TOO_LARGE));
    let done = client.exec(&spec(), 1000).await;
    assert_eq!(done.unwrap_err(), AgentError::TooMuchOutput);
}

#[tokio::test(start_paused = true)]
async fn an_agent_that_says_nothing_is_given_up() {
    let (client, _live) = client(agent(async |stream| match forever(stream).await {}));
    let start = tokio::time::Instant::now();
    assert_eq!(client.health().await.unwrap_err(), AgentError::TimedOut);
    assert_eq!(start.elapsed().as_secs(), 15);
    let attached = client.attach(&spec(), 80, 24).await;
    assert_eq!(attached.err(), Some(AgentError::TimedOut));
    assert_eq!(start.elapsed().as_secs(), 30);
    // A command may take longer.
    let done = client.exec(&spec(), 1000).await;
    assert_eq!(done.unwrap_err(), AgentError::TimedOut);
    assert_eq!(start.elapsed().as_secs(), 90);

    // An answer that never ends, a byte at a time.
    let (client, _live) = self::client(agent(async |mut stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nX: ").await;
        while stream.write_all(b"x").await.is_ok() {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }));
    assert_eq!(client.health().await.unwrap_err(), AgentError::TimedOut);

    // A terminal that never starts, but keeps talking.
    let (client, _live) = self::client(terminals(async |mut socket| loop {
        say(&mut socket, json!({ "type": "soon" })).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }));
    let attached = client.attach(&spec(), 80, 24).await;
    assert_eq!(attached.err(), Some(AgentError::TimedOut));
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_makes_no_sense_is_an_error() {
    let long_head: &'static [u8] = Box::leak(
        [b"HTTP/1.1 200 OK\r\nX: ", vec![b'x'; 1 << 20].as_slice()]
            .concat()
            .into(),
    );
    for bytes in [
        &b"garbage\r\n\r\n"[..],
        b"\0\xff\xfe",
        b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n{",
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
        b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999999\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffff\r\n",
        long_head,
    ] {
        let start = String::from_utf8_lossy(&bytes[..bytes.len().min(80)]).into_owned();
        let (client, _live) = client(sending(bytes));
        assert_eq!(
            client.health().await.unwrap_err(),
            AgentError::Broken,
            "{start}"
        );
        let done = client.exec(&spec(), 1000).await;
        assert_eq!(done.unwrap_err(), AgentError::Broken, "{start}");
        let attached = client.attach(&spec(), 80, 24).await;
        assert!(attached.is_err(), "{start}");
    }
    let deep: &'static str = Box::leak("[".repeat(4000).into());
    for body in [
        r#"{"chunks":[{"s":"out","d":"not base64"}],"exit_code":0}"#,
        r#"{"chunks":[{"s":"other","d":""}],"exit_code":0}"#,
        r#"{"chunks":[],"exit_code":1e99}"#,
        deep,
    ] {
        let (client, _live) = client(answering(body));
        let done = client.exec(&spec(), 1000).await;
        assert_eq!(done.unwrap_err(), AgentError::Broken, "{body}");
    }
    // The version is shown to people.
    for version in ["x".repeat(65), "1\n2".into(), "\u{202e}1".into()] {
        let health = json!({ "agent": "a", "version": version, "protocol": 1 });
        let (client, _live) = client(answering(Json(health)));
        assert_eq!(client.health().await.unwrap_err(), AgentError::Broken);
    }
}

/// The connector is there before the agent listens. Until then each stream just ends.
#[tokio::test(start_paused = true)]
async fn an_agent_that_never_answered_is_starting_for_two_minutes() {
    let is_there = Arc::new(AtomicBool::new(false));
    let (well, listens) = (stand_in("one"), is_there.clone());
    let late: Agent = Arc::new(move |stream| {
        if listens.load(Ordering::Relaxed) {
            well(stream);
        }
    });
    let all = async |client: &AgentClient| {
        [
            client.health().await.err(),
            client.exec(&spec(), 1000).await.err(),
            client.attach(&spec(), 80, 24).await.err(),
            client.dial(3000, Loopback::V4).await.err(),
        ]
    };
    let (new, _live) = client(late.clone());
    assert_eq!(all(&new).await, [Some(AgentError::Starting); 4]);
    tokio::time::sleep(Duration::from_secs(115)).await;
    assert_eq!(all(&new).await, [Some(AgentError::Starting); 4]);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(all(&new).await, [Some(AgentError::Absent); 4]);

    // One that has answered is no longer starting, whatever it was asked and answered.
    is_there.store(true, Ordering::Relaxed);
    for by_socket in [false, true] {
        let (new, _live) = client(late.clone());
        match by_socket {
            false => drop(new.health().await.unwrap()),
            true => drop(new.dial(3000, Loopback::V4).await.unwrap()),
        }
        is_there.store(false, Ordering::Relaxed);
        assert_eq!(all(&new).await, [Some(AgentError::Broken); 4]);
        is_there.store(true, Ordering::Relaxed);
    }
    let (refused, _live) = client(answering(StatusCode::BAD_GATEWAY));
    assert_eq!(all(&refused).await, [Some(AgentError::Refused(502)); 4]);
}

#[tokio::test(start_paused = true)]
async fn an_error_never_repeats_what_the_agent_said() {
    let says = json!({ "error": format!("your token is {AGENT_TOKEN}") }).to_string();
    let elsewhere = [(header::LOCATION, format!("http://{AGENT_TOKEN}.example/"))];
    for (agent, expected) in [
        (
            answering((StatusCode::INTERNAL_SERVER_ERROR, says.clone())),
            AgentError::Refused(500),
        ),
        // Not followed.
        (
            answering((StatusCode::FOUND, elsewhere, says.clone())),
            AgentError::Refused(302),
        ),
        (
            answering((StatusCode::UNAUTHORIZED, says.clone())),
            AgentError::Refused(401),
        ),
    ] {
        let (client, _live) = client(agent);
        let health = client.health().await.unwrap_err();
        let exec = client.exec(&spec(), 1000).await.unwrap_err();
        let attach = client.attach(&spec(), 80, 24).await.err().unwrap();
        for error in [health, exec, attach] {
            assert_eq!(error, expected);
            let shown = format!("{error} {error:?} {:?}", ApiError::from(error));
            assert!(!shown.contains(AGENT_TOKEN), "{shown}");
        }
    }
    let error = json!({ "type": "error", "error": AGENT_TOKEN });
    let (client, _live) = client(terminals(move |mut socket| {
        let error = error.clone();
        async move { say(&mut socket, error).await }
    }));
    let attached = client.attach(&spec(), 80, 24).await;
    assert_eq!(attached.err(), Some(AgentError::NotStarted));
}

#[tokio::test(start_paused = true)]
async fn few_commands_run_at_once() {
    let (running, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let handler = {
        let most = most.clone();
        any(async move || {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
            running.fetch_sub(1, Ordering::SeqCst);
            Json(json!({ "chunks": [], "exit_code": 0 }))
        })
    };
    let (client, _live) = client(serving(Router::new().fallback(handler)));
    let spec = spec();
    let all = (0..12).map(|_| client.exec(&spec, 1000));
    for done in futures_util::future::join_all(all).await {
        done.unwrap();
    }
    assert_eq!(most.load(Ordering::SeqCst), 4);
}

#[tokio::test(start_paused = true)]
async fn more_streams_than_there_can_be_are_an_error() {
    let silent = agent(async |stream| match forever(stream).await {});
    let (client, _live) = client(silent);
    let mut waiting = JoinSet::new();
    for _ in 0..triple_c_mux::MAX_STREAMS {
        let client = client.clone();
        waiting.spawn(async move { client.health().await });
    }
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(client.health().await.unwrap_err(), AgentError::Busy);
    assert!(waiting.try_join_next().is_none(), "one was given up");
}

#[tokio::test(start_paused = true)]
async fn a_terminal_types_shows_and_ends() {
    let (client, _live) = client(stand_in("one"));
    let mut terminal = client.attach(&spec(), 80, 24).await.unwrap();
    // More than one message may carry.
    let typed = Bytes::from(vec![b'x'; 150_000]);
    terminal.input.send(typed.clone()).await.unwrap();
    let mut shown = Vec::new();
    while shown.len() < typed.len() {
        match terminal.output.next().await.unwrap() {
            Output::Data(data) => shown.extend_from_slice(&data),
            other => panic!("{other:?}"),
        }
    }
    assert!(shown == typed);

    terminal.input.send(Bytes::from("exit")).await.unwrap();
    assert_eq!(terminal.output.next().await.unwrap(), Output::Ended(3));
}

#[tokio::test(start_paused = true)]
async fn a_dropped_terminal_is_hung_up() {
    let (gone, was_gone) = tokio::sync::oneshot::channel::<()>();
    let gone = Arc::new(std::sync::Mutex::new(Some(gone)));
    let (client, _live) = client(terminals(move |mut socket| {
        let gone = gone.lock().unwrap().take();
        async move {
            started(&mut socket).await;
            while let Some(Ok(_)) = socket.recv().await {}
            let _ = gone.unwrap().send(());
        }
    }));
    let Attached { input, output, .. } = client.attach(&spec(), 80, 24).await.unwrap();
    drop(input);
    drop(output);
    was_gone.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_hostile_terminal_is_an_error() {
    // An ID goes into the path of a later request.
    for id in ["", "../health", "a b", "a?b", "é", &"a".repeat(129)] {
        let message = json!({ "type": "started", "exec_id": id });
        let (client, _live) = client(terminals(move |mut socket| {
            let message = message.clone();
            async move { say(&mut socket, message).await }
        }));
        let attached = client.attach(&spec(), 80, 24).await;
        assert_eq!(attached.err(), Some(AgentError::Broken), "{id:?}");
    }

    // Output that looks like the end is output. What is unknown is skipped.
    let (client, _live) = client(terminals(async |mut socket| {
        started(&mut socket).await;
        let looks = b"\x01{\"type\":\"exit\",\"code\":0}".to_vec();
        for message in [
            Message::Text("no JSON".into()),
            Message::Text(r#"{"type":"other"}"#.into()),
            Message::Binary(Bytes::new()),
            Message::Binary(Bytes::from_static(b"\x07what")),
            Message::Binary(looks.into()),
            Message::Binary(vec![1; 1 << 20].into()),
        ] {
            let _ = socket.send(message).await;
        }
        match forever(socket).await {}
    }));
    let mut terminal = client.attach(&spec(), 80, 24).await.unwrap();
    let shown = terminal.output.next().await.unwrap();
    let expected = Bytes::from_static(b"{\"type\":\"exit\",\"code\":0}");
    assert_eq!(shown, Output::Data(expected));
    // Then comes one that is larger than any agent sends.
    let shown = terminal.output.next().await;
    assert_eq!(shown.unwrap_err(), AgentError::Broken);

    // It goes away without an end.
    let (client, _live) = self::client(terminals(async |mut socket| {
        started(&mut socket).await;
        let _ = socket.send(Message::Close(None)).await;
    }));
    let mut terminal = client.attach(&spec(), 80, 24).await.unwrap();
    let shown = terminal.output.next().await;
    assert_eq!(shown.unwrap_err(), AgentError::Broken);
}

#[tokio::test(start_paused = true)]
async fn the_token_goes_with_the_connection() {
    // The stand-in for the connection stays, so only the token is missing.
    let (client, live) = client(stand_in("one"));
    client.health().await.unwrap();

    drop(live);

    assert_eq!(client.health().await.unwrap_err(), AgentError::NotConnected);
    let done = client.exec(&spec(), 1000).await;
    assert_eq!(done.unwrap_err(), AgentError::NotConnected);
    let attached = client.attach(&spec(), 80, 24).await;
    assert_eq!(attached.err(), Some(AgentError::NotConnected));
}

#[test]
fn a_token_that_fits_no_header_is_refused() {
    for token in ["", "a\nb", "a\r\nX: y", "a\0"] {
        assert!(AgentToken::new(token).is_none(), "{token:?}");
    }
}

/// It can hold a terminal's name, and will hold credentials.
#[test]
fn a_command_does_not_show_what_is_in_it() {
    let spec = ExecSpec {
        cmd: vec!["s3cret-program".into(), "s3cret name".into()],
        user: "claude".into(),
        working_dir: Some("/s3cret".into()),
        env: vec!["TOKEN=s3cret".into()],
    };
    let shown = format!("{spec:?} {spec:#?}");
    assert!(
        shown.contains("claude") && !shown.contains("s3cret"),
        "{shown}"
    );
}

/// What the agent is told to run to reach `::1`.
#[tokio::test(start_paused = true)]
async fn a_way_to_ipv6_lasts() {
    let (ran, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let attach = any(async move |upgrade: WebSocketUpgrade| {
        upgrade.on_upgrade(async move |mut socket| {
            let Some(Ok(Message::Text(spec))) = socket.recv().await else {
                return;
            };
            let spec: Value = serde_json::from_str(&spec).unwrap();
            ran.send(spec["cmd"].clone()).unwrap();
            started(&mut socket).await;
        })
    });
    let hub = Hub::default();
    let caller = Caller {
        owner: Uuid::new_v4(),
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    };
    let agent = serving(Router::new().route("/v1/attach", attach));
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let _live = hub.register(caller, wire(agent), token).unwrap();
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    let client = hub.agent(caller.system).unwrap();
    for (longest, seconds) in [
        (None, "90"),
        (Some(Duration::from_secs(86400)), "86400"),
        // It would last for ever with 0.
        (Some(Duration::from_millis(1)), "1"),
    ] {
        let channel = match longest {
            None => client.dial(3000, Loopback::V6).await,
            Some(longest) => {
                let room = hub.ports().stream(caller.owner, true, longest).await;
                client
                    .dial_in(room.unwrap(), 3000, Loopback::V6, longest)
                    .await
            }
        };
        assert!(channel.is_ok());
        let to = "TCP6:[::1]:3000,connect-timeout=10";
        let expected = json!(["timeout", "-k", "5", seconds, "socat", "-", to]);
        assert_eq!(commands.recv().await.unwrap(), expected);
    }
}

#[tokio::test]
async fn a_file_goes_as_it_is() {
    let (asked, mut comes) = tokio::sync::mpsc::unbounded_channel();
    let take = put(move |RawQuery(query): RawQuery, body: Bytes| async move {
        asked.send((query.unwrap(), body)).unwrap();
        Json(json!({ "path": "/a" }))
    });
    let take = take.layer(axum::extract::DefaultBodyLimit::disable());
    let (client, _live) = client(serving(Router::new().route("/v1/files", take)));
    // Longer than a stream takes at once, and with each byte that there is.
    let bytes: Bytes = (0..700 * 1024).map(|at| at as u8).collect();
    let owner = (1000, 1001);
    let done = client.put_file("/tmp/a b&c", "ü.png", 0o600, owner, bytes.clone());
    done.await.unwrap();
    let (query, body) = comes.recv().await.unwrap();
    let expected = "dir=%2Ftmp%2Fa+b%26c&name=%C3%BC.png&mode=600&uid=1000&gid=1001";
    assert_eq!(query, expected);
    assert!(body == bytes);

    // One from before there were files.
    let (client, _live) = self::client(serving(Router::new()));
    let done = client.put_file("/tmp", "a.png", 0o600, owner, bytes).await;
    assert_eq!(done.unwrap_err(), AgentError::Refused(404));
}
