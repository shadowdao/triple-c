//! The way in for the agents of terminals: whose credential counts, for how long and
//! for what, and how much of the service they get.

use std::cell::Cell;
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, Method, Request, StatusCode};
use axum::middleware::map_request;
use axum::routing::post;
use axum::Router;
use chrono::{TimeDelta, Utc};
use http_body::Frame;
use serde_json::{json, Value};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_util::task::AbortOnDropHandle;
use triple_c_web::auth::{terminal, Access, CurrentTerminal};
use triple_c_web::error::ApiError;
use triple_c_web::routes::{router, router_from, table};
use triple_c_web::serve::serve;
use triple_c_web::settings::{self, Everybody, Key, SharedMemory, Values, Whose};
use triple_c_web::terminals::TerminalId;
use triple_c_web::AppState;
use uuid::Uuid;

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::notes::{mcp, message, told, Agent};
use common::{add_user, send, Client, Reply, ALL_AREAS, COOKIE, ORIGIN};

async fn service() -> (PgPool, Router) {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    (pool, router)
}

fn assert_served(reply: &Reply) {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
}

fn assert_refused(reply: &Reply, why: &str) {
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{why}");
    // The same whatever is wrong.
    assert_eq!(reply.json(), json!({ "error": "not signed in" }), "{why}");
}

async fn ping(agent: &Agent) -> Reply {
    agent.ask("ping", json!({})).await
}

#[tokio::test]
async fn claude_code_is_answered_as_it_expects() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;

    // The order in which it asks.
    let reply = agent.ask("server/discover", json!({})).await;
    assert_served(&reply);
    assert_eq!(reply.json()["error"]["code"], -32601);
    assert_eq!(reply.json()["id"], 7);
    for (asked, answered) in [
        ("2025-11-25", "2025-11-25"),
        ("2025-06-18", "2025-06-18"),
        ("2026-07-28", "2025-11-25"),
    ] {
        let params = json!({
            "protocolVersion": asked,
            "capabilities": { "roots": { "listChanged": true } },
            "clientInfo": { "name": "claude-code", "version": "2.1.358" },
        });
        let reply = agent.ask("initialize", params).await;
        assert_served(&reply);
        let result = &reply.json()["result"];
        assert_eq!(result["protocolVersion"], answered);
        assert_eq!(result["capabilities"], json!({ "tools": {} }));
        assert!(!reply.headers.contains_key("mcp-session-id"));
        assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(reply.headers[header::CONNECTION], "close");
        assert_eq!(reply.headers[header::CONTENT_TYPE], "application/json");
    }
    let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let reply = agent.send(initialized.to_string()).await;
    assert_eq!((reply.status, reply.body.len()), (StatusCode::ACCEPTED, 0));
    let reply = agent.ask("tools/list", json!({})).await;
    assert!(reply.json()["result"]["tools"].is_array());
    assert_eq!(ping(&agent).await.json()["result"], json!({}));
    for id in [json!("a-1"), json!(-3)] {
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": "ping" });
        assert_eq!(agent.send(body.to_string()).await.json()["id"], id);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn what_is_no_single_request_is_refused_and_not_quoted() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;

    let ping = message("ping", json!({}));
    let with = |key: &str, value: Value| {
        let mut message = ping.clone();
        message[key] = value;
        message.to_string()
    };
    for (body, code) in [
        ("marker".into(), -32700),
        (String::new(), -32700),
        (json!([ping]).to_string(), -32600),
        ("[]".into(), -32600),
        ("\"marker\"".into(), -32600),
        (
            json!({ "jsonrpc": "2.0", "id": 1, "result": {} }).to_string(),
            -32600,
        ),
        (with("jsonrpc", json!("marker")), -32600),
        (with("method", json!(["marker"])), -32600),
        (with("id", json!({ "marker": 1 })), -32600),
        (with("id", json!("marker".repeat(100))), -32600),
    ] {
        let reply = agent.send(body.clone()).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(reply.json()["error"]["code"], code, "{body}");
        assert!(!reply.text().contains("marker"), "{}", reply.text());
    }
    let reply = agent.ask("marker", json!({})).await;
    assert!(!reply.text().contains("marker"), "{}", reply.text());
    // Without an ID nobody waits for it, whatever it asks for.
    let unasked = json!({ "jsonrpc": "2.0", "method": "tools/call", "params": {} });
    let reply = agent.send(unasked.to_string()).await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);

    let long = format!("{}{}", " ".repeat(64 * 1024), ping);
    let reply = agent.send(long).await;
    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);

    common::drop_test_db(pool).await;
}

