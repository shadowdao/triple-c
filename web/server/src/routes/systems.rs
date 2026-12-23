//! What owners do with their systems.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

use super::commit_then;
use super::extract::Id;
use crate::activity::{self, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::systems::{self, SystemId};
use crate::AppState;

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let systems = systems::list(&state.pool, &user).await?;
    let systems: Vec<Value> = systems
        .into_iter()
        .map(|system| {
            json!({
                "id": system.id.0,
                "name": system.name,
                "connected": state.hub.is_connected(system.id),
                "last_seen": system.last_seen.map(|at| at.to_rfc3339()),
            })
        })
        .collect();
    Ok(Json(systems.into()))
}

/// Shuts the system's machine out until it is enrolled again.
pub async fn disconnect(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot disconnect a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let revoked = systems::revoke_all(&mut tx, system.id).await?;
    let entry = Entry {
        actor: user.into(),
        action: "disconnect_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "revoked": revoked }),
    };
    activity::record(&mut tx, entry).await?;
    let hub = state.hub.clone();
    commit_then(tx, move || hub.disconnect_system(system.id))
        .await
        .context("cannot disconnect a system")?;
    Ok(StatusCode::NO_CONTENT)
}
