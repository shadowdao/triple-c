//! How much memory the service holds for downloads, if as many run as there can be and no browser
//! takes anything, and for uploads, if no system does. In a test binary of its own with one test, which counts what is allocated by
//! the service, and not what the browsers and the systems beside it take.
//!
//! Run it with a limit on its memory: `prlimit --data=6442450944`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::time::{sleep, Instant};
use triple_c_web::files::{MOST_DOWNLOADS, MOST_DOWNLOADS_PER_USER, MOST_PIECE, MOST_UPLOADS};
use triple_c_web::memory::{BODY, REQUEST, STREAM};
use triple_c_web::routes::UPLOAD_BODY;

mod common;

use common::add_user;
use common::enrol::{add_system, enrol, with_credential};
use common::files::Tree;
use common::machine::{forever, soon, until, Machine};
use common::terminals::Setup;
use common::uploads::Upload;

const KIB: usize = 1 << 10;

static HELD: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    /// Whether this thread is no part of the service.
    static IS_OTHER: Cell<bool> = const { Cell::new(false) };
}

/// Notes before each allocation what it counts, so that it is taken off by whichever thread
/// frees it.
struct Counting;

/// As in `tests/memory.rs`: what glibc takes.
fn cost(layout: Layout) -> usize {
    (layout.size() + 8).next_multiple_of(16).max(32)
}

fn with_note(layout: Layout) -> (Layout, usize) {
    let before = layout.align().max(16);
    let whole = Layout::from_size_align(layout.size() + before, before);
    (whole.expect("it is a little larger"), before)
}

// SAFETY: what is returned is within an allocation of the system's that is larger by the
// note before it, which is a multiple of the alignment and has room for a `usize`.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let counts = match IS_OTHER.try_with(Cell::get) {
            Ok(true) => 0,
            _ => cost(layout),
        };
        let (whole, before) = with_note(layout);
        let pointer = System.alloc(whole);
        if pointer.is_null() {
            return pointer;
        }
        pointer.cast::<usize>().write(counts);
        HELD.fetch_add(counts, Relaxed);
        pointer.add(before)
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let (whole, before) = with_note(layout);
        let pointer = pointer.sub(before);
        HELD.fetch_sub(pointer.cast::<usize>().read(), Relaxed);
        System.dealloc(pointer, whole);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A runtime for what is not the service.
fn elsewhere() -> Handle {
    let (sender, handle) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        IS_OTHER.set(true);
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_all().build().unwrap();
        sender.send(runtime.handle().clone()).unwrap();
        runtime.block_on(forever(()))
    });
    handle.recv().unwrap()
}

/// Waits until no more comes, and says how much there is.
async fn settled() -> usize {
    soon(async {
        let (mut last, mut since) = (0, Instant::now());
        while since.elapsed() < Duration::from_secs(2) {
            sleep(Duration::from_millis(20)).await;
            let held = HELD.load(Relaxed);
            if held.abs_diff(last) > 64 * KIB {
                (last, since) = (held, Instant::now());
            }
        }
        HELD.load(Relaxed)
    })
    .await
}

/// The same once there is more than `least`. A busy machine may send nothing for longer than
/// [`settled`] waits, and not all would have come.
async fn settled_above(least: usize) -> usize {
    until(|| HELD.load(Relaxed) > least).await;
    settled().await
}

#[tokio::test]
async fn downloads_and_uploads_hold_no_more_than_is_counted_for_them() {
    let other = elsewhere();
    let setup = Setup::empty(|_| {}).await;
    let tree = Tree::new();
    let file = tree.path("workspace/large");
    let made = std::fs::File::create(&file).unwrap();
    made.set_len(1 << 30).unwrap();
    let (mut machines, mut requests) = (Vec::new(), Vec::new());
    let mut uploads = Vec::new();
    for number in 0..MOST_DOWNLOADS / MOST_DOWNLOADS_PER_USER {
        let name = format!("user{number}");
        let user = add_user(&setup.pool, &name, false, &[]).await;
        let system = add_system(&setup.pool, user, "box").await;
        let (credential, ..) = enrol(&setup.pool, system).await;
        let (to, agent, address) = (with_credential(&credential), tree.agent(), setup.address);
        let machine = other.spawn(async move { Machine::connect(address, &to, agent).await });
        machines.push(machine.await.unwrap());
        let client = setup.client(user).await;
        for _ in 0..MOST_DOWNLOADS_PER_USER {
            let path = format!("/api/systems/{}/files/download", system.0);
            let body = Some(json!({ "path": file.to_str().unwrap() }));
            let reply = client.send(Method::POST, &path, body).await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
            let url = reply.json()["url"].as_str().unwrap().to_owned();
            let request = client.request(Method::GET, &url).body(()).unwrap();
            let mut head = format!("GET {url} HTTP/1.1\r\nhost: localhost\r\n");
            for (name, value) in request.headers() {
                head += &format!("{name}: {}\r\n", value.to_str().unwrap());
            }
            requests.push(head + "\r\n");
        }
        let upload = Upload {
            system: system.0,
            folder: tree.path("workspace").to_str().unwrap().into(),
            name: "new".into(),
            content: vec![0; MOST_PIECE],
        };
        let request = client
            .request(Method::PUT, &upload.path())
            .body(())
            .unwrap();
        let body = upload.body(0, MOST_PIECE, None);
        let mut head = format!("PUT {} HTTP/1.1\r\nhost: localhost\r\n", upload.path());
        for (name, value) in request.headers() {
            head += &format!("{name}: {}\r\n", value.to_str().unwrap());
        }
        head += &format!("content-length: {}\r\n\r\n", body.len());
        uploads.push([head.into_bytes(), body].concat());
    }
    let before = settled().await;
    let mut browsers = Vec::new();
    for request in requests {
        let address = setup.address;
        let browser = other.spawn(async move {
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut begin = [0; 12];
            stream.read_exact(&mut begin).await.unwrap();
            assert_eq!(&begin, b"HTTP/1.1 200");
            stream
        });
        browsers.push(browser.await.unwrap());
    }
    until(|| tree.knobs().sending == MOST_DOWNLOADS).await;
    // Something of the file waits in the service, or nothing was measured.
    let held = settled_above(before + MOST_DOWNLOADS * 64 * KIB).await;
    let each = held.saturating_sub(before) / MOST_DOWNLOADS;
    println!(
        "{} KiB of {} for each",
        each / KIB,
        (STREAM + REQUEST) / KIB
    );
    assert!((64 * KIB..STREAM + REQUEST).contains(&each), "{each}");
    drop(browsers);
    until(|| tree.knobs().sending == 0).await;

    tree.knobs().is_deaf = true;
    let before = settled().await;
    let (mut browsers, count) = (Vec::new(), uploads.len());
    assert_eq!(count, MOST_UPLOADS);
    for request in uploads {
        let address = setup.address;
        let browser = other.spawn(async move {
            let mut stream = TcpStream::connect(address).await.unwrap();
            stream.write_all(&request).await.unwrap();
            stream
        });
        browsers.push(browser.await.unwrap());
    }
    until(|| tree.knobs().sending == MOST_UPLOADS).await;
    let held = settled_above(before + MOST_UPLOADS * 64 * KIB).await;
    let each = held.saturating_sub(before) / MOST_UPLOADS;
    let counted = STREAM + REQUEST + BODY * UPLOAD_BODY;
    println!("{} KiB of {} for each upload", each / KIB, counted / KIB);
    assert!((64 * KIB..counted).contains(&each), "{each}");
    drop((browsers, machines));
    setup.finish().await;
}
