//! A small service that keeps to the rules of the real one, as far as the app
//! sees them. The real one is in `whole.rs`.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use super::{sha256, unpacked, Packed, MOVE};

pub const CODE: &str = "tcwc_made-up-code-made-up-code-made-up-code-made";
pub const PASS: &str = "tcwp_made-up-pass-made-up-pass-made-up-pass-made";

/// An answer instead of the usual one.
pub struct Instead {
    /// The beginning of `METHOD /path`.
    pub at: &'static str,
    pub times: u32,
    pub status: u16,
    pub body: String,
    pub headers: Vec<(&'static str, String)>,
    /// It does what it was asked for, and only the answer is lost.
    pub is_done: bool,
}

#[derive(Default)]
pub struct Inner {
    pub is_used: bool,
    pub is_over: bool,
    pub plan: Option<Value>,
    /// Of each unpacked bundle.
    pub files: Vec<Vec<Packed>>,
    current: Option<(u32, String, u64, Vec<u8>)>,
    pub failure: Option<Value>,
    pub is_placing: bool,
    pub is_placed: bool,
    pub is_finished: bool,
    pub is_cancelled: bool,
    pub items: Vec<Value>,
    pub room: Value,
    pub system: Value,
    pub requests: Vec<String>,
    pub credentials: Vec<String>,
    pub instead: Vec<Instead>,
    /// How many bytes of pieces came.
    pub bytes: usize,
    pub most_piece: Option<usize>,
    /// The size of each, and when it came.
    pub pieces: Vec<(usize, std::time::Instant)>,
    /// How fast it lets the app go, and for how many pieces somebody types. An older one
    /// says neither.
    pub says: Option<(u64, usize)>,
    /// So long takes each piece of more than 32 KiB.
    pub takes: Duration,
    /// The answer to this is held back for so long; it is done at once.
    pub hold: Option<(&'static str, Duration)>,
    /// It names another number of files each time.
    pub circle: u64,
    /// Its list has only empty pages, and always another one.
    pub is_endless: bool,
}

#[derive(Clone)]
pub struct Service {
    pub address: String,
    inner: Arc<Mutex<Inner>>,
}

fn answer(status: u16, body: Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap();
    (status, axum::Json(body)).into_response()
}

fn no(status: u16, code: &str) -> Response {
    answer(
        status,
        json!({"error": "A text of the service.", "code": code}),
    )
}

impl Service {
    pub async fn start() -> Service {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let inner = Inner {
            room: json!({"free": 40_000_000_000u64, "conversations": 3, "memory": true, "formats": [1]}),
            system: json!({"id": MOVE, "name": "garden"}),
            items: vec![
                json!({"kind": "conversation", "name": "one", "status": "placed", "files": 1, "bytes": 1}),
            ],
            ..Inner::default()
        };
        let service = Service {
            address,
            inner: Arc::new(Mutex::new(inner)),
        };
        let app = axum::Router::new()
            .fallback(handle)
            .with_state(service.clone());
        tokio::spawn(async { axum::serve(listener, app).await });
        service
    }

    pub fn line(&self) -> String {
        format!("{}move#{CODE}", self.address)
    }

    pub fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    pub fn instead(&self, at: &'static str, times: u32, status: u16, body: Value) {
        self.inner().instead.push(Instead {
            at,
            times,
            status,
            body: body.to_string(),
            headers: Vec::new(),
            is_done: false,
        });
    }

    pub fn count(&self, at: &str) -> usize {
        let inner = self.inner();
        let there = inner.requests.iter().filter(|one| one.starts_with(at));
        there.count()
    }

    pub async fn until(&self, at: &str) {
        for _ in 0..1000 {
            if self.count(at) > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("nobody asked for {at}");
    }
}

impl Inner {
    fn shown(&self) -> Response {
        let bundle = self.current.as_ref().map(|(number, sha256, size, data)| {
            json!({"number": number, "size": size, "sha256": sha256, "received": data.len()})
        });
        let placed = self
            .is_placed
            .then(|| json!({"files": 5, "bytes": 700, "counts": {"conversation": {"placed": 2}}}));
        answer(
            200,
            json!({
                "id": MOVE, "system": self.system, "account": "ann", "until": "2026-12-30T00:00:00Z",
                "files": self.plan.as_ref().map(|plan| &plan["files"]),
                "bytes": self.plan.as_ref().map(|plan| &plan["bytes"]),
                "unpacked": self.files.len(), "bundle": bundle, "work": null, "failure": self.failure,
                "is_placing": self.is_placing, "placed": placed, "back": null, "trouble": null,
            }),
        )
    }

