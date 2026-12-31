//! Messages to Claude Code in a terminal, written in the box under it.

use std::time::Instant;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::calls::FORBIDDEN;
use super::extract::ApiJson;
use super::terminals::{authorize, see_through, Named};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::message::{self, Problem, Said, MOST_PICTURES, MOST_TEXT};
use crate::pictures::{self, Picture, PictureKind};
use crate::systems::{self, SystemId};
use crate::terminals::{self, Kind, TerminalId};
use crate::{voice, AppState};

/// Without Debug, which would show the text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    text: Zeroizing<String>,
    /// As putting them into the system has named them.
    #[serde(default)]
    pictures: Vec<Picture>,
    /// Whether to press Enter.
    send: bool,
}

/// It is not in the activity log, as nothing is that is typed in a terminal.
pub async fn say(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
    ApiJson(message): ApiJson<Message>,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, system).await?;
    let Message {
        text,
        pictures,
        send,
    } = message;
    let text = message::clean(&text);
    if text.is_none() && pictures.is_empty() {
        return Err(ApiError::Invalid("there is nothing in the message".into()));
    }
    if pictures.len() > MOST_PICTURES {
        let reason = format!("a message can have at most {MOST_PICTURES} pictures");
        return Err(ApiError::Invalid(reason));
    }
    if text.as_ref().is_some_and(|text| text.len() > MOST_TEXT) {
        let reason = format!("a message can have at most {MOST_TEXT} bytes");
        return Err(ApiError::Invalid(reason));
    }
    let what = What::Message {
        text,
        pictures,
        send,
    };
    let said = say_to(state, user, system.id, terminal, what).await?;
    Ok(Json(json!({ "said": said })))
}

/// Has the Claude in this terminal call: puts `/voice call` into its prompt and presses
/// Enter, if it waits at an empty one. For the button. Whoever writes the same as a
/// message presses Enter themselves, as for each command.
pub async fn call(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, system).await?;
    if !voice::rule_of(&state.pool, user.id).await?.calls {
        return Err(ApiError::Conflict(FORBIDDEN.into()));
    }
    let said = say_to(state, user, system.id, terminal, What::Call).await?;
    Ok(Json(json!({ "said": said })))
}

enum What {
    /// As [`message::clean`] left its text.
    Message {
        text: Option<Zeroizing<String>>,
        pictures: Vec<Picture>,
        send: bool,
    },
    Call,
}

async fn say_to(
    state: AppState,
    user: CurrentUser,
    system: SystemId,
    terminal: TerminalId,
    what: What,
) -> Result<Said, ApiError> {
    state.activity_limit.change(user.id, Instant::now())?;
    let agent = state.hub.agent(system)?;
    let turn = state.speaking.take(terminal).ok_or_else(|| {
        ApiError::Conflict("another message is on its way to this terminal".into())
    })?;
    // To its end, whether the browser waits or not: until then no other may begin.
    let said = see_through(async move {
        let _turn = turn;
        match terminals::find(&agent, terminal).await? {
            Some(Kind::Claude) => {}
            Some(_) => return Ok(Said::Elsewhere),
            None => return Ok(Said::Gone),
        }
        // After the system answered, which can take as long as it likes.
        authorize(&state, &user, system).await?;
        let timing = state.message_timing;
        let said = match &what {
            What::Message {
                text,
                pictures,
                send,
            } => {
                let text = text.as_ref().map(|text| text.as_str());
                message::say(&agent, terminal, text, pictures, *send, timing).await
            }
            What::Call => message::call(&agent, terminal, timing).await,
        };
        said.map_err(|problem| match problem {
            Problem::NotDone(error) => error.into(),
            Problem::NotKnown => {
                tracing::warn!("nobody knows whether a message was sent to a terminal");
                ApiError::TooSlow("nobody knows whether the message was sent")
            }
        })
    })
    .await?;
    if matches!(said, Said::Left | Said::Draft | Said::Unknown) {
        // Often, that is a Claude Code that looks different.
        tracing::info!("a message was not sent to a terminal: {said:?}");
    }
    Ok(said)
}

/// Puts a picture into the system, for a message to this terminal. Until one names it,
/// Claude knows nothing of it.
pub async fn add_picture(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
    picture: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let system = systems::find(&state.pool, &user, system).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let kind = PictureKind::of(&picture);
    let kind = kind.ok_or(ApiError::OtherKind("this is no PNG and no JPEG"))?;
    let agent = state.hub.agent(system.id)?;
    if terminals::find(&agent, terminal).await? != Some(Kind::Claude) {
        return Err(ApiError::NotFound);
    }
    authorize(&state, &user, system.id).await?;
    let put = pictures::put(&agent, terminal, kind, picture).await;
    let picture = put.map_err(|problem| match problem {
        pictures::Problem::DiskFull => ApiError::DiskFull("the system has no room for the picture"),
        pictures::Problem::TooOld => {
            ApiError::Unavailable("the workspace of the system is too old to take pictures")
        }
        pictures::Problem::Agent(error) => error.into(),
    })?;
    Ok((StatusCode::CREATED, Json(json!({ "picture": picture }))))
}
