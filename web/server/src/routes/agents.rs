//! How the agents in a user's own terminals are doing.

use axum::extract::State;
use axum::Json;
use chrono::Utc;

use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::reports::{self, Overview};
use crate::systems;
use crate::AppState;

/// What is known. It asks no system: that is done as often whoever looks here,
/// but more often while somebody does. Nobody but the owner is told, also no
/// admin, and no API token may ask.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Overview>, ApiError> {
    let now = Utc::now();
    state.reports.page_asked(user.id, now);
    let names = systems::names(&state.pool, &user).await?;
    // Before anything is told, so that turning messages off works at once.
    reports::drop_unwanted(&state, user.id).await?;
    let connected = state.hub.connected();
    let connection = |system| {
        let one = connected.iter().find(|one| one.system == system);
        one.map(|one| one.connection)
    };
    let timing = &state.report_timing;
    Ok(Json(
        state.reports.of(user.id, &names, connection, now, timing),
    ))
}
