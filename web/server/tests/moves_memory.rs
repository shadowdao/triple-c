//! What the pieces of moves take while systems do not take them on. In a test binary of its
//! own with one test, which counts what is allocated: also the app's side and the systems',
//! which are in this process too.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use axum::http::StatusCode;
use triple_c_web::memory::{BODY, MOVE_PIECE, REQUEST, STREAM};

mod common;

use common::enrol::{add_system, enrol, with_credential};
use common::machine::{soon, Machine};
use common::mover::Mover;
use common::moves::App;
use common::terminals::Setup;
use common::{add_user, Client};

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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pieces_take_no_more_than_was_counted_for_them() {
    of_four_copies(1).await;
    of_four_copies(2).await;
}

/// Each of them with so many pieces at once.
async fn of_four_copies(at_once: usize) {
    let setup = Setup::empty(|state| state.copies_files = at_once > 1).await;
    let bundle: Vec<u8> = (0..3 * MOVE_PIECE).map(|n| (n % 251) as u8).collect();
    let mut all = Vec::new();
    for name in ["bob", "eve", "joe", "kim", "lee", "max"] {
        let user = add_user(&setup.pool, name, false, &[]).await;
        let system = add_system(&setup.pool, user, name).await;
        let (credential, ..) = enrol(&setup.pool, system).await;
        let mover = Mover::new();
        let authorization = with_credential(&credential);
        let machine = Machine::connect(setup.address, &authorization, mover.agent()).await;
        soon(async {
            while setup.state.hub.agent(system).is_err() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        let client = Client::signed_in(&setup.router, &setup.pool, user).await;
        let app = App::started(&setup.router, &client, system).await;
        let plan = serde_json::json!({
            "format": 1, "project": "a", "files": 1000, "bytes": 1 << 30, "memory": "beside",
        });
        let reply = app
            .send_json(axum::http::Method::PUT, "/api/move/plan", plan)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let reply = app.announce(1, &bundle).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        all.push((app, mover, machine));
    }

    let before = HELD.load(Relaxed);
    PEAK.store(before, Relaxed);
    let mut held = Vec::new();
    for (app, mover, _) in &all[..4] {
        for at in 0..at_once {
            let (is_there, go_on) = mover.hold_piece();
            let (app, bundle) = (app.clone(), bundle.clone());
            let piece = tokio::spawn(async move {
                let start = at * MOVE_PIECE;
                let piece = &bundle[start..start + MOVE_PIECE];
                let reply = match at {
                    0 => app.piece(1, &bundle, start, piece).await,
                    _ => app.ahead(1, &bundle, start, piece).await,
                };
                reply.status
            });
            soon(is_there).await.unwrap();
            held.push((piece, go_on));
        }
    }
    // Whoever comes on top of that is refused, however often, and leaves nothing.
    for _ in 0..30 {
        let more = all.iter().map(|(app, ..)| {
            let (app, bundle) = (app.clone(), &bundle);
            async move { app.piece(1, bundle, 0, &bundle[..MOVE_PIECE]).await.status }
        });
        for status in futures_util::future::join_all(more).await {
            // Two bodies are all that one copy has room for, so a third does not get as far.
            let is_refused = status == StatusCode::SERVICE_UNAVAILABLE
                || at_once == 2 && status == StatusCode::TOO_MANY_REQUESTS;
            assert!(is_refused, "{status}");
        }
    }
    let took = PEAK.load(Relaxed) - before;
    // The bundle of each app is the test's own, as is what the systems got.
    let of_test = 4 * at_once * bundle.len();
    // The six that are refused at a time are in the room for bodies too.
    let counted = 4 * at_once * (BODY * MOVE_PIECE + STREAM + REQUEST) + 6 * BODY * MOVE_PIECE;
    let most = (counted + of_test) >> 10;
    println!("{at_once} at once: {} KiB of {most} KiB", took >> 10);
    assert!(took <= counted + of_test, "{took}");
    for (piece, go_on) in held {
        go_on.send(()).unwrap();
        assert_eq!(piece.await.unwrap(), StatusCode::OK);
    }
    setup.finish().await;
}
