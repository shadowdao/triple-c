//! That one request is one request, for the browser, the service and the program, and one
//! answer one answer. With the bytes as they are sent, in both directions, from sides that
//! keep to no rules.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

mod common;

use common::ports::*;
use common::terminals::Fake;

/// All that the program got, of each connection.
type Seen = Arc<Mutex<Vec<Vec<u8>>>>;

/// Whether `asked` ends where its own head says.
fn is_whole(asked: &[u8]) -> bool {
    let asked = String::from_utf8_lossy(asked).to_ascii_lowercase();
    let Some((head, body)) = asked.split_once("\r\n\r\n") else {
        return false;
    };
    let mut lines = head.lines();
    if lines.any(|line| line == "transfer-encoding: chunked") {
        return body.ends_with("0\r\n\r\n");
    }
    let mut lines = head.lines();
    let length = lines.find_map(|line| line.strip_prefix("content-length: "));
    body.len() >= length.map_or(0, |length| length.parse().unwrap())
}

/// A program that answers this to each request, and notes everything that comes, to the end
/// of the connection.
fn says(fake: &Fake, answer: &'static [u8]) -> Seen {
    let seen = Seen::default();
    let of = seen.clone();
    fake.tmux().programs.clear();
    runs(
        fake,
        3000,
        talk(move |mut stream| {
            let seen = of.clone();
            async move {
                let number = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(Vec::new());
                    seen.len() - 1
                };
                let mut has_answered = false;
                let mut piece = [0; 4096];
                while let Ok(count @ 1..) = stream.read(&mut piece).await {
                    let is_all = {
                        let mut seen = seen.lock().unwrap();
                        seen[number].extend_from_slice(&piece[..count]);
                        is_whole(&seen[number])
                    };
                    if is_all && !has_answered {
                        has_answered = true;
                        let _ = stream.write_all(answer).await;
                    }
                }
            }
        }),
    );
    seen
}

const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
const SECOND: &str = "GET /second HTTP/1.1\r\nHost: localhost\r\n\r\n";

/// The status of an answer, which is the only one there.
fn status(answer: &str) -> u16 {
    assert!(answer.starts_with("HTTP/1.1 "), "{answer:?}");
    let heads = answer.matches("HTTP/1.1 ").count();
    assert_eq!(heads, 1, "{answer:?}");
    answer[9..12].parse().unwrap()
}

