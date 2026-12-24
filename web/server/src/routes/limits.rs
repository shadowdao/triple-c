//! What users may have: an admin sets it, and everybody sees their own. Each
//! change and its activity entry share a transaction.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::extract::{ApiJson, Id};
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::hub::MOST_PER_USER;
use crate::limits::{self, Limits};
use crate::machines::{self, By};
use crate::users;
use crate::AppState;

/// The caller's own limits, and how much of them is taken.
pub async fn mine(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let limits = limits::of(&state.pool, user.id).await?;
    let taken = machines::taken(&state.pool, By::Owner(user.id)).await?;
    Ok(Json(json!({ "limits": limits, "use": taken })))
}

/// The default, and the users who have limits of their own.
pub async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let rows = limits::list(&state.pool).await?;
    let mut default = None;
    let mut own: HashMap<Uuid, Limits> = HashMap::new();
    for row in rows {
        match row.user_id {
            Some(user) => drop(own.insert(user, row.limits)),
            None => default = Some(row.limits),
        }
    }
    let users = users::list(&state.pool).await?;
    let users: Vec<Value> = users
        .iter()
        .filter_map(|user| Some((user, own.get(&user.id)?)))
        .map(|(user, limits)| {
            json!({
                "user": user.id,
                "label": user.label(),
                "max_systems": limits.max_systems,
                "max_cores": limits.max_cores,
                "max_memory_mib": limits.max_memory_mib,
                "max_data_gib": limits.max_data_gib,
                "sizes": limits.sizes,
            })
        })
        .collect();
    Ok(Json(json!({ "default": default, "users": users })))
}

pub async fn set_default(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(new): ApiJson<Limits>,
) -> Result<StatusCode, ApiError> {
    let new = checked(new)?;
    let context = "cannot change the limits";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let target = Target {
        kind: "limits",
        id: None,
        label: "default".into(),
    };
    change(&mut tx, admin, target, Some(new)).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<Limits>,
) -> Result<StatusCode, ApiError> {
    of_user(&state, &admin, id, Some(checked(new)?)).await
}

/// The default is for the user again.
pub async fn remove(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    of_user(&state, &admin, id, None).await
}

async fn of_user(
    state: &AppState,
    admin: &CurrentUser,
    id: Uuid,
    new: Option<Limits>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a user's limits";
    let mut tx = state.pool.begin().await.context(context)?;
    // Locks the user too: nothing is given to them meanwhile.
    let admin = authorize_change(&mut tx, admin, Access::Admin, Some(id)).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let user = users::find_for_update(&mut tx, id).await?;
    let user = user.ok_or(ApiError::NotFound)?;
    let target = Target {
        kind: "user",
        id: Some(id),
        label: user.label(),
    };
    change(&mut tx, admin, target, new).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sets or removes the limits of the user that `target` is, or the default if
/// it has no ID, and records that. The same as before is no change.
async fn change(
    tx: &mut Transaction<'_, Postgres>,
    admin: CurrentUser,
    target: Target,
    new: Option<Limits>,
) -> Result<(), ApiError> {
    if let Some(sizes) = new.as_ref().and_then(|new| new.sizes.as_ref()) {
        if !limits::are_sizes(tx, sizes).await? {
            return Err(ApiError::Invalid(
                "sizes has one that does not exist".into(),
            ));
        }
    }
    let old = limits::find_for_update(tx, target.id).await?;
    if old == new {
        return Ok(());
    }
    match (&new, target.id) {
        (Some(new), user) => limits::save(tx, user, new).await?,
        (None, Some(user)) => limits::remove(tx, user).await?,
        (None, None) => return Err(anyhow::anyhow!("there has to be a default").into()),
    }
    let entry = Entry {
        actor: admin.into(),
        action: "set_limits",
        target: Some(target),
        result: Outcome::Ok,
        detail: json!({ "old": old, "new": new }),
    };
    Ok(activity::record(tx, entry).await?)
}

/// The limits, if they make sense, with each size once.
fn checked(mut limits: Limits) -> Result<Limits, ApiError> {
    // More systems of one user could not connect.
    let most = MOST_PER_USER as i32;
    if !(0..=most).contains(&limits.max_systems) {
        return Err(ApiError::Invalid(format!(
            "max_systems must be from 0 to {most}"
        )));
    }
    let others = [limits.max_cores, limits.max_memory_mib, limits.max_data_gib];
    if others.iter().any(|most| *most < 0) {
        return Err(ApiError::Invalid(
            "max_cores, max_memory_mib and max_data_gib must not be below 0".into(),
        ));
    }
    if let Some(sizes) = &mut limits.sizes {
        // As the database gives them.
        sizes.sort_unstable();
        sizes.dedup();
    }
    Ok(limits)
}
