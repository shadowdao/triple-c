//! What recordings take in the service while the container reads nothing of them. In a test
//! binary of its own with one test, which counts what is allocated.

use std::alloc::{GlobalAlloc, Layout, System};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, StatusCode};
use http_body::{Frame, SizeHint};
use tokio::time::Instant;
use triple_c_web::dictation::MOST_BYTES;
use triple_c_web::memory::{DICTATION, MOST_DICTATIONS};
use triple_c_web::routes::router;

mod common;

use common::machine::soon;
use common::stt::Stt;
use common::{add_user, send, Client};

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// How much was taken of all bodies.
static TAKEN: AtomicUsize = AtomicUsize::new(0);

/// More than a connection gives at once, or nobody would see that it is passed on in smaller
/// pieces. It is not counted: it would be the connection's.
const FRAME: usize = 400 * 1024;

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

/// A recording of which each piece has memory of its own, as those of a connection do.
struct Sound(u64);

impl http_body::Body for Sound {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let size = self.0.min(FRAME as u64) as usize;
        self.0 -= size as u64;
        TAKEN.fetch_add(size, Relaxed);
        Poll::Ready((size > 0).then(|| Ok(Frame::data(vec![0; size].into()))))
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.0)
    }
}

#[tokio::test]
async fn recordings_take_no_more_than_was_counted_for_them() {
    let pool = common::test_db().await;
    let stt = Stt::start().await;
    stt.reads(false);
    let state = common::state_with(pool.clone(), &[("TCW_DICTATION_URL", &stt.url)]);
    sqlx::query("UPDATE voice_rules SET dictation = true")
        .execute(&pool)
        .await
        .unwrap();
    let router = router(state);
    let mut people = Vec::new();
    for n in 0..MOST_DICTATIONS {
        let user = add_user(&pool, &format!("user{n}"), false, &[]).await;
        people.push(Client::signed_in(&router, &pool, user).await);
    }
    // Whatever is set up only once.
    for person in &people {
        assert_eq!(person.get("/api/me/voice").await.status, StatusCode::OK);
    }
    let before = HELD.load(Relaxed);
    PEAK.store(before, Relaxed);

    let mut under_way = Vec::new();
    for person in &people {
        let request = person.request(Method::POST, "/api/voice/transcriptions");
        let request = request.body(Body::new(Sound(MOST_BYTES))).unwrap();
        let router = router.clone();
        under_way.push(tokio::spawn(async move { send(&router, request).await }));
    }
    // Until no more is taken for two seconds.
    let mut last = (0, Instant::now());
    soon(async {
        while last.0 == 0 || last.1.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let now = TAKEN.load(Relaxed);
            if now != last.0 {
                last = (now, Instant::now());
            }
        }
    })
    .await;
    let peak = PEAK.load(Relaxed) - before;
    eprintln!(
        "{} KiB, of {} KiB that were taken",
        peak / 1024,
        last.0 / 1024
    );
    assert_eq!(stt.begun(), MOST_DICTATIONS);
    // What the kernel holds beside that is counted as memory of its sockets.
    assert!(peak < MOST_DICTATIONS * (DICTATION + FRAME), "{peak}");

    stt.reads(true);
    for one in under_way {
        assert_eq!(soon(one).await.unwrap().status, StatusCode::OK);
    }
    assert_eq!(stt.heard().len(), MOST_DICTATIONS);
    common::drop_test_db(pool).await;
}
