//! The signed-in user's own account.

use anyhow::Context;
use axum::extract::State;
use axum::http::request::Parts;
use axum::http::{header, StatusCode};
use axum::response::{AppendHeaders, IntoResponse};
use axum::Json;
use serde_json::json;

use crate::activity::{self, Entry, Outcome};
use crate::auth::{self, session, CurrentUser};
use crate::error::ApiError;
use crate::{notes, users, AppState};

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<serde_json::Value>, ApiError> {
    let email = users::email(&state.pool, user.id).await?;
    let proposals = notes::page::waiting(&state.pool, user.id).await?;
    Ok(Json(json!({
        "id": user.id,
        "label": user.label,
        "email": email,
        "is_admin": user.is_admin,
        "groups": user.groups,
        // Notes that agents want to have published.
        "proposals": proposals,
        // For the page, which knows the browser.
        "extension": {
            "chromium": state.config.extension_chromium_url,
            "firefox": state.config.extension_firefox_url,
        },
        // Whether the computers of backends can be woken here.
        "wakes_backends": state.config.wake_socket.is_some(),
    })))
}

/// Works also with a session that is over by itself: then the browser that had it
/// is still told of agents, which has to end. The cookie proves that it is that
/// browser, and nobody else can end anything here.
pub async fn sign_out(
    State(state): State<AppState>,
    request: Parts,
) -> Result<impl IntoResponse, ApiError> {
    let cookie = session::clear_cookie(&state.config.public_url);
    let done = (
        StatusCode::NO_CONTENT,
        AppendHeaders([(header::SET_COOKIE, cookie)]),
    );
    let Some((token, user)) = auth::whoever_it_is(&state, &request).await? else {
        return Ok(done);
    };
    let mut tx = state.pool.begin().await.context("cannot sign out")?;
    // Another request may have ended it since the check, and recorded that.
    let is_ended = session::end(&mut tx, &token).await?;
    if let Some(user) = user.filter(|_| is_ended) {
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
    Ok(done)
}
