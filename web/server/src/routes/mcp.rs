//! What the agent in a terminal asks for at `/mcp`, in the Model Context Protocol over
//! HTTP. Every request stands alone: there is no session and no open stream, and the
//! connection is closed after the answer, so that idle agents take no place.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{json, Value};

use super::extract::present;
use crate::auth::CurrentTerminal;
use crate::error::ApiError;
use crate::notes;
use crate::settings;
use crate::AppState;

mod tools;

pub(super) const PATH: &str = "/mcp";
/// How long a request's body may take to arrive.
pub(super) const BODY_TIME: Duration = Duration::from_secs(5);

/// The version of the protocol that is spoken, and an older one that is the same for
/// what is done here.
const VERSION: &str = "2025-11-25";
const OLDER: &str = "2025-06-18";

/// How many characters the ID of a request can have: the answer repeats it.
const MAX_ID: usize = 200;

/// Codes of JSON-RPC.
const NOT_JSON: i32 = -32700;
const NO_REQUEST: i32 = -32600;
const NO_METHOD: i32 = -32601;
const NO_PARAMS: i32 = -32602;

/// Lets a request in if there is a place for it, after its credential was checked and
/// before its body is read. From here it is worked on to its end, with its places and
/// those of its body, whether its client stays or not.
pub(super) async fn enter(
    State(state): State<AppState>,
    terminal: CurrentTerminal,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let place = state.notes_room.enter(terminal.owner).await?;
    let limit = state.notes_limit.request(terminal.owner, Instant::now());
    limit.map_err(ApiError::TooMany)?;
    let running = state.sockets.clone();
    let work = async move {
        let _place = place;
        Ok(next.run(request).await)
    };
    notes::to_the_end(&running, work).await
}

/// What every answer at [`PATH`] has, refusals too.
pub(super) fn finish(response: &mut Response) {
    let is_busy = response.status() == StatusCode::SERVICE_UNAVAILABLE;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    if is_busy {
        let wait = HeaderValue::from_static("5");
        headers.entry(header::RETRY_AFTER).or_insert(wait);
    }
}

/// A request, or a notification if it has no ID. The rest is not looked at.
#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    jsonrpc: Cow<'a, str>,
    /// `None` only if there is none: `null` is an ID, and a wrong one.
    #[serde(borrow, default, deserialize_with = "present")]
    id: Option<&'a RawValue>,
    #[serde(borrow)]
    method: Cow<'a, str>,
}

/// What the protocol allows. Anything else could not be repeated as it was: a number
/// may be too large for every type, and a text may be none.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Id {
    Number(i64),
    Text(String),
}

impl Id {
    fn read(raw: &RawValue) -> Option<Id> {
        let id = serde_json::from_str(raw.get()).ok()?;
        match &id {
            Id::Text(text) if text.chars().count() > MAX_ID => None,
            _ => Some(id),
        }
    }
}

#[derive(Deserialize)]
struct Initialize {
    params: InitializeParams,
}

#[derive(Deserialize)]
struct InitializeParams {
    #[serde(rename = "protocolVersion")]
    version: String,
}

#[derive(Deserialize)]
struct Call<'a> {
    #[serde(borrow)]
    params: CallParams<'a>,
}

#[derive(Deserialize)]
struct CallParams<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
    #[serde(borrow, default)]
    arguments: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct Answer {
    jsonrpc: &'static str,
    id: Option<Id>,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Result(Value),
    Error { code: i32, message: &'static str },
}

/// Answers one message. What is wrong with it is said without quoting it.
pub(super) async fn answer(
    State(state): State<AppState>,
    terminal: CurrentTerminal,
    body: Bytes,
) -> Result<Response, ApiError> {
    let refused = |code, message| {
        let outcome = Outcome::Error { code, message };
        (StatusCode::BAD_REQUEST, reply(None, outcome)).into_response()
    };
    let message: Message = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(e) if e.is_data() => {
            return Ok(refused(NO_REQUEST, "this is not one request of JSON-RPC"))
        }
        Err(_) => return Ok(refused(NOT_JSON, "the body is not JSON")),
    };
    let id = message.id.map(Id::read);
    if message.jsonrpc != "2.0" || matches!(id, Some(None)) {
        return Ok(refused(NO_REQUEST, "this is not one request of JSON-RPC"));
    }
    // Nobody waits for an answer to a notification, so nothing is done for one.
    let Some(Some(id)) = id else {
        return Ok(StatusCode::ACCEPTED.into_response());
    };
    let outcome = match &*message.method {
        "initialize" => {
            let asked = serde_json::from_slice(&body).ok();
            Outcome::Result(initialized(asked))
        }
        "ping" => Outcome::Result(json!({})),
        "tools/list" => Outcome::Result(json!({ "tools": tools::list() })),
        "tools/call" => {
            let result = match serde_json::from_slice::<Call>(&body) {
                Ok(Call { params }) => {
                    tools::call(&state, &terminal, &params.name, params.arguments).await?
                }
                Err(_) => None,
            };
            let unknown = Outcome::Error {
                code: NO_PARAMS,
                message: "there is no such tool here",
            };
            result.map_or(unknown, Outcome::Result)
        }
        _ => Outcome::Error {
            code: NO_METHOD,
            message: "there is no such method here",
        },
    };
    Ok(reply(Some(id), outcome).into_response())
}

fn reply(id: Option<Id>, outcome: Outcome) -> Json<Answer> {
    Json(Answer {
        jsonrpc: "2.0",
        id,
        outcome,
    })
}

fn initialized(asked: Option<Initialize>) -> Value {
    let version = match asked {
        Some(asked) if asked.params.version == OLDER => OLDER,
        _ => VERSION,
    };
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": settings::MEMORY, "version": env!("CARGO_PKG_VERSION") },
        "instructions": tools::INSTRUCTIONS,
    })
}