    fn handle(&mut self, method: &str, path: &str, query: &str, body: &[u8]) -> Response {
        let parts: Vec<&str> = path.split('/').skip(1).collect();
        match (method, &parts[..]) {
            ("GET", [""]) if self.circle > 0 => {
                self.circle += 1;
                answer(200, json!({"files": self.circle, "unpacked": 0}))
            }
            ("GET", [""]) => self.shown(),
            ("GET", ["items"]) if self.is_endless => {
                let from: u64 = query.strip_prefix("from=").unwrap().parse().unwrap();
                answer(200, json!({"items": [], "next": from + 1}))
            }
            ("GET", ["system"]) => answer(200, self.room.clone()),
            ("PUT", ["plan"]) => {
                self.plan = Some(serde_json::from_slice(body).unwrap());
                self.shown()
            }
            ("GET", ["items"]) => {
                let from: usize = query.strip_prefix("from=").unwrap().parse().unwrap();
                let next = (from + 1 < self.items.len()).then_some(from + 1);
                answer(200, json!({"items": [self.items[from]], "next": next}))
            }
            ("DELETE", [""]) if self.is_placing => no(409, "placing"),
            ("DELETE", [""]) => {
                (self.is_cancelled, self.is_over) = (true, true);
                StatusCode::NO_CONTENT.into_response()
            }
            ("POST", ["finish"]) => {
                assert!(self.is_placed);
                (self.is_finished, self.is_over) = (true, true);
                StatusCode::NO_CONTENT.into_response()
            }
            ("POST", ["place"]) => {
                let asked: Value = serde_json::from_slice(body).unwrap();
                assert_eq!(asked["bundles"], self.files.len());
                (self.is_placing, self.is_placed) = (true, true);
                self.shown()
            }
            _ if self.plan.is_none() => no(409, "begin_again"),
            ("POST", ["bundles", number]) => {
                let number: u32 = number.parse().unwrap();
                if number as usize != self.files.len() + 1 {
                    return no(409, "wrong_bundle");
                }
                let about: Value = serde_json::from_slice(body).unwrap();
                let sha256 = about["sha256"].as_str().unwrap().to_string();
                let is_same = |there: &(u32, String, u64, Vec<u8>)| there.1 == sha256;
                if !self.current.as_ref().is_some_and(is_same) {
                    let size = about["size"].as_u64().unwrap();
                    self.current = Some((number, sha256, size, Vec::new()));
                }
                let there = self.current.as_ref().unwrap().3.len();
                answer(200, json!({"received": there}))
            }
            ("PUT", ["bundles", _, offset]) => {
                if self.most_piece.is_some_and(|most| body.len() > most) {
                    return (StatusCode::PAYLOAD_TOO_LARGE, "<html>no</html>").into_response();
                }
                let (_, sum, size, data) = self.current.as_mut().unwrap();
                assert_eq!(query, format!("bundle={sum}&sha256={}", sha256(body)));
                if offset.parse::<usize>().unwrap() != data.len() {
                    let there = data.len();
                    return answer(409, json!({"code": "wrong_offset", "received": there}));
                }
                data.extend_from_slice(body);
                self.bytes += body.len();
                self.pieces.push((body.len(), std::time::Instant::now()));
                assert!(data.len() as u64 <= *size);
                let mut there = json!({"received": data.len()});
                if let Some((pace, typed)) = self.says {
                    there["pace"] = pace.into();
                    there["typing"] = (self.pieces.len() < typed).into();
                }
                answer(200, there)
            }
            ("POST", ["bundles", _, "unpack"]) => {
                let Some((number, sum, size, data)) = self.current.take() else {
                    return no(409, "wrong_bundle");
                };
                assert_eq!((data.len() as u64, sha256(&data)), (size, sum));
                self.files.push(unpacked(&data, number));
                self.failure = None;
                self.shown()
            }
            _ => no(404, "not_found"),
        }
    }
}

async fn handle(
    service: State<Service>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let what = format!("{method} {}", uri.path());
    let hold = service.inner().hold;
    let takes = match method == Method::PUT && body.len() > 32 << 10 {
        true => service.inner().takes,
        false => Duration::ZERO,
    };
    let answer = handled(service, method, uri, headers, body).await;
    match hold {
        Some((at, long)) if at == what => tokio::time::sleep(long).await,
        _ => tokio::time::sleep(takes).await,
    }
    answer
}

async fn handled(
    State(service): State<Service>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut inner = service.inner();
    let path = uri.path().strip_prefix("/api/move").unwrap().to_string();
    let path = if path.is_empty() {
        "/".to_string()
    } else {
        path
    };
    let what = format!("{method} {path}");
    inner.requests.push(what.clone());
    let credential = headers["authorization"].to_str().unwrap().to_string();
    inner.credentials.push(credential.clone());
    assert!(!headers.contains_key("cookie") && !headers.contains_key("origin"));

    let usual = |inner: &mut Inner| {
        if what == "POST /" {
            assert!(body.is_empty());
            if credential != format!("Bearer {CODE}") || std::mem::replace(&mut inner.is_used, true)
            {
                return no(401, "copy_pass_ended");
            }
            let system = inner.system.clone();
            return answer(
                201,
                json!({"pass": PASS, "id": MOVE, "system": system, "account": "ann", "until": "2026-12-30T00:00:00Z"}),
            );
        }
        if credential != format!("Bearer {PASS}") || inner.is_over {
            return no(401, "copy_pass_ended");
        }
        inner.handle(method.as_str(), &path, uri.query().unwrap_or(""), &body)
    };
    let matching = |one: &mut Instead| one.times > 0 && what.starts_with(one.at);
    let Some(at) = inner.instead.iter_mut().position(matching) else {
        return usual(&mut inner);
    };
    if inner.instead[at].is_done {
        usual(&mut inner);
    }
    let instead = &mut inner.instead[at];
    instead.times -= 1;
    let mut answer = Response::builder().status(instead.status);
    for (name, value) in &instead.headers {
        answer = answer.header(*name, value);
    }
    answer.body(instead.body.clone().into()).unwrap()
}
