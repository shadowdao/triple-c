//! API tokens: full admins make, list and revoke them, and a token can ask what it
//! is. Each change and its activity entry share a transaction. A token's value is
//! in the answer that makes it and nowhere else.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{name, ApiJson, Id};
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, token, Access, Areas, CurrentToken, CurrentUser, Grant};
use crate::error::ApiError;
use crate::AppState;

/// The most days a token can last.
const MOST_DAYS: i64 = 365;

pub async fn list(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let sign_in_age = state.config.token_sign_in_age;
    let tokens = token::list(&state.pool, sign_in_age, Utc::now()).await?;
    let each = tokens.iter().map(|token| {
        let maker = token.maker();
        json!({
            "id": token.id,
            "name": token.name,
            "areas": token.areas,
            "made_by": { "id": maker.id, "label": maker.label },
            "created_at": token.created_at.to_rfc3339(),
            "ends_at": token.ends_at.to_rfc3339(),
            "last_used_at": token.last_used_at.map(|at| at.to_rfc3339()),
            "last_used_from": token.last_used_from,
            "works_until": token.works_until.to_rfc3339(),
            "works": token.works,
        })
    });
    Ok(Json(each.collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    /// Of this attempt, and then of the token. Whoever sends the request again, as
    /// browsers do by themselves, makes no second one.
    id: Option<Uuid>,
    name: String,
    areas: Vec<Grant>,
    days: i64,
}

pub async fn create(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = name(&new.name)?;
    let areas = Areas::checked(new.areas)?;
    if !(1..=MOST_DAYS).contains(&new.days) {
        return Err(ApiError::Invalid(format!(
            "days must be from 1 to {MOST_DAYS}"
        )));
    }
    let context = "cannot create an API token";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let lasts = TimeDelta::days(new.days);
    let id = new.id.unwrap_or_else(Uuid::new_v4);
    let (ends_at, value) = token::create(&mut tx, id, admin.id, &name, &areas, lasts, Utc::now())
        .await?
        .ok_or_else(|| ApiError::Conflict("a token with this id was already made".into()))?;
    let ends_at = ends_at.to_rfc3339();
    let detail = json!({ "areas": areas, "ends_at": ends_at });
    let entry = entry(admin, "create_token", id, name.clone(), detail);
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    let shown = json!({
        "id": id,
        "name": name,
        "areas": areas,
        "ends_at": ends_at,
        "token": value.expose(),
    });
    Ok((StatusCode::CREATED, Json(shown)))
}

/// Whoever made it. Once this is answered, it changes nothing any more.
pub async fn revoke(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let context = "cannot revoke an API token";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    let name = token::revoke(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    activity::record(&mut tx, entry(admin, "revoke_token", id, name, json!({}))).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the token that asks may do, and until when.
pub async fn show(token: CurrentToken) -> Json<Value> {
    Json(json!({
        "name": token.name,
        "areas": token.areas,
        "ends_at": token.ends_at.to_rfc3339(),
        "works_until": token.works_until.to_rfc3339(),
    }))
}

fn entry(
    admin: CurrentUser,
    action: &'static str,
    id: Uuid,
    label: String,
    detail: Value,
) -> Entry {
    Entry {
        actor: admin.into(),
        action,
        target: Some(Target {
            kind: "token",
            id: Some(id),
            label,
        }),
        result: Outcome::Ok,
        detail,
    }
}
