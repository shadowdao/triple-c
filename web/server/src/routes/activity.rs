//! Reading the activity log.

use axum::extract::{RawQuery, State};
use axum::Json;

use super::extract::parameters;
use crate::activity::{self, Row};
use crate::error::ApiError;
use crate::AppState;

/// How many entries a page has if the request does not say.
const PAGE: u32 = 50;

/// Entries newest first. `before` is the last id of the page already seen.
pub async fn list(
    State(state): State<AppState>,
    RawQuery(query): RawQuery,
) -> Result<Json<Vec<Row>>, ApiError> {
    let parameters = parameters(query);
    let limit = match parameters.get("limit") {
        // A number too large to hold is still one over the maximum, which
        // `list` applies.
        Some(limit) if is_positive(limit) => limit.parse().unwrap_or(u32::MAX),
        Some(_) => return Err(invalid("limit")),
        None => PAGE,
    };
    let before = match parameters.get("before") {
        Some(before) if is_positive(before) => Some(before.parse().map_err(|_| invalid("before"))?),
        Some(_) => return Err(invalid("before")),
        None => None,
    };
    Ok(Json(activity::list(&state.pool, before, limit).await?))
}

/// Whether `text` is digits alone, and not zero.
fn is_positive(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_digit()) && text.bytes().any(|byte| byte != b'0')
}

fn invalid(parameter: &str) -> ApiError {
    ApiError::Invalid(format!("{parameter} must be a positive number"))
}