/// The answer repeats an ID, so it is only what can be repeated as it was.
#[tokio::test]
async fn an_id_is_a_short_text_or_a_whole_number() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let ping = |id: &str| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);

    let longest = format!("\"{}\"", "a".repeat(200));
    let most = i64::MAX.to_string();
    for id in [
        "0",
        "-3",
        &most,
        "\"\"",
        "\"a\\\"\\n\"",
        r#""\ud83d\ude00""#,
        &longest,
    ] {
        let reply = agent.send(ping(id)).await;
        assert_served(&reply);
        let expected: Value = serde_json::from_str(id).unwrap();
        assert_eq!(reply.json()["id"], expected, "{id}");
    }

    let long_text = format!("\"{}\"", "a".repeat(201));
    let long_number = "9".repeat(5000);
    let too_much = "9".repeat(20);
    let twice = ping("1,\"id\":2");
    for id in [
        "1e999",
        "-1e999",
        "1.5",
        "1e3",
        &too_much,
        &long_number,
        r#""\ud800""#,
        r#""\udc00a""#,
        &long_text,
        "null",
        "true",
        "{}",
        "{\"a\":1}",
        "[]",
        "[1]",
        "1,\"id\":2",
    ] {
        let reply = agent.send(ping(id)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{id:.20}");
        let said = reply.json();
        assert_eq!(said["error"]["code"], -32600, "{id:.20}");
        assert_eq!(said.get("id"), Some(&Value::Null), "{id:.20}");
    }
    let reply = agent
        .send(twice.replace("\"method\":\"ping\"", "\"method\":\"tools/list\""))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    // Without one it is a notification, which has no answer.
    let reply = agent.send(r#"{"jsonrpc":"2.0","method":"ping"}"#).await;
    assert_eq!((reply.status, reply.body.len()), (StatusCode::ACCEPTED, 0));

    common::drop_test_db(pool).await;
}

/// The service behind real connections, and where it is.
async fn served(router: Router) -> (SocketAddr, AbortOnDropHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let never = std::future::pending();
        // Longer than anything here takes: it is not what ends a connection.
        let time = Duration::from_secs(60);
        let ready = std::future::ready(());
        let _ = serve(listener, router, never, ready, time, Duration::ZERO).await;
    });
    (address, AbortOnDropHandle::new(server))
}

/// Sends a request on a connection of its own, and does not wait for the answer.
async fn connect(address: SocketAddr, authorization: &str, body: &str) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: {authorization}\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream
}

/// Idle agents would else hold the places that one address has.
#[tokio::test]
async fn the_connection_is_closed_after_each_answer() {
    let pool = common::test_db().await;
    let router = router(common::state_at(pool.clone(), "http://localhost"));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let (address, _server) = served(router).await;
    let body = message("ping", json!({})).to_string();
    let right = format!("Bearer {}", agent.credential);
    for (authorization, status) in [(&*right, "200 OK"), ("Bearer no", "401 Unauthorized")] {
        let mut stream = connect(address, authorization, &body).await;
        let mut answer = String::new();
        let closed = stream.read_to_string(&mut answer);
        let closed = tokio::time::timeout(Duration::from_secs(20), closed).await;
        closed.expect("it is still connected").unwrap();
        assert!(
            answer.starts_with(&format!("HTTP/1.1 {status}")),
            "{answer}"
        );
        assert!(answer.contains("\r\nconnection: close\r\n"), "{answer}");
    }

    common::drop_test_db(pool).await;
}

/// The database works on, also if whoever asked has gone.
#[tokio::test]
async fn agents_that_close_their_connections_take_no_more_of_the_database() {
    let pool = common::test_db().await;
    let router = router(common::state_at(pool.clone(), "http://localhost"));
    let mut agents = Vec::new();
    for n in 0..6 {
        let user = add_user(&pool, &format!("user {n}"), false, &[]).await;
        agents.push(Agent::new(&router, &pool, user).await);
    }
    let (address, _server) = served(router).await;
    // Not of the service's own connections.
    let options = pool.connect_options();
    let mut watch = PgConnection::connect_with(&options).await.unwrap();
    let mut lock = PgConnection::connect_with(&options).await.unwrap();

    // Each of the two that a request asks: for its credential, and for the notes.
    for table in ["terminal_credentials", "notes"] {
        let mut lock = lock.begin().await.unwrap();
        let holder = common::process_id(&mut lock).await;
        let sql = format!("LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *lock)
            .await
            .unwrap();
        let is_over = Cell::new(false);
        let ask = async {
            let body = json!({ "name": "search_notes", "arguments": {} });
            let body = message("tools/call", body).to_string();
            for _ in 0..3 {
                for agent in &agents {
                    let right = format!("Bearer {}", agent.credential);
                    let stream = connect(address, &right, &body).await;
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    drop(stream);
                }
            }
            is_over.set(true);
        };
        let look = async {
            let (mut most, mut slowest) = (0, Duration::ZERO);
            loop {
                let of_agents: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity
                     WHERE application_name = current_setting('application_name')
                         AND $1 = ANY(pg_blocking_pids(pid))",
                )
                .bind(holder)
                .fetch_one(&mut watch)
                .await
                .unwrap();
                most = most.max(of_agents);
                let began = Instant::now();
                sqlx::query("SELECT 1").execute(&pool).await.unwrap();
                slowest = slowest.max(began.elapsed());
                tokio::time::sleep(Duration::from_millis(10)).await;
                if is_over.get() {
                    return (most, slowest);
                }
            }
        };
        let ((), (most, slowest)) = tokio::join!(ask, look);
        assert!(
            (1..=2).contains(&most),
            "{table}: {most} statements at once"
        );
        assert!(slowest < Duration::from_secs(2), "{table}: {slowest:?}");
        lock.rollback().await.unwrap();
    }

    common::drop_test_db(pool).await;
}

