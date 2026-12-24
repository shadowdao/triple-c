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
use triple_c_web::routes::{router, SECRET_BODY};

mod common;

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
    let mut state = common::state(pool.clone());
    state.body_timeout = Duration::from_secs(1);
    let router = router(state);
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
    let cases = [
        (too_long.clone(), 1, false, StatusCode::REQUEST_TIMEOUT),
        (too_long, 1000, true, StatusCode::BAD_REQUEST),
        (largest, 1000, true, StatusCode::CREATED),
    ];
    for (body, size, ends, expected) in cases {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/secrets")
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

        let reply = send(&router, request).await;

        let peak = PEAK.load(Relaxed) - before;
        assert_eq!(reply.status, expected, "{}", reply.text());
        eprintln!("{expected}: {} KiB", peak / 1024);
        assert!(peak < BODY * SECRET_BODY, "{expected}: {peak}");
    }
    common::drop_test_db(pool).await;
}
