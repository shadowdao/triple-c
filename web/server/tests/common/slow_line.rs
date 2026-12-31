//! Lines that are far or narrow, and what goes over them while somebody types or calls: for the
//! tests that measure with a real agent.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::mpsc;
use tokio::time::{sleep, sleep_until, Instant};
use tokio_tungstenite::client_async_with_config;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use triple_c_web::agent::{Attached, Output};
use triple_c_web::systems::SystemId;

use super::machine::Socket;
use super::Client;

/// What waits at the beginning of a line, as in a router.
const ROOM: f64 = 256.0 * 1024.0;

/// A line that all connections through it share, each direction by itself.
#[derive(Clone)]
pub struct Line {
    delay: Duration,
    /// Bytes in a second.
    rate: f64,
    is_free: [Arc<Mutex<Instant>>; 2],
}

impl Line {
    pub fn new(there_and_back: u64, mbit: f64) -> Line {
        let now = Arc::new(Mutex::new(Instant::now()));
        Line {
            delay: Duration::from_millis(there_and_back / 2),
            rate: mbit * 1e6 / 8.0,
            is_free: [now, Arc::new(Mutex::new(Instant::now()))],
        }
    }

    /// Another address for `to`, at the other end of the line.
    pub async fn to(&self, to: SocketAddr) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let line = self.clone();
        tokio::spawn(async move {
            while let Ok((near, _)) = listener.accept().await {
                let far = TcpStream::connect(to).await.unwrap();
                near.set_nodelay(true).unwrap();
                far.set_nodelay(true).unwrap();
                let (near, far) = (near.into_split(), far.into_split());
                line.carry(near.0, far.1, 0);
                line.carry(far.0, near.1, 1);
            }
        });
        address
    }

    fn carry(&self, mut from: OwnedReadHalf, mut to: OwnedWriteHalf, direction: usize) {
        let (line, is_free) = (self.clone(), self.is_free[direction].clone());
        let (enter, mut leave) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
        tokio::spawn(async move {
            let mut piece = vec![0; 16 * 1024];
            while let Ok(size @ 1..) = from.read(&mut piece).await {
                let arrives = loop {
                    let wait = {
                        let mut free = is_free.lock().unwrap();
                        let now = Instant::now();
                        let queue = free.saturating_duration_since(now);
                        let most = Duration::from_secs_f64(ROOM / line.rate);
                        if queue <= most {
                            let takes = Duration::from_secs_f64(size as f64 / line.rate);
                            *free = (*free).max(now) + takes;
                            break *free + line.delay;
                        }
                        now + (queue - most)
                    };
                    sleep_until(wait).await;
                };
                if enter.send((arrives, piece[..size].to_vec())).is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            while let Some((at, piece)) = leave.recv().await {
                sleep_until(at).await;
                if to.write_all(&piece).await.is_err() {
                    return;
                }
            }
        });
    }
}

/// The connector's own connection: its buffers decide what waits before a line.
pub async fn dial(service: SocketAddr, authorization: &str) -> Socket {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_send_buffer_size(256 * 1024).unwrap();
    let stream = socket.connect(service).await.unwrap();
    stream.set_nodelay(true).unwrap();
    let mut request = format!("ws://{service}/connect")
        .into_client_request()
        .unwrap();
    let authorization = authorization.parse().unwrap();
    request.headers_mut().insert("authorization", authorization);
    let config = WebSocketConfig::default()
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(3 * 64 * 1024);
    client_async_with_config(request, stream, Some(config))
        .await
        .unwrap()
        .0
}

/// Somebody at a terminal: a key goes to the service, on to the system, and back.
pub struct Typist {
    pub near: TcpStream,
    pub terminal: Attached,
}

impl Typist {
    /// How long one key takes to show, in milliseconds.
    pub async fn types(&mut self) -> f64 {
        let begin = Instant::now();
        // As long as a key and what a terminal shows for it.
        self.near.write_all(&[b'x'; 64]).await.unwrap();
        self.near.read_exact(&mut [0; 64]).await.unwrap();
        self.terminal.input.send("x".into()).await.unwrap();
        loop {
            match self.terminal.output.next().await.unwrap() {
                Output::Data(shown) if shown.contains(&b'x') => break,
                Output::Data(_) => {}
                Output::Ended(code) => panic!("the terminal ended with {code}"),
            }
        }
        begin.elapsed().as_secs_f64() * 1000.0
    }

