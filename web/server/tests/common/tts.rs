//! The container that reads aloud inside the test process, as `tts-container/server.py` is
//! one. It takes only what that takes, and says so when it is asked what it was sent.

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use triple_c_web::voice::own::Own;
use url::Url;
use zeroize::Zeroizing;

use super::elevenlabs::silence;

/// What it asks for, if it asks for a secret.
pub const TOKEN: &str = "not-a-real-secret-of-tts";

/// What it was asked to speak.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spoken {
    pub text: String,
    pub voice: String,
}

struct Inside {
    spoken: Mutex<Vec<Spoken>>,
    lists: Mutex<usize>,
    /// Those that are being worked on, and those that left meanwhile.
    working: Mutex<(usize, usize)>,
    token: Mutex<Option<&'static str>>,
    /// What it answers to a text instead.
    refuses: Mutex<Option<u16>>,
    health: Mutex<Option<Value>>,
    voices: Mutex<Value>,
    answers: watch::Sender<bool>,
}

pub struct Tts {
    pub url: String,
    inside: Arc<Inside>,
    server: JoinHandle<()>,
}

impl Drop for Tts {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Tts {
    pub async fn start() -> Tts {
        let voice = |id: &str, name: &str, language: &str| json!({ "id": id, "name": name, "language": language });
        let voices = json!({ "voices": [
            voice("af_alloy", "Alloy", "en-US"),
            voice("am_fenrir", "Fenrir", "en-US"),
            voice("ef_dora", "Dora", "es-ES"),
        ] });
        let inside = Arc::new(Inside {
            spoken: Mutex::default(),
            lists: Mutex::default(),
            working: Mutex::default(),
            token: Mutex::default(),
            refuses: Mutex::default(),
            health: Mutex::default(),
            voices: Mutex::new(voices),
            answers: watch::Sender::new(true),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route("/health", get(health))
            .route("/voices", get(list))
            .route("/speech", post(speech))
            .with_state(inside.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Tts {
            url,
            inside,
            server,
        }
    }

    /// The way to it for a service that has this secret.
    pub fn own(&self, token: Option<&str>) -> Own {
        let token = token.map(|token| Zeroizing::new(token.to_owned()));
        Own::new(&Url::parse(&self.url).unwrap(), token.as_ref(), None).unwrap()
    }

    pub fn spoken(&self) -> Vec<Spoken> {
        self.inside.spoken.lock().unwrap().clone()
    }

    pub fn lists(&self) -> usize {
        *self.inside.lists.lock().unwrap()
    }

    pub fn working(&self) -> usize {
        self.inside.working.lock().unwrap().0
    }

    pub fn left(&self) -> usize {
        self.inside.working.lock().unwrap().1
    }

    pub fn asks_for(&self, token: Option<&'static str>) {
        *self.inside.token.lock().unwrap() = token;
    }

    pub fn refuses(&self, status: Option<u16>) {
        *self.inside.refuses.lock().unwrap() = status;
    }

    pub fn says_of_itself(&self, health: Value) {
        *self.inside.health.lock().unwrap() = Some(health);
    }

    pub fn has_voices(&self, voices: Value) {
        *self.inside.voices.lock().unwrap() = voices;
    }

    pub fn answers(&self, does: bool) {
        self.inside.answers.send_replace(does);
    }
}

impl Inside {
    /// `None` if it asks for no secret.
    fn is_let_in(&self, headers: &HeaderMap) -> Option<bool> {
        let given = headers.get(header::AUTHORIZATION);
        let given = given.map(|given| given.to_str().unwrap());
        let token = *self.token.lock().unwrap();
        token.map(|token| given == Some(&format!("Bearer {token}")))
    }
}

async fn health(State(inside): State<Arc<Inside>>, headers: HeaderMap) -> Json<Value> {
    if let Some(health) = &*inside.health.lock().unwrap() {
        return Json(health.clone());
    }
    let token = match inside.is_let_in(&headers) {
        None => "none",
        Some(true) => "good",
        Some(false) => "wrong",
    };
    Json(
        json!({ "status": "ok", "model": "kokoro", "api": 1, "token": token,
                 "at_once": 1, "threads": 2 }),
    )
}

async fn list(State(inside): State<Arc<Inside>>, headers: HeaderMap) -> Response {
    if inside.is_let_in(&headers) == Some(false) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    *inside.lists.lock().unwrap() += 1;
    Json(inside.voices.lock().unwrap().clone()).into_response()
}

/// Notes when it is dropped before its end.
struct Works(Arc<Inside>, bool);

impl Drop for Works {
    fn drop(&mut self) {
        let mut working = self.0.working.lock().unwrap();
        working.0 -= 1;
        working.1 += usize::from(!self.1);
    }
}

async fn speech(
    State(inside): State<Arc<Inside>>,
    headers: HeaderMap,
    Json(spoken): Json<Spoken>,
) -> Response {
    if inside.is_let_in(&headers) == Some(false) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let quoted = format!("I cannot say this: {}", spoken.text);
    inside.spoken.lock().unwrap().push(spoken);
    inside.working.lock().unwrap().0 += 1;
    let mut works = Works(inside.clone(), false);
    let mut answers = inside.answers.subscribe();
    answers.wait_for(|does| *does).await.unwrap();
    works.1 = true;
    if let Some(status) = *inside.refuses.lock().unwrap() {
        return (StatusCode::from_u16(status).unwrap(), quoted).into_response();
    }
    (
        [(header::CONTENT_TYPE, "audio/mpeg")],
        Body::from(silence()),
    )
        .into_response()
}
