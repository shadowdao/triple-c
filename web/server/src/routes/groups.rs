//! The groups that an admin can choose from.

use axum::extract::State;
use axum::Json;
use chrono::Utc;

use super::extract::check_text;
use super::teams::MAX_GROUP;
use crate::error::ApiError;
use crate::groups::{self, Known};
use crate::AppState;

/// For the page. No API token gets this: it says of more than one area how people are
/// grouped, and `known_groups` in the answers for each area is what tokens have.
pub async fn list(State(state): State<AppState>) -> Result<Json<Vec<Known>>, ApiError> {
    let mut known = groups::known(&state.pool, Utc::now()).await?;
    // A provider can send any. One that no form could save is not offered.
    known.retain(|one| check_text("group", &one.group, MAX_GROUP).is_ok());
    Ok(Json(known))
}
