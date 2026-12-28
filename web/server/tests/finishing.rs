//! Finishing a sign-in that a program on a system has begun: what the program
//! gets, what comes of what it answers, and what is kept of it.

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use triple_c_web::agent::{AgentClient, AgentError, AgentToken};
use triple_c_web::finishing::{finish, listeners, Address, Answer, Problem, MAX_TEXT};
use triple_c_web::hub::{Hub, Registration, MOST_TERMINALS_PER_USER};
use triple_c_web::systems::{Caller, CredentialId, State, SystemId};
use uuid::Uuid;

mod common;

use common::add_user;
use common::machine::{soon, until, wire, AGENT_TOKEN};
use common::terminals::{Fake, Program, Setup, FLOOD};
use common::{Client, Reply};

const V4: bool = false;
const V6: bool = true;
const SIGNED_IN: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<p>Signed in</p>";
const ADDRESS: &str = "http://localhost:8250/oidc/callback?code=s3cret&state=a%20b#s3cret";

/// The client for a machine without a service. The connection lasts as long as
/// the registration.
fn client(fake: &Fake) -> (AgentClient, Registration) {
    let caller = Caller {
        owner: Uuid::new_v4(),
        system: SystemId(Uuid::new_v4()),
        credential: CredentialId(Uuid::new_v4()),
        state: State::Active,
    };
    let hub = Hub::default();
    let token = AgentToken::new(AGENT_TOKEN).unwrap();
    let registration = hub.register(caller, wire(fake.agent()), token).unwrap();
    hub.move_door(caller.system, triple_c_web::updates::door::Leaf::Open);
    (hub.agent(caller.system).unwrap(), registration)
}

async fn finish_on(fake: &Fake, address: &str) -> Result<Answer, Problem> {
    let (agent, _live) = client(fake);
    let found = listeners(&agent).await.unwrap();
    finish(&agent, &Address::parse(address).unwrap(), &found).await
}

/// What comes of an answer like this.
async fn answered(program: Program) -> Result<(u16, String), Problem> {
    let fake = Fake::default();
    fake.run_program(V4, 8250, program);
    let done = finish_on(&fake, ADDRESS).await;
    assert_eq!(fake.tmux().called.len(), 1);
    done.map(|answer| (answer.status, answer.text))
}

fn saying(answer: impl Into<Vec<u8>>) -> Program {
    Program {
        answer: answer.into(),
        ..Program::default()
    }
}

#[tokio::test(start_paused = true)]
async fn the_program_gets_the_address_and_nothing_of_the_user() {
    for is_v6 in [V4, V6] {
        let fake = Fake::default();
        fake.listen(is_v6, 8250, SIGNED_IN);

        let answer = finish_on(&fake, ADDRESS).await.unwrap();

        assert_eq!((answer.status, &*answer.text), (200, "Signed in"));
        let tmux = fake.tmux();
        let [asked] = &tmux.called[..] else {
            panic!("called {} times", tmux.called.len())
        };
        let mut lines: Vec<_> = asked.trim_end().split("\r\n").collect();
        assert_eq!(
            lines.remove(0),
            "GET /oidc/callback?code=s3cret&state=a%20b HTTP/1.1"
        );
        lines.sort();
        assert_eq!(
            lines,
            [
                "accept: text/html, text/plain, */*;q=0.1",
                "connection: close",
                "host: localhost:8250"
            ]
        );
        // Others on the system can read what a command is.
        assert_eq!(tmux.commands.len(), 1 + usize::from(is_v6));
        assert!(!format!("{:?}", tmux.commands).contains("s3cret"));
    }
}

