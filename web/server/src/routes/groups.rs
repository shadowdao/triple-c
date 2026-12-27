//! The groups that an admin can choose from.

use axum::extract::State;
use axum::Json;

use crate::error::ApiError;
use crate::groups::{self, Known};
use crate::AppState;

/// For the page. No API token gets this: it says of more than one area how people are
/// grouped, and `known_groups` in the answers for each area is what tokens have.
pub async fn list(State(state): State<AppState>) -> Result<Json<Vec<Known>>, ApiError> {
    Ok(Json(groups::known(&state.pool).await?))
}