#[tokio::test]
async fn one_request_is_one_request() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let seen = says(&fake, OK);
    let served = world.serves(|_| ()).await;
    let host = format!("{name}.example.com");

    // What is sent, the answer, and what is behind the program's head, if it gets one.
    for (line, more, body, expected, program) in [
        ("GET /", "", "", 200, Some("")),
        // A second one in its wake is not answered, here or there.
        ("GET /", "", SECOND, 200, Some("")),
        ("POST /", "Content-Length: 4\r\n", "body", 200, Some("body")),
        (
            "POST /",
            "Content-Length: 4\r\n",
            &format!("body{SECOND}"),
            200,
            Some("body"),
        ),
        ("GET /", "Content-Length: 4\r\n", "body", 200, Some("body")),
        (
            "POST /",
            "Transfer-Encoding: chunked\r\n",
            "4;name=value\r\nbody\r\n0\r\nX-Trailer: 1\r\n\r\n",
            200,
            Some("4\r\nbody\r\n0\r\n\r\n"),
        ),
        // Two lengths of one body.
        (
            "POST /",
            "Content-Length: 4\r\nTransfer-Encoding: chunked\r\n",
            &format!("0\r\n\r\n{SECOND}"),
            200,
            Some("0\r\n\r\n"),
        ),
        (
            "POST /",
            "Transfer-Encoding: chunked\r\nContent-Length: 60\r\n",
            &format!("0\r\n\r\n{SECOND}"),
            200,
            Some("0\r\n\r\n"),
        ),
        (
            "POST /",
            "Content-Length: 4\r\nContent-Length: 0\r\n",
            "body",
            400,
            None,
        ),
        ("POST /", "Content-Length: 4, 0\r\n", "body", 400, None),
        ("POST /", "Content-Length: +4\r\n", "body", 400, None),
        ("POST /", "Content-Length: 0x4\r\n", "body", 400, None),
        (
            "POST /",
            "Transfer-Encoding : chunked\r\n",
            "0\r\n\r\n",
            400,
            None,
        ),
        (
            "POST /",
            "X-A: b\r\n Transfer-Encoding: chunked\r\n",
            "0\r\n\r\n",
            400,
            None,
        ),
        (
            "POST /",
            "Transfer-Encoding: gzip, chunked\r\n",
            "0\r\n\r\n",
            400,
            None,
        ),
        (
            "POST /",
            "Transfer-Encoding: chunked, gzip\r\n",
            "0\r\n\r\n",
            400,
            None,
        ),
        (
            "POST /",
            "Transfer-Encoding: xchunked\r\n",
            "0\r\n\r\n",
            400,
            None,
        ),
        (
            "POST /",
            "Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n",
            "0\r\n\r\n",
            400,
            None,
        ),
        ("GET /", "X-A: b\0c\r\n", "", 400, None),
        ("GET /", "X-A: b\rX-B: c\r\n", "", 400, None),
        ("GET /", "X A: b\r\n", "", 400, None),
        ("GET /a b", "", "", 400, None),
        (
            "GET /",
            "Host: tcw.example.com\r\nConnection: close\r\n",
            "",
            400,
            None,
        ),
        // Ways out of HTTP.
        (
            "GET /",
            "Connection: Upgrade, HTTP2-Settings\r\nUpgrade: h2c\r\nHTTP2-Settings: AAMAAABk\r\n",
            "",
            200,
            Some(""),
        ),
        (
            "CONNECT 127.0.0.1:2375",
            "Connection: close\r\n",
            "",
            400,
            None,
        ),
        (&format!("CONNECT {host}:443"), "", "", 405, None),
        ("TRACE /", "", "", 405, None),
        (
            "GET /",
            "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\nContent-Length: 4\r\n",
            "body",
            400,
            None,
        ),
        // An address in full.
        (&format!("GET http://{host}/a?b"), "", "", 200, Some("")),
        (
            "GET http://localhost:2375/",
            "Connection: close\r\n",
            "",
            400,
            None,
        ),
    ] {
        let before = seen.lock().unwrap().len();
        let mut asks = browser.head(&name, line, more);
        asks.push_str(body);
        let answer = served.tells(asks.as_bytes()).await;
        let case = format!("{line} {more:?} {body:?}");
        assert_eq!(status(&answer), expected, "{case}: {answer:?}");
        let seen = seen.lock().unwrap()[before..].to_vec();
        assert_eq!(
            seen.len(),
            usize::from(program.is_some()),
            "{case}: {seen:?}"
        );
        if let Some(program) = program {
            let seen = String::from_utf8(seen[0].clone()).unwrap();
            let (head, body) = seen.split_once("\r\n\r\n").unwrap();
            assert_eq!(body, program, "{case}: {seen}");
            assert_eq!(seen.matches(" HTTP/1.1\r\n").count(), 1, "{seen}");
            let lower = head.to_ascii_lowercase();
            let lengths = ["content-length:", "transfer-encoding:"];
            let lengths: usize = lengths.iter().map(|name| lower.matches(name).count()).sum();
            assert!(lengths <= 1, "{case}: {seen}");
            for word in ["upgrade", "http2-settings", "trailer", "example.com", "tcw"] {
                assert!(!lower.contains(word), "{case}: {seen}");
            }
            assert!(lower.contains("\r\nhost: localhost:3000"), "{seen}");
            assert!(lower.contains("\r\nconnection: close"), "{seen}");
        }
    }
    // The service itself says that the body may come, so that the program never does.
    let asks = browser.head(
        &name,
        "POST /",
        "Content-Length: 4\r\nExpect: 100-continue\r\n",
    );
    let answer = served.tells(format!("{asks}body").as_bytes()).await;
    let answer = answer
        .strip_prefix("HTTP/1.1 100 Continue\r\n\r\n")
        .unwrap_or(&answer);
    assert_eq!(status(answer), 200);
    let last = seen.lock().unwrap().last().unwrap().clone();
    let last = String::from_utf8(last).unwrap().to_ascii_lowercase();
    assert!(
        last.ends_with("\r\n\r\nbody") && !last.contains("expect"),
        "{last}"
    );
    // As HTTP/2 begins if nobody has asked.
    let answer = served.tells(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await;
    assert!(!answer.contains(" 200 "), "{answer}");
    world.finish().await;
}

/// The program never gets the end of a body that broke off or is none.
#[tokio::test]
async fn a_body_that_breaks_off_does_not_look_whole() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let seen = says(&fake, OK);
    let served = world.serves(|_| ()).await;
    for body in [
        "4\r\nbody\r\nzz\r\n",
        "4\r\nbodyXX0\r\n\r\n",
        "ffffffffffffffffff\r\nx",
    ] {
        let head = browser.head(&name, "POST /", "Transfer-Encoding: chunked\r\n");
        let answer = served.tells(format!("{head}{body}").as_bytes()).await;
        assert!(!answer.contains(" 200 "), "{answer}");
    }
    for asked in seen.lock().unwrap().iter() {
        assert!(!is_whole(asked), "{}", String::from_utf8_lossy(asked));
    }
    world.finish().await;
}

