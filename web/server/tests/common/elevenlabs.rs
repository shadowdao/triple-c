//! ElevenLabs inside the test process, as its documentation says it is
//! (`/docs/api-reference/text-to-speech/stream` and `/docs/api-reference/voices/search`). It
//! takes only what those pages have, and says so when it is asked what it was sent.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use bytes::Bytes;
use futures_util::stream;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::sync::watch;
use triple_c_web::voice::speak::{Clients, Elsewhere, SpeakTiming};

use super::https::Https;

pub const HOSTS: [&str; 4] = [
    "api.elevenlabs.io",
    "api.eu.residency.elevenlabs.io",
    "api.in.residency.elevenlabs.io",
    "api.sg.residency.elevenlabs.io",
];
/// The one key that is good.
pub const KEY: &str = "not-a-real-key-of-elevenlabs";
/// Two of its voices.
pub const ANNA: &str = "21AnnaAnnaAnnaAnna01";
pub const BERT: &str = "22BertBertBertBert02";

/// What it was asked to speak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spoken {
    pub host: String,
    pub voice: String,
    pub query: String,
    pub text: String,
    pub model: String,
}

/// What it does when it is to speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Speak,
    Refuse(u16),
    /// Closes the connection once it has been asked.
    HangUp,
    /// Says that it is something else than sound.
    Html,
    /// Sends the caller to its other host.
    Redirect,
    /// Closes the connection after the first piece.
    BreakOff,
    /// Sends more than there can be.
    Endless,
}

#[derive(Default)]
struct Inside {
    spoken: Vec<Spoken>,
    lists: usize,
    /// What was not as it should be.
    wrong: Vec<String>,
    /// Callers that went before all was sent.
    left: usize,
    connections: usize,
}

type Lacks = (&'static str, u16, &'static str);

pub struct ElevenLabs {
    inside: Arc<Mutex<Inside>>,
    pub act: Arc<Mutex<Act>>,
    pub voices: Arc<Mutex<Value>>,
    /// Whether it goes on after the first piece of sound, and whether it answers at all.
    pub goes_on: watch::Sender<bool>,
    pub answers: watch::Sender<bool>,
    /// Whether connections are dropped before anything can be sent.
    pub is_away: Arc<AtomicBool>,
    /// What it answers instead of its list.
    pub refuses_list: Arc<Mutex<Option<u16>>>,
    /// A right that the key has not, and how that is said: the status and the body.
    pub lacks: Arc<Mutex<Option<Lacks>>>,
    address: std::net::SocketAddr,
    ca: String,
}

/// A second of silence, as MP3: 38 frames of 64 kbit/s.
pub fn silence() -> Vec<u8> {
    let mut frame = vec![0; 208];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x50, 0xc4]);
    frame.repeat(38)
}

fn answer(status: u16, kind: &str, body: Body) -> Response<Body> {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap())
        .header("content-type", kind)
        .body(body)
        .unwrap()
}

/// Notes when it is dropped before its end.
struct Leaves(Arc<Mutex<Inside>>, bool);

impl Drop for Leaves {
    fn drop(&mut self) {
        if !self.1 {
            self.0.lock().unwrap().left += 1;
        }
    }
}

