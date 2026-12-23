//! How much memory a hostile connector can make the service hold. In a test
//! binary of its own, whose only test has the allocator to itself.

use std::alloc::{GlobalAlloc, Layout, System};
use std::future::Future;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Sink, SinkExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use triple_c_mux::{drive_service, Kind, MessageIo, MuxStream, Timing, MAX_MESSAGE, MAX_STREAMS};

mod common;

use common::{pipe, Raw, DATA};

const MIB: usize = 1 << 20;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

/// What glibc takes for an allocation: 8 bytes more, in steps of 16, and never
/// less than 32.
fn cost(layout: Layout) -> usize {
    (layout.size() + 8).next_multiple_of(16).max(32)
}

// SAFETY: it only passes everything on to the system's allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(cost(layout), Relaxed) + cost(layout);
        PEAK.fetch_max(held, Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD.fetch_sub(cost(layout), Relaxed);
        System.dealloc(pointer, layout);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// As many frames as a stream's window takes, and as small as is allowed: the
/// most memory for one stream.
async fn flood(raw: &mut Raw<impl Sink<Bytes, Error = io::Error> + Unpin>, id: u32) {
    let mut frames = Vec::new();
    for _ in 0..8192 {
        frames.extend_from_slice(&[0, DATA, 0, 0]);
        frames.extend_from_slice(&id.to_be_bytes());
        frames.extend_from_slice(&32_u32.to_be_bytes());
        frames.extend_from_slice(&[b'x'; 32]);
    }
    for message in frames.chunks(MAX_MESSAGE) {
        // Lost if the connection has ended.
        let _ = raw.0.send(Bytes::copy_from_slice(message)).await;
    }
}

/// Writes until the stream takes no more, which must not take long.
fn fill(stream: &mut MuxStream) {
    let mut cx = Context::from_waker(Waker::noop());
    while let Poll::Ready(Ok(())) = pin!(stream.write_all(&[0; 16_384])).poll(&mut cx) {}
}

#[tokio::test]
async fn a_hostile_connector_cannot_make_the_service_hold_more_than_it_says() {
    let (near, far) = pipe();
    let (opener, driver) = drive_service(MessageIo::new(near), Timing::default());
    let driver = tokio::spawn(driver);
    let (mut raw, mut from_service) = Raw(far).split();
    let before = HELD.load(Relaxed);

    let mut streams = Vec::new();
    for _ in 0..MAX_STREAMS {
        streams.push(opener.open(Kind::Agent).await.unwrap());
    }
    // Among them, or after them, is a ping, which gets no answer.
    let (mut ids, mut pinged) = (Vec::new(), false);
    while ids.len() < MAX_STREAMS || !pinged {
        let frame = common::read_frame(&mut from_service).await.unwrap();
        if frame.body == b"a" {
            ids.push(frame.id);
        }
        pinged |= frame.body == b"p";
    }
    for id in ids {
        flood(&mut raw, id).await;
    }
    // It has all arrived, and part of one is read.
    for stream in &mut streams {
        stream.read_u8().await.unwrap();
    }
    let received = HELD.load(Relaxed) - before;
    assert!(received > 35 * MIB, "{received}");

    // Now the peer reads nothing.
    for stream in &mut streams {
        fill(stream);
        tokio::task::yield_now().await;
        fill(stream);
    }
    // Streams that end while nothing can be sent, and others in their place,
    // whose IDs the peer can guess.
    let mut id = 2 * MAX_STREAMS as u32 + 1;
    while id < 1000 {
        streams.pop();
        let Ok(mut stream) = opener.open(Kind::Agent).await else {
            break;
        };
        fill(&mut stream);
        id += 2;
        flood(&mut raw, id).await;
        if stream.read_u8().await.is_err() {
            break;
        }
        streams.insert(0, stream);
    }
    assert!((200..1000).contains(&id), "{id}");
    let peak = PEAK.load(Relaxed) - before;
    assert!(peak < 89 * MIB, "{peak}");
    eprintln!(
        "received {} MiB, at most {} MiB",
        received / MIB,
        peak / MIB
    );

    timeout(Duration::from_secs(10), driver)
        .await
        .unwrap()
        .unwrap();
    drop(streams);
    let left = HELD.load(Relaxed) - before;
    assert!(left < MIB, "{left}");
}
