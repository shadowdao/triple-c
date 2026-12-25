//! What a request's body takes at most. In a test binary of its own with one
//! test, which counts what is allocated.

use std::alloc::{GlobalAlloc, Layout, System};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, Method, Request, StatusCode};
use http_body::Frame;
use triple_c_web::memory::BODY;
use triple_c_web::routes::{router, JSON_BODY, SECRET_BODY};

mod common;

use common::notes::Agent;
use common::{add_user, send, Client, COOKIE, ORIGIN};

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: it only passes everything on to the system's allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(held, Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Relaxed);
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A body that arrives in pieces of one size, and may then never end.
struct Pieces {
    rest: Bytes,
    size: usize,
    ends: bool,
}

impl http_body::Body for Pieces {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.rest.is_empty() && !self.ends {
            return Poll::Pending;
        }
        let size = self.size.min(self.rest.len());
        let piece = self.rest.split_to(size);
        Poll::Ready((size > 0).then(|| Ok(Frame::data(piece))))
    }
}

#[tokio::test]
async fn a_body_takes_no_more_than_was_counted_for_it() {
    let pool = common::test_db().await;
    // Only the body that never ends may run into its time.
    let with_time = |seconds| {
        let mut state = common::state(pool.clone());
        state.body_timeout = Duration::from_secs(seconds);
        router(state)
    };
    let (impatient, router) = (with_time(5), with_time(600));
    let ann = add_user(&pool, "ann", false, &[]).await;
    let ann = Client::signed_in(&router, &pool, ann).await;
    let token = ann.token.as_deref().unwrap();
    // Whatever is set up only once.
    assert_eq!(ann.get("/api/secrets").await.status, StatusCode::OK);

    let secret = |value: &str| {
        let value = format!(r#"{{"env":{{"variable":"NOTE","value":"{value}"}}}}"#);
        Bytes::from(format!(
            r#"{{"scope":"user","name":"note","value":{value}}}"#
        ))
    };
    let largest = secret(&"\\u0001".repeat(64 * 1024));
    let too_long = secret(&format!("\\n{}", "x".repeat(SECRET_BODY - 1024)));
    assert!(largest.len() <= SECRET_BODY && too_long.len() <= SECRET_BODY);
    let several = |one: &str, count: usize| {
        let all = vec![one; count].join(",");
        Bytes::from(format!(r#"{{"scope":"user","variables":[{all}]}}"#))
    };
    let shortest = r#"{"variable":"","value":""}"#;
    let shortest = several(shortest, SECRET_BODY / (shortest.len() + 1) - 2);
    let longest = "x".repeat(SECRET_BODY / 200 - 40);
    // One is there by then.
    let longest: Vec<String> = (0..199)
        .map(|n| format!(r#"{{"variable":"N{n}","value":"{longest}"}}"#))
        .collect();
    let longest = several(&longest.join(","), 1);
    assert!(shortest.len() <= SECRET_BODY && longest.len() <= SECRET_BODY);
    let (one, more) = ("/api/secrets", "/api/secrets/several");
    let cases = [
        (one, too_long.clone(), 1, false, StatusCode::REQUEST_TIMEOUT),
        (one, too_long, 1000, true, StatusCode::BAD_REQUEST),
        (one, largest, 1000, true, StatusCode::CREATED),
        (more, shortest, 1000, true, StatusCode::BAD_REQUEST),
        (more, longest, 1000, true, StatusCode::CREATED),
    ];
    for (path, body, size, ends, expected) in cases {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, format!("{COOKIE}={token}"));
        let body = Pieces {
            rest: body,
            size,
            ends,
        };
        let request = request.body(Body::new(body)).unwrap();
        let before = HELD.load(Relaxed);
        PEAK.store(before, Relaxed);

        let reply = send(if ends { &router } else { &impatient }, request).await;

        let peak = PEAK.load(Relaxed) - before;
        assert_eq!(reply.status, expected, "{}", reply.text());
        eprintln!("{path} {expected}: {} KiB", peak / 1024);
        assert!(peak < BODY * SECRET_BODY, "{path} {expected}: {peak}");
    }

    // The same for an agent's, with the answer: the note as it is now, which is as large.
    let agent = ann_agent(&router, &pool).await;
    let text = "\"\\".repeat(8 * 1024);
    let note = serde_json::json!({ "title": "note", "text": text });
    let id = agent.tool("write_note", note).await.done()["id"].clone();
    let escaped: String = "ä"
        .repeat(8 * 1024)
        .encode_utf16()
        .map(|c| format!("\\u{c:04x}"))
        .collect();
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"write_note","arguments":{{"id":{id},"version":9,"text":"{escaped}"}}}}}}"#
    );
    let shortest = format!("[{}0]", "0,".repeat(JSON_BODY / 2 - 2));
    for (body, expected) in [(body, StatusCode::OK), (shortest, StatusCode::BAD_REQUEST)] {
        assert!(body.len() <= JSON_BODY);
        let body = Pieces {
            rest: body.into(),
            size: 1000,
            ends: true,
        };
        let request = agent.request(Body::new(body));
        let before = HELD.load(Relaxed);
        PEAK.store(before, Relaxed);
        let reply = send(&router, request).await;
        let peak = PEAK.load(Relaxed) - before;
        assert_eq!(reply.status, expected, "{}", reply.text());
        eprintln!("/mcp {expected}: {} KiB", peak / 1024);
        // The body's room, and that of an answer.
        assert!(peak < BODY * JSON_BODY + 512 * 1024, "{expected}: {peak}");
    }
    common::drop_test_db(pool).await;
}

async fn ann_agent(router: &axum::Router, pool: &sqlx::PgPool) -> Agent {
    let owner = add_user(pool, "agents", false, &[]).await;
    Agent::new(router, pool, owner).await
}