/// Its code is good for one time.
#[tokio::test(start_paused = true)]
async fn the_address_is_used_once_wherever_the_program_is() {
    // On both.
    let fake = Fake::default();
    fake.listen(V4, 8250, SIGNED_IN);
    fake.listen(V6, 8250, SIGNED_IN);
    finish_on(&fake, ADDRESS).await.unwrap();
    assert_eq!(fake.tmux().called.len(), 1);

    // It took the address and hung up, so nobody else gets it.
    for answer in ["", "garbage\r\n\r\n"] {
        fake.tmux().called.clear();
        fake.listen(V4, 8250, answer);
        let done = finish_on(&fake, ADDRESS).await;
        assert_eq!(done, Err(Problem::Unreadable), "{answer:?}");
        assert_eq!(fake.tmux().called.len(), 1, "{answer:?}");
    }

    // At ::1 too, where it is told apart by what socat complains about.
    for is_v6 in [V4, V6] {
        let resets = Program {
            resets: true,
            ..Program::default()
        };
        let fake = Fake::default();
        fake.run_program(is_v6, 8250, resets);
        let done = finish_on(&fake, ADDRESS).await;
        assert_eq!(done, Err(Problem::Unreadable), "{is_v6}");
        assert_eq!(fake.tmux().called.len(), 1);
    }

    // The one at 127.0.0.1 has just gone.
    fake.tmux().called.clear();
    fake.tmux().programs.remove(&(V4, 8250));
    let answer = finish_on(&fake, ADDRESS).await.unwrap();
    assert_eq!(answer.text, "Signed in");
    // And the other.
    fake.tmux().programs.clear();
    assert_eq!(finish_on(&fake, ADDRESS).await, Err(Problem::Unreached));
    assert_eq!(fake.tmux().called.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn only_where_something_listens_is_anything_called() {
    let fake = Fake::default();
    let done = finish_on(&fake, ADDRESS).await;
    assert_eq!(done, Err(Problem::NothingListens));
    fake.listen(V6, 8250, SIGNED_IN);
    for elsewhere in ["http://localhost:8251/", "http://127.0.0.1:8250/"] {
        let done = finish_on(&fake, elsewhere).await;
        assert_eq!(done, Err(Problem::NothingListens), "{elsewhere}");
    }
    assert!(fake.tmux().called.is_empty());
    finish_on(&fake, "http://[::1]:8250/").await.unwrap();
    assert!(fake.tmux().called[0].contains("host: [::1]:8250\r\n"));
}

#[tokio::test(start_paused = true)]
async fn every_kind_of_answer_becomes_a_short_text() {
    let long = "x".repeat(100_000);
    let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    for (answer, expected) in [
        (SIGNED_IN.to_owned(), (200, "Signed in")),
        // Without a type, as Claude Code does.
        (
            "HTTP/1.1 400 Bad Request\r\nTransfer-Encoding: chunked\r\n\r\n\
             7\r\nInvalid\r\n6\r\n state\r\n0\r\n\r\n"
                .into(),
            (400, "Invalid state"),
        ),
        // It breaks off, or makes no sense from there on.
        (format!("{chunked}2\r\nab\r\n5\r\nc"), (200, "abc")),
        (format!("{chunked}2\r\nab\r\nzz\r\nc"), (200, "ab")),
        ("HTTP/1.1 204 No Content\r\n\r\n".into(), (204, "")),
        ("HTTP/1.0 500 x\r\n\r\n<h1>No".into(), (500, "No")),
        // Of where it leads, only the host.
        (
            "HTTP/1.1 302 Found\r\nLocation: https://a:b@id.example.com:1/s3cret?s3cret\r\n\r\ns3cret".into(),
            (302, "It leads on to id.example.com."),
        ),
        (
            "HTTP/1.1 303 x\r\nLocation: /s3cret\r\nContent-Length: 6\r\n\r\ns3cret".into(),
            (303, ""),
        ),
        ("HTTP/1.1 302 Found\r\n\r\n".into(), (302, "")),
        ("HTTP/1.1 302 Found\r\nLocation: javascript:s3cret\r\n\r\n".into(), (302, "")),
        // What cannot be read is not shown.
        (
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n\x1f\x08garbage".into(),
            (200, ""),
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n\r\ngarbage".into(),
            (200, ""),
        ),
        // Only HTML has tags.
        (
            "HTTP/1.1 400 x\r\nContent-Type: text/plain\r\n\r\nexpected <state>, got <none>".into(),
            (400, "expected <state>, got <none>"),
        ),
        (
            "HTTP/1.1 400 x\r\nContent-Type: application/json\r\n\r\n{\"error\":\"a<b\"}".into(),
            (400, "{\"error\":\"a<b\"}"),
        ),
        // Behind a logo as large as OpenBao's.
        (
            format!("HTTP/1.1 200 OK\r\n\r\n<svg>{}</svg><p>Login failed", &long[..45_000]),
            (200, "Login failed"),
        ),
        (
            format!("HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n{long}"),
            (200, &long[..MAX_TEXT]),
        ),
    ] {
        let done = answered(saying(answer.clone())).await;
        let start = &answer[..answer.len().min(120)];
        assert_eq!(done, Ok((expected.0, expected.1.into())), "{start}");
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_never_ends_ends_here() {
    let start = tokio::time::Instant::now();
    let took = || start.elapsed().as_secs();
    // The head is there, and nothing or not all comes after it.
    let stays = Program {
        stays: true,
        ..saying("HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nSigned in")
    };
    let expected = Ok((200, "Signed in".into()));
    assert_eq!(answered(stays).await, expected);
    assert_eq!(took(), 5);
    // Nothing comes, or never all of the head.
    for answer in ["", "HTTP/1.1 200 OK\r\nX: "] {
        let before = took();
        let silent = Program {
            stays: true,
            ..saying(answer)
        };
        assert_eq!(answered(silent).await, Err(Problem::Silent));
        assert_eq!(took() - before, 30);
    }

    // It sends without a pause: in the body, the head, or before it.
    for (head, piece, expected) in [
        ("HTTP/1.1 200 OK\r\n\r\n", "word ", Ok(200)),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            "1\r\nx\r\n",
            Ok(200),
        ),
        ("HTTP/1.1 200 OK\r\n", "X: y\r\n", Err(Problem::Unreadable)),
        ("", "\0", Err(Problem::Unreadable)),
    ] {
        let fake = Fake::default();
        let flood = Program {
            floods: Some(piece.repeat(1000).into()),
            ..saying(head)
        };
        fake.run_program(V4, 8250, flood);
        let done = soon(finish_on(&fake, ADDRESS)).await;
        assert_eq!(done.map(|answer| answer.status), expected, "{head}{piece}");
        // It was held up, and then left.
        assert!(fake.taken.load(Ordering::SeqCst) < FLOOD, "{head}{piece}");
    }
}

/// The page waits for a minute. Whatever it tries, the service is done before.
#[tokio::test(start_paused = true)]
async fn both_ways_together_take_no_longer_than_one() {
    let fake = Fake::default();
    let silent = Program {
        stays: true,
        ..Program::default()
    };
    fake.listen(V4, 8250, SIGNED_IN);
    fake.run_program(V6, 8250, silent);
    fake.tmux().programs.remove(&(V4, 8250));
    fake.tmux().refuses_after = Duration::from_secs(20);
    let start = tokio::time::Instant::now();
    assert_eq!(finish_on(&fake, ADDRESS).await, Err(Problem::Silent));
    assert_eq!(start.elapsed().as_secs(), 30);
}

#[tokio::test(start_paused = true)]
async fn what_goes_through_the_relay_is_only_what_the_program_says() {
    let fake = Fake::default();
    let program = Program {
        stays: true,
        ..saying(SIGNED_IN.replace("<p>", "<p>\u{1}\u{2}"))
    };
    fake.run_program(V6, 8250, program);
    let answer = finish_on(&fake, ADDRESS).await.unwrap();
    assert_eq!(answer.text, "Signed in");
    // The program is let go.
    until(|| fake.gone.load(Ordering::SeqCst) == 1).await;
}

#[tokio::test(start_paused = true)]
async fn a_system_that_cannot_be_asked_is_an_error() {
    let fake = Fake::default();
    fake.listen(V4, 8250, SIGNED_IN);
    let (agent, live) = client(&fake);
    let found = listeners(&agent).await.unwrap();
    drop(live);
    let gone = AgentError::NotConnected;
    assert_eq!(listeners(&agent).await, Err(gone));
    let address = Address::parse(ADDRESS).unwrap();
    let done = finish(&agent, &address, &found).await;
    assert_eq!(done, Err(Problem::Agent(gone)));

    // More than anybody has.
    fake.tmux().listening = ": 0100007F:0001 00000000:0000 0A\n".repeat(10_000);
    let (agent, _live) = client(&fake);
    assert_eq!(listeners(&agent).await, Err(AgentError::TooMuchOutput));
    fake.tmux().broken = Some("grep");
    fake.tmux().listening.clear();
    assert_eq!(listeners(&agent).await.unwrap().len(), 0);
}

// Through the service.

fn path(setup: &Setup) -> String {
    format!("/api/systems/{}/sign-in", setup.system.0)
}

async fn send(client: &Client, path: &str, address: &str) -> Reply {
    let body = json!({ "address": address });
    client.send(Method::POST, path, Some(body)).await
}

async fn activity(setup: &Setup) -> Vec<(String, String, Value)> {
    let rows = triple_c_web::activity::list(&setup.pool, None, 200).await;
    let mut rows = rows.unwrap();
    rows.retain(|row| row.action == "send_sign_in_address");
    let rows = rows.into_iter().map(|row| {
        assert_eq!(row.target_id, Some(setup.system.0));
        assert_eq!(row.actor_id, Some(setup.ann));
        (row.action, row.result, row.detail)
    });
    rows.collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_finishes_a_sign_in_and_only_its_port_is_recorded() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let ports = format!("/api/systems/{}/ports", setup.system.0);
    assert_eq!(ann.get(&ports).await.json(), json!({ "ports": [] }));
    setup.fake.listen(V6, 41369, SIGNED_IN);
    setup.fake.listen(V4, 47900, SIGNED_IN);
    setup.fake.listen(V4, 8250, SIGNED_IN);
    let listed = ann.get(&ports).await.json();
    assert_eq!(listed, json!({ "ports": [8250, 41369] }));

    // Not even an admin.
    let root = add_user(&setup.pool, "root", true, &[]).await;
    let root = setup.client(root).await;
    let asked = setup.fake.tmux().commands.len();
    let reply = send(&root, &path(&setup), ADDRESS).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(root.get(&ports).await.status, StatusCode::NOT_FOUND);
    // An address that is none, or the agent's.
    for address in [
        "https://s3cret.example.com",
        "http://localhost:47900/s3cret",
    ] {
        let reply = send(&ann, &path(&setup), address).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(!reply.text().contains("s3cret"));
    }
    assert_eq!(setup.fake.tmux().commands.len(), asked);
    let reply = send(&ann, &path(&setup), "http://localhost:1/s3cret").await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert!(!reply.text().contains("s3cret"));
    assert!(setup.fake.tmux().called.is_empty());

    let reply = send(&ann, &path(&setup), ADDRESS).await;
    assert_eq!(reply.status, StatusCode::OK);
    let expected = json!({ "status": 200, "text": "Signed in" });
    assert_eq!(reply.json(), expected);
    setup.fake.listen(V4, 8250, "HTTP/1.1 400 x\r\n\r\ns3cret");
    let reply = send(&ann, &path(&setup), ADDRESS).await;
    assert_eq!(reply.json(), json!({ "status": 400, "text": "s3cret" }));
    setup.fake.listen(V4, 8250, "s3cret");
    let reply = send(&ann, &path(&setup), ADDRESS).await;
    // The program has it, so this is no 503.
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    assert!(!reply.text().contains("s3cret"));

    // Only whether the program got it, and never that it went well.
    let entry = |result: &str, port: u16| {
        let detail = json!({ "port": port, "sent": result == "ok" });
        ("send_sign_in_address".to_owned(), result.to_owned(), detail)
    };
    // The last first, and also the one that nothing listened for.
    let expected = [
        entry("ok", 8250),
        entry("ok", 8250),
        entry("ok", 8250),
        entry("failed", 1),
    ];
    assert_eq!(activity(&setup).await, expected);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_at_a_time_on_a_system_and_none_takes_a_terminals_room() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    let hangs = Program {
        stays: true,
        ..Program::default()
    };
    setup.fake.run_program(V4, 8250, hangs);
    setup.fake.listen(V4, 8251, SIGNED_IN);
    let agent = setup.state.hub.agent(setup.system).unwrap();
    let terminals: Vec<_> = (0..MOST_TERMINALS_PER_USER)
        .map(|_| agent.terminal_room().unwrap())
        .collect();
    assert!(agent.terminal_room().is_err());

    let mut hanging = Vec::new();
    for count in 1..=2 {
        let (client, path) = (setup.ann().await, path(&setup));
        hanging.push(tokio::spawn(
            async move { send(&client, &path, ADDRESS).await },
        ));
        until(|| setup.fake.tmux().called.len() == count).await;
    }
    let reply = send(&ann, &path(&setup), "http://localhost:8251/").await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.text().contains("two sign-ins"), "{}", reply.text());
    assert_eq!(setup.fake.tmux().called.len(), 2);

    // Another system has room of its own.
    let fake = Fake::default();
    fake.listen(V4, 8251, SIGNED_IN);
    let (other, _machine) = setup.system(setup.ann, "other", &fake).await;
    let there = format!("/api/systems/{}/sign-in", other.0);
    let reply = send(&ann, &there, "http://localhost:8251/").await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());

    // Whoever hangs up does not end what they began, nor free its room.
    hanging.pop().unwrap().abort();
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let reply = send(&ann, &path(&setup), "http://localhost:8251/").await;
        assert!(reply.text().contains("two sign-ins"), "{}", reply.text());
    }

    // Those that hang end with the connection, and leave their room. Whoever
    // has gone meanwhile is recorded all the same.
    setup.state.hub.disconnect_system(setup.system);
    let reply = soon(hanging.pop().unwrap()).await.unwrap();
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
    soon(async {
        let count = "SELECT count(*) FROM activity WHERE action = 'send_sign_in_address'";
        while sqlx::query_scalar::<_, i64>(count)
            .fetch_one(&setup.pool)
            .await
            .unwrap()
            < 2
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    drop(terminals);
    setup.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_has_ten_tries_a_minute() {
    let setup = Setup::new().await;
    let ann = setup.ann().await;
    setup.fake.listen(V4, 8250, SIGNED_IN);
    for _ in 0..10 {
        let reply = send(&ann, &path(&setup), ADDRESS).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    }
    // From another session too.
    let again = setup.ann().await;
    let reply = send(&again, &path(&setup), ADDRESS).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(reply.headers.contains_key("retry-after"));
    assert_eq!(setup.fake.tmux().called.len(), 10);
    // Which leaves them other changes.
    setup.terminal().await;
    setup.finish().await;
}
