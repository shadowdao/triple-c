//! What the signed-in user has chosen for the pages.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::Json;
use serde::Deserialize;

use super::extract::{present, ApiJson};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::preferences::{self, Change, Preferences};
use crate::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Given {
    #[serde(default, deserialize_with = "present")]
    writing_box: Option<bool>,
}

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Preferences>, ApiError> {
    Ok(Json(preferences::find(&state.pool, user.id).await?))
}

/// It is not in the activity log: it changes nothing for anybody else.
pub async fn change(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(new): ApiJson<Given>,
) -> Result<Json<Preferences>, ApiError> {
    let context = "cannot save what a user has chosen";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let new = Change {
        writing_box: new.writing_box,
    };
    let now = preferences::change(&mut tx, user.id, new).await?;
    tx.commit().await.context(context)?;
    Ok(Json(now))
}