#[tokio::test]
async fn one_answer_is_one_answer() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let served = world.serves(|_| ()).await;
    // The answer, the status, and the end of what the browser gets.
    let cases: [(&str, &[u8], u16, &str); 23] = [
        ("GET", b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nHTTP/1.1 200 OK\r\n\r\n", 502, "no proper answer"),
        ("GET", b"HTTP/1.1 103 Early Hints\r\nLink: </a>\r\nX-Early: 1\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", 200, "\r\n\r\nok"),
        ("GET", b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", 200, "\r\n\r\nok"),
        ("GET", b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: Set-Cookie\r\n\r\n2;x=y\r\nok\r\n0\r\nSet-Cookie: early=1\r\n\r\n", 200, "\r\n\r\n2\r\nok\r\n0\r\n\r\n"),
        // More than it says.
        ("GET", b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok and more", 200, "\r\n\r\nok"),
        ("GET", b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nokHTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nsecond", 200, "\r\n\r\nok"),
        ("GET", b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\nHTTP/1.1 200 OK\r\n\r\nsecond", 200, "\r\n\r\n"),
        // Without a body, whatever is there.
        ("HEAD", b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nsecond", 200, "\r\n\r\n"),
        ("GET", b"HTTP/1.1 304 Not Modified\r\nContent-Length: 6\r\n\r\nsecond", 304, "\r\n\r\n"),
        ("GET", b"HTTP/1.1 204 No Content\r\nContent-Length: 6\r\n\r\nsecond", 204, "\r\n\r\n"),
        ("GET", b"HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nsecond\r\n0\r\n\r\n", 204, "\r\n\r\n"),
        // Two lengths.
        ("GET", b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\nsecond", 200, "\r\n\r\n2\r\nok\r\n0\r\n\r\n"),
        ("GET", b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 6\r\n\r\nsecond", 502, "no proper answer"),
        ("GET", b"HTTP/1.1 200 OK\r\nContent-Length: +6\r\n\r\nsecond", 502, "no proper answer"),
        ("GET", b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n6\r\nsecond\r\n0\r\n\r\n", 502, "no proper answer"),
        ("GET", b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\nsecond", 502, "no proper answer"),
        // What it calls the status is not said.
        ("GET", b"HTTP/1.1 200 X-Second\r\nContent-Length: 2\r\n\r\nok", 200, "\r\n\r\nok"),
        ("GET", b"HTTP/1.1 200 OK\r\nX-A: b\0c\r\n\r\nsecond", 502, "no proper answer"),
        ("GET", b"HTTP/1.1 200 OK\r\nX A: b\r\n\r\nsecond", 502, "no proper answer"),
        ("GET", b"HTTP/2 200 OK\r\n\r\nsecond", 502, "no proper answer"),
        ("GET", b"\x15\x03\x01\x00\x02\x02\x46second\r\n\r\n", 502, "no proper answer"),
        ("GET", b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999\r\n\r\nsecond", 502, "no proper answer"),
        ("POST", b"HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nKeep-Alive: timeout=99\r\nContent-Length: 2\r\n\r\nok", 200, "\r\n\r\nok"),
    ];
    for (method, says_this, expected, end) in cases {
        let _seen = says(&fake, says_this);
        let case = String::from_utf8_lossy(says_this);
        let asks = browser.head(&name, &format!("{method} /"), "");
        let answer = served.tells(asks.as_bytes()).await;
        assert_eq!(status(&answer), expected, "{case}: {answer:?}");
        assert!(answer.contains(end), "{case}: {answer:?}");
        if expected != 502 {
            assert!(answer.ends_with(end), "{case}: {answer:?}");
        }
        let lower = answer.to_ascii_lowercase();
        assert!(lower.contains("\r\nconnection: close\r\n"), "{answer:?}");
        for word in ["second", "early", "trailer", "keep-alive", "upgrade"] {
            assert!(!lower.contains(word), "{case}: {answer:?}");
        }
        // Nothing is left for the next one.
        let _seen = says(&fake, OK);
        let answer = served.tells(asks.as_bytes()).await;
        assert_eq!(status(&answer), 200, "{case}: {answer:?}");
        assert!(
            method == "HEAD" || answer.ends_with("\r\n\r\nok"),
            "{answer:?}"
        );
    }

    // What a HEAD would have been long is said, once.
    let _seen = says(&fake, b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n");
    let asks = browser.head(&name, "HEAD /", "");
    let answer = served.tells(asks.as_bytes()).await.to_ascii_lowercase();
    assert_eq!(
        answer.matches("content-length: 6\r\n").count(),
        1,
        "{answer}"
    );
    world.finish().await;
}

/// An answer that breaks off is not taken for a whole one, which a browser would keep.
#[tokio::test]
async fn an_answer_that_breaks_off_does_not_look_whole() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let served = world.serves(|_| ()).await;
    for (answer, says) in [
        ("Content-Length: 10\r\n\r\npart", "content-length: 10\r\n"),
        (
            "Transfer-Encoding: chunked\r\n\r\n4\r\npart\r\n",
            "transfer-encoding: chunked",
        ),
        (
            "Transfer-Encoding: chunked\r\n\r\n4\r\npart\r\nzz\r\n",
            "transfer-encoding: chunked",
        ),
    ] {
        let answer = format!("HTTP/1.1 200 OK\r\n{answer}");
        runs(
            &fake,
            3000,
            talk(move |mut stream| {
                let answer = answer.clone();
                async move {
                    head(&mut stream).await;
                    let _ = stream.write_all(answer.as_bytes()).await;
                }
            }),
        );
        let asks = browser.head(&name, "GET /", "");
        let got = served.tells(asks.as_bytes()).await;
        assert_eq!(status(&got), 200, "{got}");
        assert!(got.to_ascii_lowercase().contains(says), "{got}");
        assert!(!got.ends_with("0\r\n\r\n"), "{got}");
        fake.tmux().programs.clear();
    }
    world.finish().await;
}

/// Only what was asked for as a WebSocket and is answered as one becomes one.
#[tokio::test]
async fn nothing_but_a_websocket_is_opened() {
    let world = World::new().await;
    let fake = Fake::default();
    let _machine = world.connects(&fake);
    let name = world.open(3000).await;
    let browser = world.let_in(&name).await;
    let served = world.serves(|_| ()).await;
    let asks = browser.head(
        &name,
        "GET /",
        "Connection: keep-alive, Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n",
    );
    for (answer, expected) in [
        (
            "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: h2c\r\n\r\n",
            502,
        ),
        ("HTTP/1.1 101 X\r\nConnection: Upgrade\r\n\r\n", 502),
        (
            "HTTP/1.1 101 X\r\nUpgrade: websocket\r\nUpgrade: h2c\r\n\r\n",
            502,
        ),
        ("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nno", 200),
    ] {
        let seen = says(&fake, answer.as_bytes());
        let got = served.tells(asks.as_bytes()).await;
        assert_eq!(status(&got), expected, "{answer:?}: {got}");
        let seen = seen.lock().unwrap()[0].clone();
        let seen = String::from_utf8(seen).unwrap().to_ascii_lowercase();
        assert!(seen.contains("connection: upgrade\r\n"), "{seen}");
        assert!(seen.contains("upgrade: websocket\r\n"), "{seen}");
        assert_eq!(seen.matches("connection: ").count(), 1, "{seen}");
    }
    // Nor if the browser asked for something else, which the program was not told.
    let other = browser.head(&name, "GET /", "Connection: Upgrade\r\nUpgrade: h2c\r\n");
    let answer = b"HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n";
    let _seen = says(&fake, answer);
    assert_eq!(status(&served.tells(other.as_bytes()).await), 502);
    // Both sides then get exactly what the other says, from the first byte.
    runs(
        &fake,
        3000,
        talk(|mut stream| async move {
            head(&mut stream).await;
            let answer = "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: WebSocket\r\n\
                          X-Accel-Redirect: /x\r\nContent-Length: 5\r\n\r\nfirst";
            let _ = stream.write_all(answer.as_bytes()).await;
            let mut said = [0; 5];
            let _ = stream.read_exact(&mut said).await;
            let _ = stream.write_all(&said).await;
        }),
    );
    let got = served.tells(format!("{asks}early").as_bytes()).await;
    assert_eq!(status(&got), 101);
    let (head, body) = got.split_once("\r\n\r\n").unwrap();
    assert_eq!(body, "firstearly");
    let head = head.to_ascii_lowercase();
    assert!(
        !head.contains("accel") && !head.contains("content-length"),
        "{head}"
    );
    tokio::time::timeout(Duration::from_secs(60), world.finish())
        .await
        .unwrap();
}
