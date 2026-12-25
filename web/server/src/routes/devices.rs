//! The devices on which a user is told of their agents. Only people have any: no
//! API token reaches this, and no admin sees those of others.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{ApiJson, Id};
use crate::activity::{self, Actor, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::push::devices::{self, Choices, Lost, Subscription, Visit};
use crate::push::{self, Tested};
use crate::AppState;

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let sender = state.push.sender(&state.pool, &state.sealer).await?;
    let devices = devices::list(&state.pool, user.id, Utc::now()).await?;
    Ok(Json(json!({
        // What a browser wants to know before it lets anybody send to it.
        "key": sender.public,
        "devices": devices,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    subscription: Subscription,
    needs_you: bool,
    ended: bool,
}

pub async fn add(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let subscription = new.subscription.check(state.push.added())?;
    let agent = headers.get(header::USER_AGENT);
    let agent = agent.and_then(|agent| agent.to_str().ok());
    let name = devices::name(agent.unwrap_or_default());
    let mut tx = state.pool.begin().await.context("cannot add a device")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let choices = Choices {
        needs_you: new.needs_you,
        ended: new.ended,
    };
    let added = devices::add(
        &mut tx,
        &state.sealer,
        &user,
        &subscription,
        &name,
        choices,
        Utc::now(),
    );
    let added = added.await?;
    if let Some(lost) = added.lost {
        activity::record(&mut tx, lost_entry(lost)).await?;
    }
    if added.is_new {
        activity::record(&mut tx, entry(user, "add_device", Some(added.id))).await?;
    }
    tx.commit().await.context("cannot add a device")?;
    let status = match added.is_new {
        true => StatusCode::CREATED,
        false => StatusCode::OK,
    };
    Ok((status, Json(json!({ "id": added.id }))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Here {
    endpoint: String,
}

/// A page says that this browser is here. So the service knows that it is still
/// used, and with which session it is to end. A browser that it does not know gives
/// up what it has.
pub async fn visit(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(Here { endpoint }): ApiJson<Here>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot note a visit")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let found = devices::visit(&mut tx, &user, &endpoint, Utc::now()).await?;
    let id = match found {
        Visit::Known(id) => Some(id),
        Visit::OfAnother(lost) => {
            activity::record(&mut tx, entry(user, "remove_device", None)).await?;
            activity::record(&mut tx, lost_entry(lost)).await?;
            None
        }
        Visit::Unknown => None,
    };
    tx.commit().await.context("cannot note a visit")?;
    let id = id.ok_or(ApiError::NotFound)?;
    Ok(Json(json!({ "id": id })))
}

pub async fn choose(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(choices): ApiJson<Choices>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot change a device")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    if !devices::choose(&mut tx, user.id, id, choices).await? {
        return Err(ApiError::NotFound);
    }
    tx.commit().await.context("cannot change a device")?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot remove a device")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    if !devices::remove(&mut tx, user.id, id).await? {
        return Err(ApiError::NotFound);
    }
    activity::record(&mut tx, entry(user, "remove_device", Some(id))).await?;
    tx.commit().await.context("cannot remove a device")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends something to the device, and waits for what the push service says.
pub async fn test(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    state.activity_limit.change(user.id, Instant::now())?;
    let gone = "the push service does not know this browser any more, so it was removed; turn \
                notifications on again there";
    match push::test(&state, user.id, id).await? {
        Tested::Sent => Ok(StatusCode::NO_CONTENT),
        Tested::NoSuchDevice => Err(ApiError::NotFound),
        Tested::Gone => Err(ApiError::Conflict(gone.into())),
        Tested::Failed(Some(status)) => Err(ApiError::Conflict(format!(
            "the push service of the browser did not take it: it answered {status}"
        ))),
        Tested::Failed(None) => Err(ApiError::Conflict(
            "the push service of the browser could not be reached from here".into(),
        )),
        Tested::Busy => Err(ApiError::Unavailable(
            "the push service of the browser is slow just now; try again later",
        )),
    }
}

/// For whoever is not told any more in a browser that somebody else uses now. It
/// says neither who that is nor from where.
fn lost_entry(lost: Lost) -> Entry {
    Entry {
        actor: Actor {
            id: Some(lost.user),
            label: lost.label,
            address: None,
            token_of: None,
        },
        action: "lose_device",
        target: Some(Target {
            kind: "device",
            id: Some(lost.device),
            label: "a device".into(),
        }),
        result: Outcome::Ok,
        detail: json!({ "reason": "somebody else uses that browser now" }),
    }
}

/// Never its name or address.
fn entry(user: CurrentUser, action: &'static str, id: Option<Uuid>) -> Entry {
    Entry {
        actor: user.into(),
        action,
        target: Some(Target {
            kind: "device",
            id,
            label: "a device".into(),
        }),
        result: Outcome::Ok,
        detail: json!({}),
    }
}