impl ElevenLabs {
    pub async fn start() -> ElevenLabs {
        let https = Https::listen_as(&HOSTS).await;
        let port = https.url.port().unwrap();
        let address = ([127, 0, 0, 1], port).into();
        let ca = https.ca.clone();
        let inside = Arc::new(Mutex::new(Inside::default()));
        let act = Arc::new(Mutex::new(Act::Speak));
        let voices = Arc::new(Mutex::new(json!({
            "voices": [
                { "voice_id": BERT, "name": "Bert", "labels": {}, "samples": null },
                { "voice_id": ANNA, "name": "Anna", "labels": { "language": "en", "age": "young" } },
                { "voice_id": "../../v1/user", "name": "Not one" },
            ],
            "has_more": false,
            "total_count": 3,
        })));
        let (goes_on, answers) = (watch::Sender::new(true), watch::Sender::new(true));
        let is_away = Arc::new(AtomicBool::new(false));
        let refuses_list = Arc::new(Mutex::new(None));
        let lacks = Arc::new(Mutex::new(None));
        let lacking = lacks.clone();
        let all = (inside.clone(), act.clone(), voices.clone());
        let no_list = refuses_list.clone();
        let holds = (goes_on.subscribe(), answers.subscribe());
        https.serve(
            {
                let (inside, is_away) = (inside.clone(), is_away.clone());
                move || {
                    inside.lock().unwrap().connections += 1;
                    is_away.load(Ordering::SeqCst)
                }
            },
            move |request| {
                let (inside, act, voices) = all.clone();
                let (goes_on, mut answers) = holds.clone();
                let no_list = no_list.clone();
                let lacking = lacking.clone();
                async move {
                    let (head, body) = request.into_parts();
                    let text = |name: &str| {
                        let value = head.headers.get(name);
                        value.map_or("", |value| value.to_str().unwrap()).to_owned()
                    };
                    let (host, path) = (text("host"), head.uri.path().to_owned());
                    let query = head.uri.query().unwrap_or_default().to_owned();
                    let body = body.collect().await.unwrap().to_bytes();
                    let host = host.split(':').next().unwrap().to_owned();
                    let wrong = |what: String| {
                        inside.lock().unwrap().wrong.push(what);
                        Ok(answer(422, "application/json", Body::from("{}")))
                    };
                    if !HOSTS.contains(&host.as_str()) {
                        return wrong(format!("host {host}"));
                    }
                    if path == "/v2/voices" {
                        inside.lock().unwrap().lists += 1;
                    }
                    answers.wait_for(|does| *does).await.unwrap();
                    if text("xi-api-key") != KEY {
                        let said = r#"{"detail":{"status":"invalid_api_key"}}"#;
                        return Ok(answer(401, "application/json", Body::from(said)));
                    }
                    let needs = match path.as_str() {
                        "/v2/voices" => "voices_read",
                        _ => "text_to_speech",
                    };
                    let missing: Option<Lacks> = *lacking.lock().unwrap();
                    if let Some((_, status, said)) = missing.filter(|(right, ..)| *right == needs) {
                        let body = match said {
                            // It begins, and does not end.
                            "" => Body::from_stream(stream::pending::<Result<Bytes, std::io::Error>>()),
                            said => Body::from(said),
                        };
                        return Ok(answer(status, "application/json", body));
                    }
                    if path == "/v2/voices" && head.method == Method::GET {
                        if query != "page_size=100&include_total_count=false" {
                            return wrong(query);
                        }
                        if let Some(status) = *no_list.lock().unwrap() {
                            return Ok(answer(status, "application/json", Body::from("{}")));
                        }
                        let list = voices.lock().unwrap().to_string();
                        return Ok(answer(200, "application/json", Body::from(list)));
                    }
                    let voice = path.strip_prefix("/v1/text-to-speech/");
                    let voice = voice.and_then(|rest| rest.strip_suffix("/stream"));
                    let Some(voice) = voice.filter(|_| head.method == Method::POST) else {
                        return wrong(format!("{} {path}", head.method));
                    };
                    let is_known = [
                        "output_format=mp3_44100_64",
                        "output_format=mp3_44100_64&enable_logging=false",
                    ];
                    if !is_known.contains(&query.as_str())
                        || text("content-type") != "application/json"
                    {
                        return wrong(format!("{query} {}", text("content-type")));
                    }
                    let asked: Value = serde_json::from_slice(&body).unwrap();
                    let fields: Vec<&String> = asked.as_object().unwrap().keys().collect();
                    if fields != ["model_id", "text"] {
                        return wrong(format!("{fields:?}"));
                    }
                    let of = |name: &str| asked[name].as_str().unwrap().to_owned();
                    inside.lock().unwrap().spoken.push(Spoken {
                        host,
                        voice: voice.into(),
                        query,
                        text: of("text"),
                        model: of("model_id"),
                    });
                    let act = *act.lock().unwrap();
                    if act == Act::HangUp {
                        return Err(std::io::Error::other("it hangs up"));
                    }
                    Ok(match act {
                        // It quotes what it was sent.
                        Act::Refuse(status) => answer(status, "application/json", Body::from(body)),
                        Act::Html => answer(200, "text/html", Body::from(body)),
                        Act::Redirect => Response::builder()
                            .status(307)
                            .header("location", format!("https://{}{path}", HOSTS[1]))
                            .body(Body::empty())
                            .unwrap(),
                        _ => answer(200, "audio/mpeg", sound(act, goes_on, inside)),
                    })
                }
            },
        );
        ElevenLabs {
            inside,
            act,
            voices,
            goes_on,
            answers,
            is_away,
            refuses_list,
            lacks,
            address,
            ca,
        }
    }

    pub fn clients(&self, timing: SpeakTiming) -> Arc<Clients> {
        let sts = super::aws::to_nobody().into();
        Arc::new(Clients::new(timing, sts, Some(self.elsewhere())).unwrap())
    }

    pub fn elsewhere(&self) -> Elsewhere {
        Elsewhere {
            hosts: HOSTS.map(|host| (host.into(), self.address)).into(),
            authorities: vec![self.ca.clone()],
        }
    }

    pub fn does(&self, act: Act) {
        *self.act.lock().unwrap() = act;
    }

    fn see<T>(&self, what: impl Fn(&Inside) -> T) -> T {
        let inside = self.inside.lock().unwrap();
        assert!(inside.wrong.is_empty(), "{:?}", inside.wrong);
        what(&inside)
    }

    pub fn spoken(&self) -> Vec<Spoken> {
        self.see(|inside| inside.spoken.clone())
    }

    pub fn texts(&self) -> Vec<String> {
        self.see(|inside| inside.spoken.iter().map(|one| one.text.clone()).collect())
    }

    pub fn lists(&self) -> usize {
        self.see(|inside| inside.lists)
    }

    pub fn connections(&self) -> usize {
        self.see(|inside| inside.connections)
    }

    pub fn left(&self) -> usize {
        self.see(|inside| inside.left)
    }
}

/// Two seconds in two pieces, unless it is to do something else.
fn sound(act: Act, goes_on: watch::Receiver<bool>, inside: Arc<Mutex<Inside>>) -> Body {
    let state = (0, goes_on, Leaves(inside, false));
    Body::from_stream(stream::unfold(
        state,
        move |(count, mut goes_on, mut leaves)| async move {
            if count > 0 {
                goes_on.wait_for(|does| *does).await.ok()?;
            }
            let is_over = match act {
                Act::Endless => false,
                Act::BreakOff if count == 1 => {
                    leaves.1 = true;
                    // What was sent has to be on its way before that.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let error = std::io::Error::other("it breaks off");
                    return Some((Err(error), (count + 1, goes_on, leaves)));
                }
                _ => count == 2,
            };
            if is_over {
                leaves.1 = true;
                drop(leaves);
                return None;
            }
            Some((Ok(Bytes::from(silence())), (count + 1, goes_on, leaves)))
        },
    ))
}
