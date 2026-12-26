//! Messages to Claude Code in a terminal, written in the box under it.

use std::time::Instant;

use axum::extract::State;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::extract::ApiJson;
use super::terminals::{authorize, see_through, Named};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::message::{self, Problem, Said, MOST_TEXT};
use crate::systems;
use crate::terminals::{self, Kind};
use crate::AppState;

/// Without Debug, which would show the text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    text: Zeroizing<String>,
    /// Whether to press Enter.
    send: bool,
}

/// It is not in the activity log, as nothing is that is typed in a terminal.
pub async fn say(
    State(state): State<AppState>,
    user: CurrentUser,
    Named(system, terminal): Named,
    ApiJson(Message { text, send }): ApiJson<Message>,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, system).await?;
    let text = message::clean(&text)
        .ok_or_else(|| ApiError::Invalid("there is nothing in the message".into()))?;
    if text.len() > MOST_TEXT {
        let reason = format!("a message can have at most {MOST_TEXT} bytes");
        return Err(ApiError::Invalid(reason));
    }
    state.activity_limit.change(user.id, Instant::now())?;
    let agent = state.hub.agent(system.id)?;
    let turn = state.speaking.take(terminal).ok_or_else(|| {
        ApiError::Conflict("another message is on its way to this terminal".into())
    })?;
    // To its end, whether the browser waits or not: until then no other may begin.
    let said = see_through(async move {
        let _turn = turn;
        authorize(&state, &user, system.id).await?;
        match terminals::find(&agent, terminal).await? {
            Some(Kind::Claude) => {}
            Some(_) => return Ok(Said::Elsewhere),
            None => return Ok(Said::Gone),
        }
        let said = message::say(&agent, terminal, &text, send, state.message_timing).await;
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
    Ok(Json(json!({ "said": said })))
}
