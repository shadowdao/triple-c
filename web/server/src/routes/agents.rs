//! How the agents in a user's own terminals are doing.

use axum::extract::State;
use axum::http::HeaderMap;
use axum::Json;
use chrono::Utc;

use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::reports::{self, Front, Overview};
use crate::systems;
use crate::AppState;

/// What the person has before them who asks, as [`Front::read`] takes it. Only if
/// somebody is there.
const IN_FRONT: &str = "x-in-front";

/// What is known. It asks no system: that is done as often whoever looks here,
/// but more often while somebody does. Nobody but the owner is told, also no
/// admin, and no API token may ask.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
) -> Result<Json<Overview>, ApiError> {
    let now = Utc::now();
    state.reports.page_asked(user.id, now);
    let front = headers.get(IN_FRONT).and_then(|front| front.to_str().ok());
    if let Some(front) = front.and_then(Front::read) {
        let timing = &state.report_timing;
        state.reports.in_front(user.id, front, now, timing);
    }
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