    /// Types on, and says how long each key took, the shortest first.
    pub async fn types_for(&mut self, time: Duration) -> Vec<f64> {
        let (begin, mut took) = (Instant::now(), Vec::new());
        while begin.elapsed() < time {
            took.push(self.types().await);
            sleep(Duration::from_millis(
                40 + u64::from(rand::random::<u8>() / 2),
            ))
            .await;
        }
        took.sort_by(f64::total_cmp);
        took
    }
}

pub fn at(keys: &[f64], part: f64) -> f64 {
    keys[((keys.len() - 1) as f64 * part).ceil() as usize]
}

pub async fn echo() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            stream.set_nodelay(true).unwrap();
            tokio::spawn(async move {
                let (mut from, mut to) = stream.split();
                let _ = tokio::io::copy(&mut from, &mut to).await;
            });
        }
    });
    address
}

pub async fn download(
    ann: &Client,
    system: SystemId,
    file: &str,
    through: SocketAddr,
) -> TcpStream {
    let path = format!("/api/systems/{}/files/download", system.0);
    let reply = ann
        .send(Method::POST, &path, Some(json!({ "path": file })))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let url = reply.json()["url"].as_str().unwrap().to_owned();
    let request = ann.request(Method::GET, &url).body(()).unwrap();
    let mut head = format!("GET {url} HTTP/1.1\r\n");
    for (name, value) in request.headers() {
        head += &format!("{name}: {}\r\n", value.to_str().unwrap());
    }
    if !request.headers().contains_key("host") {
        head += "Host: localhost\r\n";
    }
    let mut stream = TcpStream::connect(through).await.unwrap();
    stream
        .write_all(format!("{head}\r\n").as_bytes())
        .await
        .unwrap();
    stream
}

/// Uploads as a page does, and counts what has come: in pieces of `most` KiB, and of `typing`
/// while somebody types. More than 512 only while the line is quick enough for them.
pub async fn upload(
    ann: Client,
    (system, folder): (SystemId, String),
    through: SocketAddr,
    [most, typing]: [u64; 2],
    come: Arc<AtomicU64>,
) {
    let mut stream = TcpStream::connect(through).await.unwrap();
    stream.set_nodelay(true).unwrap();
    let about = json!({
        "folder": folder, "name": "up", "source": "up", "size": 4u64 << 30, "changed": 1
    });
    let path = format!("/api/systems/{}/files/uploads", system.0);
    let request = ann.request(Method::PUT, &path).body(()).unwrap();
    let mut headers = String::new();
    for (name, value) in request.headers() {
        headers += &format!("{name}: {}\r\n", value.to_str().unwrap());
    }
    let (mut from, mut sum, mut is_typing) = (0, [0; 32], false);
    let mut is_quick = false;
    loop {
        let most = if is_quick { most } else { most.min(512) };
        let size = 1024 * if is_typing { typing } else { most };
        let hex = |sum: &[u8]| sum.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let before = hex(&sum);
        let piece = vec![0; size as usize];
        for block in piece.chunks(32 << 10) {
            sum = Sha256::digest([&sum, block].concat()).into();
        }
        let head = json!({ "upload": about, "from": from, "before": before, "after": hex(&sum) });
        let body = [format!("{head}\n").as_bytes(), &piece].concat();
        let head = format!(
            "PUT {path} HTTP/1.1\r\nhost: localhost\r\ncontent-length: {}\r\n{headers}\r\n",
            body.len()
        );
        let begin = Instant::now();
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
        let mut said = Vec::new();
        while !said.ends_with(b"\r\n\r\n") {
            said.push(stream.read_u8().await.unwrap());
        }
        let said = String::from_utf8(said).unwrap().to_lowercase();
        let length = said.split("content-length: ").nth(1).unwrap();
        let length = length.split("\r\n").next().unwrap().parse().unwrap();
        let mut answer = vec![0; length];
        stream.read_exact(&mut answer).await.unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&answer).unwrap();
        let most = if is_quick { 500 } else { 250 };
        is_quick = begin.elapsed() < Duration::from_millis(most) && (is_quick || size == 512 << 10);
        from += size;
        assert_eq!(answer["received"], from, "{answer}");
        is_typing = answer["typing"].as_bool().unwrap();
        come.fetch_add(size, Ordering::Relaxed);
    }
}