/// The same of people, who can ask for a whole export, and for lists and sums of much.
#[tokio::test]
async fn people_who_look_at_many_notes_leave_the_database_to_others() {
    let pool = common::test_db().await;
    let router = router(common::state(pool.clone()));
    let mut sessions = Vec::new();
    for name in ["ann", "bob", "cid"] {
        let user = add_user(&pool, name, name == "ann", &[]).await;
        let client = Client::signed_in(&router, &pool, user).await;
        sessions.push(client.token.unwrap());
    }
    let dora = add_user(&pool, "dora", false, &[]).await;
    let dora = Client::signed_in(&router, &pool, dora).await.token.unwrap();
    // There are many, and none is of those who ask.
    let others = add_user(&pool, "others", false, &[]).await;
    sqlx::query(
        "INSERT INTO notes (id, user_id, title, text, by_agent, created_at, changed_at)
         SELECT gen_random_uuid(), $1, i, 'text', true, now(), now()
         FROM generate_series(1, 20000) i",
    )
    .bind(others)
    .execute(&pool)
    .await
    .unwrap();
    let (address, _server) = served(router).await;
    let get = async |session: &str, path: &str| {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: tcw.example.com\r\nCookie: {COOKIE}={session}\r\n\
             Connection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        stream
    };
    let status = async |mut stream: TcpStream| {
        let mut answer = Vec::new();
        let read = stream.read_to_end(&mut answer);
        let read = tokio::time::timeout(Duration::from_secs(30), read).await;
        read.expect("there is no answer").unwrap();
        String::from_utf8_lossy(&answer[..12.min(answer.len())]).into_owned()
    };
    let paths = [
        "/api/notes/export",
        "/api/notes/numbers",
        "/api/notes?words=text",
    ];

    // 30 at once of one person, who stays: an address can have 32.
    for path in paths {
        let mut all = Vec::new();
        for _ in 0..30 {
            all.push(get(&sessions[0], path).await);
        }
        let began = Instant::now();
        assert_eq!(status(get(&dora, "/api/me").await).await, "HTTP/1.1 200");
        let waited = began.elapsed();
        assert!(waited < Duration::from_secs(2), "{path}: {waited:?}");
        for stream in all {
            let status = status(stream).await;
            assert!(
                // 503: on a slow machine its time in the database was over.
                ["HTTP/1.1 200", "HTTP/1.1 429", "HTTP/1.1 503"].contains(&&*status),
                "{status}"
            );
        }
    }

    // While the notes are held, each of theirs waits in the database for as long as it may.
    let options = pool.connect_options();
    let mut watch = PgConnection::connect_with(&options).await.unwrap();
    let mut lock = PgConnection::connect_with(&options).await.unwrap();
    let mut lock = lock.begin().await.unwrap();
    let holder = common::process_id(&mut lock).await;
    sqlx::query("LOCK TABLE notes IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    // Not for ever, and it is no failure of the service.
    let first = status(get(&sessions[0], paths[0]).await).await;
    assert_eq!(first, "HTTP/1.1 503");
    for (who, wanted) in [(1, 1), (3, 2)] {
        let is_over = Cell::new(false);
        let ask = async {
            for n in 0..12 {
                let stream = get(&sessions[n % who], paths[n % paths.len()]).await;
                tokio::time::sleep(Duration::from_millis(150)).await;
                // Gone before there is an answer.
                drop(stream);
            }
            is_over.set(true);
        };
        let look = async {
            let mut most = 0;
            while !is_over.get() {
                let blocked: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity
                     WHERE application_name = current_setting('application_name')
                         -- The database looks after so many new rows by itself.
                         AND backend_type = 'client backend'
                         AND $1 = ANY(pg_blocking_pids(pid))",
                )
                .bind(holder)
                .fetch_one(&mut watch)
                .await
                .unwrap();
                most = most.max(blocked);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            most
        };
        let ((), most) = tokio::join!(ask, look);
        assert_eq!(most, wanted, "statements at once of {who} people");
        // Whoever stays is told to come again.
        let status = status(get(&sessions[0], paths[0]).await).await;
        assert!(
            ["HTTP/1.1 429", "HTTP/1.1 503"].contains(&&*status),
            "{status}"
        );
        if who == 1 {
            // Until the last of these has given its place back.
            tokio::time::sleep(Duration::from_secs(6)).await;
        }
    }
    lock.rollback().await.unwrap();
    assert_eq!(
        status(get(&sessions[0], paths[0]).await).await,
        "HTTP/1.1 200"
    );

    common::drop_test_db(pool).await;
}

/// Its agent does not know whether it was saved, and sends it again.
#[tokio::test]
async fn a_change_whose_client_has_gone_can_be_sent_again() {
    let pool = common::test_db().await;
    let state = common::state_at(pool.clone(), "http://localhost");
    let router = router(state.clone());
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Note", "first").await;
    let (address, _server) = served(router).await;

    let mut lock = pool.begin().await.unwrap();
    let holder = common::process_id(&mut lock).await;
    sqlx::query("SELECT FROM notes WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *lock)
        .await
        .unwrap();
    let change = json!({ "id": id, "version": 1, "text": "second" });
    let call = json!({ "name": "write_note", "arguments": change });
    let body = message("tools/call", call).to_string();
    let right = format!("Bearer {}", agent.credential);
    let stream = connect(address, &right, &body).await;
    common::wait_for_blocked(&pool, holder, 1).await;
    drop(stream);
    // For the service to see it. It stops then, and waits for what is not at its end.
    let mut stops = tokio::spawn(async move { state.close_sockets().await });
    let early = tokio::time::timeout(Duration::from_millis(200), &mut stops).await;
    assert!(early.is_err(), "it did not wait");
    lock.commit().await.unwrap();
    stops.await.unwrap();
    let version = sqlx::query_scalar::<_, i32>("SELECT version FROM notes WHERE id = $1");
    let version = version.bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(version, 2, "it was given up halfway");
    let again = agent.tool("write_note", change).await.done();
    assert_eq!(
        (&again["unchanged"], &again["version"]),
        (&json!(true), &json!(2))
    );
    let other = json!({ "id": id, "version": 1, "text": "third" });
    let conflict = agent.tool("write_note", other).await;
    assert!(conflict.is_error, "{}", conflict.said);
    assert_eq!(conflict.said["note"]["text"], "second");

    common::drop_test_db(pool).await;
}

/// Whatever had them did not come to its end, and is answered all the same.
#[tokio::test]
async fn a_panic_keeps_no_place() {
    async fn panics(State(state): State<AppState>) -> StatusCode {
        let _work = state.notes_room.begin(&state.pool, None).await.unwrap();
        panic!("as the test wants it");
    }
    let pool = common::test_db().await;
    let state = common::state(pool.clone());
    let broken = table().into_iter().map(|mut route| {
        if route.access == Access::Terminal {
            route.handler = post(panics);
        }
        route
    });
    let broken = router_from(state.clone(), broken.collect());
    // The same places.
    let router = router(state);
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;

    // More than there are, for a person, in all, and in the database.
    for _ in 0..10 {
        let reply = send(&broken, agent.request("{}")).await;
        assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!reply.text().contains("as the test"), "{}", reply.text());
    }
    for _ in 0..3 {
        assert_served(&ping(&agent).await);
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn nothing_but_the_credential_of_a_terminal_opens_it() {
    let (pool, router) = service().await;
    let root = add_user(&pool, "root", true, &[]).await;
    let agent = Agent::new(&router, &pool, root).await;
    assert_served(&ping(&agent).await);
    let (of_system, ..) = enrol(&pool, agent.system).await;
    let session = Client::signed_in(&router, &pool, root).await;
    let (_, program) = Client::program(&router, &pool, root, &ALL_AREAS).await;
    let api_token = program.api_token.clone().unwrap();

    let ping = || message("ping", json!({})).to_string();
    let unknown = format!("Bearer tcwm_{}", "A".repeat(43));
    let same_part = format!("Bearer tcwt_{}", &agent.credential["tcwm_".len()..]);
    for (what, authorization) in [
        ("an API token", format!("Bearer {api_token}")),
        ("a system's credential", with_credential(&of_system)),
        (
            "one of a terminal in its form",
            format!("Triple-C {}", agent.credential),
        ),
        ("an unknown one", unknown),
        ("the prefix of an API token", same_part),
        (
            "a variable that was not set",
            "Bearer ${TRIPLE_C_MEMORY_TOKEN}".into(),
        ),
        ("nothing", String::new()),
    ] {
        assert_refused(&send(&router, mcp(&authorization, ping())).await, what);
    }
    let mut twice = agent.request(ping());
    let again = twice.headers()[header::AUTHORIZATION].clone();
    twice.headers_mut().append(header::AUTHORIZATION, again);
    assert_refused(&send(&router, twice).await, "two credentials");
    let mut without = agent.request(ping());
    without.headers_mut().remove(header::AUTHORIZATION);
    assert_refused(&send(&router, without).await, "no credential");

    // A browser is refused, also with a credential that is right.
    let cookie = format!("{COOKIE}={}", session.token.as_deref().unwrap());
    for (name, value) in [
        (header::ORIGIN, ORIGIN),
        (header::ORIGIN, "https://other.example.com"),
        (header::COOKIE, &cookie),
    ] {
        let mut request = agent.request(ping());
        request.headers_mut().insert(&name, value.parse().unwrap());
        let reply = send(&router, request).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}: {value}");
    }
    let reply = session.send(Method::POST, "/mcp", Some(json!({}))).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);

    // Only POST, and it says so without an open stream.
    for method in [Method::GET, Method::DELETE, Method::HEAD] {
        let mut request = agent.request(Body::empty());
        *request.method_mut() = method.clone();
        let reply = send(&router, request).await;
        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn the_credential_of_a_terminal_opens_nothing_else() {
    let (pool, router) = service().await;
    // Whoever may do everything, so that nothing else is what refuses it.
    let root = add_user(&pool, "root", true, &[]).await;
    let agent = Agent::new(&router, &pool, root).await;
    let mut walked = 0;

    for route in table().into_iter().filter(|r| r.access != Access::Terminal) {
        let name = format!("{} {}", route.method, route.path);
        let id = Uuid::new_v4().to_string();
        let path = route.path.replace("{id}", &id).replace("{terminal}", &id);
        // A new one each time, or the limit on wrong ones would answer.
        let router = common::router_on(&pool);
        for scheme in ["Bearer", "Triple-C"] {
            for upgrade in [false, true] {
                let mut request = agent.request(Body::empty());
                *request.method_mut() = route.method.clone();
                *request.uri_mut() = path.parse().unwrap();
                let headers = request.headers_mut();
                let value = format!("{scheme} {}", agent.credential);
                headers.insert(header::AUTHORIZATION, value.parse().unwrap());
                if upgrade {
                    headers.insert(header::UPGRADE, "websocket".parse().unwrap());
                    headers.insert(header::CONNECTION, "upgrade".parse().unwrap());
                    headers.insert(header::SEC_WEBSOCKET_VERSION, "13".parse().unwrap());
                    let key = "dGhlIHNhbXBsZSBub25jZQ==";
                    headers.insert(header::SEC_WEBSOCKET_KEY, key.parse().unwrap());
                }
                let reply = send(&router, request).await;
                assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{name}");
            }
        }
        walked += 1;
    }
    assert!(walked > 60, "{walked}");
    // In a cookie or in the address it is nothing either.
    let mut as_session = Client::anonymous(&router);
    as_session.token = Some(agent.credential.clone());
    let reply = as_session.get("/api/me").await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    common::drop_test_db(pool).await;
}

/// Each case the design lists, but for the setting: see [`what_is_set_counts_at_each_request`].
#[tokio::test]
async fn a_credential_stops_counting_at_once() {
    let (pool, router) = service().await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let run = async |sql: &'static str, id: Uuid| {
        let done = sqlx::query(sql).bind(id).execute(&pool).await.unwrap();
        assert_eq!(done.rows_affected(), 1, "{sql}");
    };
    for what in ["ended", "deleted", "handed over", "blocked", "too old"] {
        let ann = add_user(&pool, what, false, &[]).await;
        let agent = Agent::new(&router, &pool, ann).await;
        // On the same system, and the owner's on another.
        let beside = Agent::on(&router, &pool, ann, agent.system, Utc::now()).await;
        let elsewhere = Agent::new(&router, &pool, ann).await;
        assert_served(&ping(&agent).await);
        let system = agent.system.0;
        match what {
            "ended" => terminal::withdraw(&pool, agent.system, agent.terminal)
                .await
                .unwrap(),
            "deleted" => run("DELETE FROM systems WHERE id = $1", system).await,
            "handed over" => {
                sqlx::query("UPDATE systems SET owner_id = $2 WHERE id = $1")
                    .bind(system)
                    .bind(bob)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "blocked" => run("UPDATE users SET blocked = true WHERE id = $1", ann).await,
            _ => {
                let old = "UPDATE terminal_credentials SET made_at = now() - interval '30 days'
                           WHERE terminal = $1";
                run(old, agent.terminal.0).await;
            }
        }
        assert_refused(&ping(&agent).await, what);
        // And no more than that stops.
        let still = |counts: bool| match counts {
            true => StatusCode::OK,
            false => StatusCode::UNAUTHORIZED,
        };
        let beside_counts = ["ended", "too old"].contains(&what);
        assert_eq!(ping(&beside).await.status, still(beside_counts), "{what}");
        let elsewhere_counts = what != "blocked";
        assert_eq!(
            ping(&elsewhere).await.status,
            still(elsewhere_counts),
            "{what}"
        );
    }

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_credential_is_made_for_ones_own_system_only_and_stored_as_a_hash() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    let agent = Agent::on(&router, &pool, ann, system, Utc::now()).await;
    let next = TerminalId(Uuid::new_v4());
    let made = terminal::create(&pool, bob, system, next, None, Utc::now()).await;
    assert!(matches!(made, Err(ApiError::NotFound)), "somebody else's");

    assert_eq!(agent.credential.len(), "tcwm_".len() + 43);
    let row: String = sqlx::query_scalar("SELECT t::text FROM terminal_credentials t")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!row.contains(&agent.credential["tcwm_".len()..]));

    let old = Agent::on(
        &router,
        &pool,
        ann,
        system,
        Utc::now() - TimeDelta::days(30),
    )
    .await;
    assert_refused(&ping(&old).await, "too old");
    assert_eq!(terminal::prune(&pool, Utc::now()).await.unwrap(), 1);
    assert_eq!(terminal::prune(&pool, Utc::now()).await.unwrap(), 0);
    assert_served(&ping(&agent).await);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn wrong_credentials_are_limited_and_do_not_shut_out_right_ones() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    // Known to be right by now.
    assert_served(&ping(&agent).await);

    let mut refused = None;
    for n in 0..500 {
        let wrong = format!("Bearer tcwm_{n:0>43}");
        let reply = send(&router, mcp(&wrong, "{}")).await;
        if reply.status == StatusCode::TOO_MANY_REQUESTS {
            refused = Some(reply);
            break;
        }
        assert_refused(&reply, "wrong");
    }
    let refused = refused.expect("one may try as often as one likes");
    assert!(refused.headers.contains_key(header::RETRY_AFTER));
    assert_served(&ping(&agent).await);
    // Those of API tokens are counted elsewhere.
    let root = add_user(&pool, "root", true, &[]).await;
    let (_, program) = Client::program(&router, &pool, root, &ALL_AREAS).await;
    assert_eq!(program.get("/api/users").await.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

/// Its Claude goes on, and does not know better.
#[tokio::test]
async fn a_terminal_that_ended_shuts_out_nobody_at_its_address() {
    let (pool, router) = service().await;
    let root = add_user(&pool, "root", true, &[]).await;
    let ended = Agent::new(&router, &pool, root).await;
    terminal::withdraw(&pool, ended.system, ended.terminal)
        .await
        .unwrap();
    let mut refused = 0;
    for _ in 0..100 {
        match ping(&ended).await.status {
            StatusCode::UNAUTHORIZED => refused += 1,
            // It alone.
            status => assert_eq!(status, StatusCode::TOO_MANY_REQUESTS),
        }
        // What is no credential at all costs nothing.
        assert_refused(&send(&router, mcp("Bearer ${TOKEN}", "{}")).await, "none");
    }
    assert!((1..100).contains(&refused), "{refused}");

    let new = Agent::new(&router, &pool, root).await;
    assert_served(&ping(&new).await);
    let (_, program) = Client::program(&router, &pool, root, &ALL_AREAS).await;
    assert_eq!(program.get("/api/users").await.status, StatusCode::OK);

    common::drop_test_db(pool).await;
}

/// The database is not even asked whose it is.
#[tokio::test]
async fn one_credential_is_looked_up_300_times_a_minute() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let began = Instant::now();
    for _ in 0..300 {
        assert_served(&ping(&agent).await);
    }
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE terminal_credentials IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let reply = ping(&agent).await;
    if began.elapsed() < Duration::from_secs(55) {
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
    }
    drop(lock);

    common::drop_test_db(pool).await;
}

/// New terminals wait for the database, and API tokens do not wait for them.
#[tokio::test]
async fn agents_take_no_place_of_an_api_token() {
    let (pool, router) = service().await;
    let root = add_user(&pool, "root", true, &[]).await;
    let mut agents = Vec::new();
    for _ in 0..17 {
        agents.push(Agent::new(&router, &pool, root).await);
    }
    let last = agents.pop().unwrap();
    let (_, program) = Client::program(&router, &pool, root, &ALL_AREAS).await;
    let mut lock = pool.begin().await.unwrap();
    let holder = common::process_id(&mut lock).await;
    sqlx::query("LOCK TABLE terminal_credentials IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let began = Instant::now();
    let asked = futures_util::future::join_all(agents.iter().map(ping));
    let of_program = async {
        common::wait_for_blocked(&pool, holder, 2).await;
        // Each keeps its place until its look-up has ended, 2 s after it began.
        let is_soon = began.elapsed() < Duration::from_millis(1500);
        let status = ping(&last).await.status;
        if is_soon {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        }
        program.get("/api/users").await.status
    };
    let (_, of_program) = tokio::join!(asked, of_program);
    assert_eq!(of_program, StatusCode::OK);
    drop(lock);

    common::drop_test_db(pool).await;
}

/// What the setting says when something is changed counts, and not what it said when
/// the request came.
#[tokio::test]
async fn whether_an_agent_may_write_is_asked_when_it_does() {
    let pool = common::test_db().await;
    let state = common::state(pool.clone());
    let table = table().into_iter().map(|mut route| {
        if route.access == Access::Terminal {
            let before = |mut request: Request<Body>| async {
                let terminal = request.extensions_mut().get_mut::<CurrentTerminal>();
                terminal.unwrap().may = SharedMemory::Off;
                request
            };
            route.handler = route.handler.layer(map_request(before));
        }
        route
    });
    let router = router_from(state, table.collect());
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    agent.write("Note", "text").await;

    common::drop_test_db(pool).await;
}

fn memory(shared_memory: Option<SharedMemory>) -> Values {
    Values {
        shared_memory,
        ..Values::default()
    }
}

async fn set(pool: &PgPool, whose: Whose, what: Option<SharedMemory>) {
    let mut tx = pool.begin().await.unwrap();
    settings::save(&mut tx, whose, &memory(what)).await.unwrap();
    tx.commit().await.unwrap();
}

async fn set_for_everybody(pool: &PgPool, what: Option<SharedMemory>, is_enforced: bool) {
    let new = Everybody {
        values: memory(what),
        enforced: is_enforced
            .then_some(Key::SharedMemory)
            .into_iter()
            .collect(),
        max_permission_mode: None,
    };
    let mut tx = pool.begin().await.unwrap();
    settings::save_everybody(&mut tx, &new).await.unwrap();
    tx.commit().await.unwrap();
}

const READ_ONLY: &str = "The shared memory is set to reading only for this system.";
const OFF: &str = "The shared memory is switched off in the settings of Triple-C.";

#[tokio::test]
async fn what_is_set_counts_at_each_request() {
    use SharedMemory::{Off, Read, Write};
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Note", "text").await;
    let system = Whose::System(agent.system);
    let mut n = 0;
    let mut check = async |what: SharedMemory, why: &str| {
        n += 1;
        let read = agent.call("read_note", json!({ "id": id })).await;
        let new = json!({ "title": format!("Note {n}"), "text": "text" });
        let written = agent.call("write_note", new).await;
        if what == Off {
            assert_eq!(told(&read).refused(), OFF, "{why}");
            return assert_eq!(told(&written).refused(), OFF, "{why}");
        }
        told(&read).done();
        match what {
            Read => assert_eq!(told(&written).refused(), READ_ONLY, "{why}"),
            _ => drop(told(&written).done()),
        }
    };
    check(Write, "nobody chose").await;
    set_for_everybody(&pool, Some(Read), false).await;
    check(Read, "for everybody").await;
    set(&pool, Whose::User(ann), Some(Off)).await;
    check(Off, "of the account").await;
    set(&pool, system, Some(Write)).await;
    check(Write, "of the system").await;
    set_for_everybody(&pool, Some(Off), true).await;
    check(Off, "enforced").await;
    // The same credential, once it is on again.
    set_for_everybody(&pool, None, false).await;
    check(Write, "on again").await;

    // Of all tools that change something, none does.
    set(&pool, system, Some(Read)).await;
    for (tool, arguments) in [
        (
            "write_note",
            json!({ "id": id, "version": 1, "text": "new" }),
        ),
        (
            "change_note",
            json!({ "id": id, "old": "text", "new": "new" }),
        ),
        ("delete_note", json!({ "id": id, "version": 1 })),
        ("propose_note", json!({ "id": id, "team": "dev" })),
    ] {
        assert_eq!(agent.tool(tool, arguments).await.refused(), READ_ONLY);
    }
    assert!(agent.search("text").await.contains(&id));
    let note = agent.tool("read_note", json!({ "id": id })).await.done();
    assert_eq!(
        (&note["text"], &note["version"]),
        (&json!("text"), &json!(1))
    );

    common::drop_test_db(pool).await;
}

/// Claude is told why, and nothing else: no answer differs by what notes there are.
#[tokio::test]
async fn while_it_is_off_each_tool_says_so_and_nothing_of_the_notes() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let id = agent.write("Marker", "marker").await;
    let hello = json!({ "protocolVersion": "2025-11-25", "capabilities": {} });
    let asks = [
        ("initialize", hello),
        ("ping", json!({})),
        ("tools/list", json!({})),
    ];
    let mut before = Vec::new();
    for (method, params) in &asks {
        before.push(agent.ask(method, params.clone()).await.json());
    }
    set(&pool, Whose::User(ann), Some(SharedMemory::Off)).await;
    for ((method, params), before) in asks.iter().zip(before) {
        let reply = agent.ask(method, params.clone()).await;
        assert_served(&reply);
        assert_eq!(reply.json()["result"], before["result"], "{method}");
    }
    for (tool, arguments) in [
        ("search_notes", json!({ "words": "marker" })),
        ("search_notes", json!({})),
        ("read_note", json!({ "id": id })),
        ("read_note", json!({ "id": Uuid::nil() })),
        ("read_note", json!({ "wrong": 1 })),
        ("write_note", json!({ "title": "Marker", "text": "new" })),
        (
            "change_note",
            json!({ "id": id, "old": "marker", "new": "new" }),
        ),
        ("delete_note", json!({ "id": id, "version": 1 })),
        ("propose_note", json!({ "id": id, "team": "dev" })),
    ] {
        assert_eq!(agent.tool(tool, arguments).await.refused(), OFF, "{tool}");
    }

    // One that does not count is refused all the same.
    sqlx::query("UPDATE terminal_credentials SET made_at = now() - interval '31 days'")
        .execute(&pool)
        .await
        .unwrap();
    assert_refused(&ping(&agent).await, "too old");
    sqlx::query("DELETE FROM terminal_credentials")
        .execute(&pool)
        .await
        .unwrap();
    assert_refused(&ping(&agent).await, "withdrawn");

    common::drop_test_db(pool).await;
}

/// Or a few busy terminals would use up what everybody's new ones need.
#[tokio::test]
async fn a_memory_that_is_off_is_no_wrong_credential() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let system = add_system(&pool, ann, "box").await;
    set(&pool, Whose::System(system), Some(SharedMemory::Off)).await;
    // More than the 30 wrong ones that an address may have.
    for _ in 0..40 {
        let agent = Agent::on(&router, &pool, ann, system, Utc::now()).await;
        assert_served(&ping(&agent).await);
    }
    assert_served(&ping(&Agent::new(&router, &pool, ann).await).await);

    common::drop_test_db(pool).await;
}

/// The rest of it comes when it is told to.
struct InTwo {
    parts: Vec<Bytes>,
    waiting: Arc<Semaphore>,
    rest: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl http_body::Body for InTwo {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.parts.len() == 1 {
            self.waiting.add_permits(1);
            std::task::ready!(self.rest.as_mut().poll(context));
        }
        Poll::Ready(self.parts.pop().map(|part| Ok(Frame::data(part))))
    }
}

#[tokio::test]
async fn what_is_set_while_a_request_arrives_counts_for_it() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    for what in [SharedMemory::Read, SharedMemory::Off] {
        set(&pool, Whose::User(ann), None).await;
        let call = json!({ "name": "write_note", "arguments": { "title": "New", "text": "text" } });
        let mut first = Bytes::from(message("tools/call", call).to_string());
        let second = first.split_off(20);
        let (waiting, go_on) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
        let body = InTwo {
            parts: vec![second, first],
            waiting: waiting.clone(),
            rest: {
                let go_on = go_on.clone();
                Box::pin(async move { go_on.acquire().await.unwrap().forget() })
            },
        };
        let change = async {
            waiting.acquire().await.unwrap().forget();
            set(&pool, Whose::User(ann), Some(what)).await;
            go_on.add_permits(1);
        };
        let (reply, ()) = tokio::join!(agent.send(Body::new(body)), change);
        match what {
            SharedMemory::Off => assert_eq!(told(&reply).refused(), OFF),
            _ => assert_eq!(told(&reply).refused(), READ_ONLY),
        }
    }
    let notes: i64 = sqlx::query_scalar("SELECT count(*) FROM notes")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(notes, 0);

    common::drop_test_db(pool).await;
}

/// A body of which the end never comes.
struct Endless;

/// The same, and says when somebody waits for it.
struct Waited(Option<Arc<Semaphore>>);

impl http_body::Body for Waited {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if let Some(waiting) = self.0.take() {
            waiting.add_permits(1);
        }
        Poll::Pending
    }
}

