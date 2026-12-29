//! What an admin does with users. Each change and its activity entry share a
//! transaction, in which [`authorize_change_in_area`] locks the rows of the admin and
//! the user, so that no sign-in can slip in between.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use super::commit_then;
use super::extract::{ApiJson, Id};
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, session, token, Access, Principal};
use crate::error::ApiError;
use crate::moves;
use crate::secrets::SHARED_FOR;
use crate::users::{self, Account};
use crate::AppState;

pub async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let users = users::list(&state.pool).await?;
    let shares_after = Utc::now() - SHARED_FOR;
    let users: Vec<Value> = users
        .into_iter()
        .map(|user| {
            json!({
                "id": user.id,
                "label": user.label(),
                "email": user.email,
                "is_admin": user.is_admin,
                "groups": user.groups,
                "blocked": user.blocked,
                "last_sign_in": user.last_sign_in.to_rfc3339(),
                // As `may_share!` in `teams` has it.
                "gets_shared": !user.blocked && user.last_sign_in > shares_after,
            })
        })
        .collect();
    Ok(Json(users.into()))
}

pub async fn end_sessions(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot end sessions")?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, Some(id)).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    let user = users::find_for_update(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    may_act_on(&admin, &user)?;
    let ended = session::end_all(&mut tx, id).await?;
    let mut detail = json!({ "ended": ended });
    // Whoever had a stolen one could have made a code with it.
    let moves = moves::end_all_of(&mut tx, id).await?;
    if moves > 0 {
        detail["ended_moves"] = moves.into();
    }
    let entry = entry(admin, "end_sessions", &user, detail);
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot end sessions")?;
    Ok(Json(json!({ "ended": ended })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blocked {
    blocked: bool,
}

pub async fn set_blocked(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
    ApiJson(Blocked { blocked }): ApiJson<Blocked>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot block a user")?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, Some(id)).await?;
    // Whether somebody who is blocked would be an admin is known only at their next
    // sign-in.
    if !blocked && matches!(admin, Principal::Token(_)) {
        return Err(ApiError::Refused(
            "an API token cannot unblock anybody".into(),
        ));
    }
    let user = users::find_for_update(&mut tx, id).await?;
    if let Some(user) = &user {
        may_act_on(&admin, user)?;
        if blocked == user.blocked {
            return Ok(StatusCode::NO_CONTENT);
        }
    }
    state.activity_limit.change(admin.id(), Instant::now())?;
    let user = user.ok_or(ApiError::NotFound)?;
    // So that there is always an admin left who can take it back.
    if blocked && Some(id) == admin.user_id() {
        return Err(ApiError::Conflict("you cannot block yourself".into()));
    }
    users::set_blocked(&mut tx, id, blocked).await?;
    let mut detail = json!({});
    let action = if blocked {
        // Ended, not only refused: unblocking must not bring them back.
        session::end_all(&mut tx, id).await?;
        let revoked = token::revoke_all(&mut tx, id).await?;
        if revoked > 0 {
            detail = json!({ "revoked_tokens": revoked });
        }
        let ended = moves::end_all_of(&mut tx, id).await?;
        if ended > 0 {
            detail["ended_moves"] = ended.into();
        }
        "block"
    } else {
        "unblock"
    };
    activity::record(&mut tx, entry(admin, action, &user, detail)).await?;
    let (hub, wake) = (state.hub.clone(), state.wake_stops.clone());
    let disconnect = move || {
        if blocked {
            hub.disconnect_user(id);
            // Which stops their systems.
            wake.notify_one();
        }
    };
    commit_then(tx, disconnect)
        .await
        .context("cannot block a user")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Only admins do something to an admin. Else a token that was stolen could keep
/// everybody from revoking it.
fn may_act_on(actor: &Principal, user: &Account) -> Result<(), ApiError> {
    match actor {
        Principal::Token(_) if user.is_admin => Err(ApiError::Refused(
            "an API token cannot block or sign out an admin".into(),
        )),
        _ => Ok(()),
    }
}

/// The entry for something `admin` did to `user`.
fn entry(admin: Principal, action: &'static str, user: &Account, detail: Value) -> Entry {
    Entry {
        actor: admin.into(),
        action,
        target: Some(Target {
            kind: "user",
            id: Some(user.id),
            label: user.label(),
        }),
        result: Outcome::Ok,
        detail,
    }
}
