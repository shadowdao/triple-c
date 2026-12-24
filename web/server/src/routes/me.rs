//! The signed-in user's own account.

use anyhow::Context;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{AppendHeaders, IntoResponse};
use axum::{Extension, Json};
use serde_json::json;

use crate::activity::{self, Entry, Outcome};
use crate::auth::session::{self, SessionToken};
use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::{users, AppState};

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let email = users::email(&state.pool, user.id).await?;
    Ok(Json(json!({
        "id": user.id,
        "label": user.label,
        "email": email,
        "is_admin": user.is_admin,
        "groups": user.groups,
        // For the page, which knows the browser.
        "extension": {
            "chromium": state.config.extension_chromium_url,
            "firefox": state.config.extension_firefox_url,
        },
    })))
}

pub async fn sign_out(
    State(state): State<AppState>,
    user: CurrentUser,
    Extension(token): Extension<SessionToken>,
) -> Result<impl IntoResponse, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot sign out")?;
    // Another request may have ended it since the check, and recorded that.
    if session::end(&mut *tx, &token).await? {
        let entry = Entry {
            actor: user.into(),
            action: "sign_out",
            target: None,
            result: Outcome::Ok,
            detail: json!({}),
        };
        activity::record(&mut tx, entry).await?;
    }
    tx.commit().await.context("cannot sign out")?;
    let cookie = session::clear_cookie(&state.config.public_url);
    Ok((
        StatusCode::NO_CONTENT,
        AppendHeaders([(header::SET_COOKIE, cookie)]),
    ))
}