#[tokio::test]
async fn eight_requests_are_handled_at_once() {
    let (pool, router) = service().await;
    let mut agents = Vec::new();
    for n in 0..5 {
        let user = add_user(&pool, &format!("user {n}"), false, &[]).await;
        agents.push(Agent::new(&router, &pool, user).await);
    }
    let last = agents.pop().unwrap();
    let waiting = Arc::new(Semaphore::new(0));
    let slow = (0..8).map(|n| agents[n / 2].send(Body::new(Waited(Some(waiting.clone())))));
    let ninth = async {
        let _all = waiting.acquire_many(8).await.unwrap();
        ping(&last).await
    };
    let (slow, ninth) = tokio::join!(futures_util::future::join_all(slow), ninth);
    for reply in slow {
        assert_eq!(reply.status, StatusCode::REQUEST_TIMEOUT);
    }
    assert_eq!(ninth.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(ninth.headers.contains_key(header::RETRY_AFTER));
    assert_served(&ping(&last).await);

    common::drop_test_db(pool).await;
}

impl http_body::Body for Endless {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Poll::Pending
    }
}

#[tokio::test]
async fn slow_bodies_take_the_places_of_nobody_else_and_not_for_long() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let slow = Agent::new(&router, &pool, ann).await;
    let other = Agent::new(&router, &pool, bob).await;

    let began = Instant::now();
    let hang = async || slow.send(Body::new(Endless)).await.status;
    let third = async {
        // Only once the other two have their places.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let theirs = ping(&other).await.status;
        (theirs, ping(&slow).await)
    };
    let (first, second, (theirs, third)) = tokio::join!(hang(), hang(), third);
    assert_eq!(first, StatusCode::REQUEST_TIMEOUT);
    assert_eq!(second, StatusCode::REQUEST_TIMEOUT);
    // Not the 30 seconds that other routes give.
    assert!((5..30).contains(&began.elapsed().as_secs()));
    assert_eq!(theirs, StatusCode::OK);
    // It waited for a place, and was told to come back.
    assert_eq!(third.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(third.headers.contains_key(header::RETRY_AFTER));
    assert_served(&ping(&slow).await);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_database_that_is_busy_is_no_wrong_credential() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let agent = Agent::new(&router, &pool, ann).await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE terminal_credentials IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();

    // More than there are places, and the pages still get their connections.
    let all = (0..6).map(|_| ping(&agent));
    let all = futures_util::future::join_all(all);
    let session = Client::signed_in(&router, &pool, ann).await;
    let page = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        session.get("/api/me").await.status
    };
    let (all, page) = tokio::join!(all, page);
    assert_eq!(page, StatusCode::OK);
    for reply in all {
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
        assert!(reply.text().contains("try again"), "{}", reply.text());
    }
    drop(lock);
    assert_served(&ping(&agent).await);

    common::drop_test_db(pool).await;
}

#[tokio::test]
async fn a_persons_agents_share_a_limit_on_requests() {
    let (pool, router) = service().await;
    let ann = add_user(&pool, "ann", false, &[]).await;
    let bob = add_user(&pool, "bob", false, &[]).await;
    let (one, two) = (
        Agent::new(&router, &pool, ann).await,
        Agent::new(&router, &pool, ann).await,
    );
    for n in 0..300 {
        assert_served(&ping(if n % 2 == 0 { &one } else { &two }).await);
    }
    for agent in [&one, &two] {
        let reply = ping(agent).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(reply.headers.contains_key(header::RETRY_AFTER));
    }
    assert_served(&ping(&Agent::new(&router, &pool, bob).await).await);

    common::drop_test_db(pool).await;
}
