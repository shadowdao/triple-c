//! Copying a project from the desktop app into a system: see [`crate::moves`]. The owner of
//! the system asks for a code and sees what became of it. The app uses that code, and then
//! has a pass for the rest.

use std::time::Instant;

use anyhow::Context;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde_json::{json, Value};

use super::extract::Id;
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::move_pass::{CurrentMove, Started};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::moves::{self, End, MoveId};
use crate::systems::{self, SystemId};
use crate::AppState;

/// Makes a code. It is in this answer and nowhere else, in the line that is pasted into the
/// app: what is behind `#` is sent to no server by whoever opens it by mistake.
pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = "cannot make a code for a move";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let new = moves::new_code(&mut tx, &user, system.id, Utc::now()).await?;
    let entry = Entry {
        actor: Actor::from(user),
        action: "create_move_code",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    let base = state.config.public_url.as_str().trim_end_matches('/');
    let answer = json!({
        "id": new.id,
        "line": format!("{base}/move#{}", new.code.expose()),
        "until": new.until.to_rfc3339(),
    });
    Ok((StatusCode::CREATED, Json(answer)))
}

/// The moves into the system, the newest first.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let moves = moves::list(&state.pool, &user, system.id, Utc::now()).await?;
    Ok(Json(json!({ "moves": moves })))
}

/// Withdraws a code, or ends a move whose app has its pass already.
pub async fn cancel(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, one)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let id = id.parse().map_err(|_| ApiError::NotFound)?;
    let one = one.parse().map_err(|_| ApiError::NotFound)?;
    let context = "cannot cancel a move";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    moves::cancel(&mut tx, user, &system, MoveId(one), Utc::now()).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Gives the app the pass for the code that it came with, which is used up by then.
pub async fn start(started: Started) -> (StatusCode, Json<Value>) {
    let mut answer = shown(&started.current);
    answer["pass"] = started.pass.expose().into();
    (StatusCode::CREATED, Json(answer))
}

/// What the move of the pass is for.
pub async fn show(current: CurrentMove) -> Json<Value> {
    Json(shown(&current))
}

fn shown(current: &CurrentMove) -> Value {
    json!({
        "id": current.id,
        "system": { "id": current.system.id.0, "name": current.system.name },
        "account": current.owner_label,
        "until": current.until.to_rfc3339(),
    })
}

/// The app says that all is done. Its pass is good for nothing afterwards.
pub async fn finish(
    State(state): State<AppState>,
    current: CurrentMove,
) -> Result<StatusCode, ApiError> {
    end(&state, &current, End::Finish).await
}

pub async fn give_up(
    State(state): State<AppState>,
    current: CurrentMove,
) -> Result<StatusCode, ApiError> {
    end(&state, &current, End::Cancel).await
}

async fn end(state: &AppState, current: &CurrentMove, how: End) -> Result<StatusCode, ApiError> {
    let context = "cannot end a move";
    let mut tx = state.pool.begin().await.context(context)?;
    moves::end(&mut tx, current, how, Utc::now()).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
