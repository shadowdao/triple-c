//! What owners do with the snapshots of their systems, and that admins may delete them.
//! The rules are in [`crate::snapshots`].

use std::time::Instant;

use anyhow::Context;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};

use super::commit_then;
use super::extract::{check_text, ApiJson, Id};
use super::systems::{check_name, Named};
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::limits;
use crate::snapshots::{self, SnapshotId, SnapshotState, LONGEST_LABEL};
use crate::systems::{self, System, SystemId};
use crate::AppState;

/// All of a system, the newest first, and how many it may have.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    Ok(Json(of(&state, &user, system.id).await?))
}

/// What the owner is told of the snapshots of `system`.
pub(super) async fn of(
    state: &AppState,
    owner: &CurrentUser,
    system: SystemId,
) -> Result<Value, ApiError> {
    let limits = limits::of(&state.pool, owner.id).await?;
    let all = snapshots::list(&state.pool, system).await?;
    let each = all.iter().enumerate().map(|(at, one)| {
        json!({
            "id": one.id.0,
            "label": one.label,
            "created_at": one.created_at.to_rfc3339(),
            "state": match one.state {
                SnapshotState::Taking => "taking",
                SnapshotState::Ready => "ready",
                SnapshotState::Broken => "broken",
            },
            // Only that one can be gone back to.
            "is_newest": at == 0,
        })
    });
    let each: Vec<Value> = each.collect();
    Ok(json!({ "max": limits.max_snapshots, "snapshots": each }))
}

/// Never with Debug: what the owner calls it is for nobody else, and in no log.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    #[serde(default)]
    label: Option<String>,
}

/// `None` if it is empty. Control characters are refused, also around it.
fn checked(label: Option<String>) -> Result<Option<String>, ApiError> {
    let label = label.unwrap_or_default();
    let label = label.trim_matches(|c: char| c.is_whitespace() && !c.is_control());
    if label.is_empty() {
        return Ok(None);
    }
    check_text("label", label, LONGEST_LABEL)?;
    Ok(Some(label.to_owned()))
}

/// Answers before it is taken: its state says when it is.
pub async fn take(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = "cannot take a snapshot";
    let label = checked(new.label)?;
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let actor = Actor::from(user);
    let id = snapshots::ask_take(&mut tx, &system, label, actor.clone()).await?;
    activity::record(&mut tx, entry(actor, "take_snapshot", &system, id)).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context(context)?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "id": id.0 }))))
}

/// `{id}` and `{snapshot}` of the path. What is no id names nothing.
type Both = Path<(String, String)>;

fn ids(Path((system, snapshot)): Both) -> Result<(SystemId, SnapshotId), ApiError> {
    let read = |id: String| id.parse().map_err(|_| ApiError::NotFound);
    Ok((SystemId(read(system)?), SnapshotId(read(snapshot)?)))
}

/// What was written since the snapshot is lost, so the system has to be named, as when it is
/// deleted. Only its owner knows what that is: there is no such route for admins.
pub async fn restore(
    State(state): State<AppState>,
    user: CurrentUser,
    both: Both,
    ApiJson(named): ApiJson<Named>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot go back to a snapshot";
    let (system, id) = ids(both)?;
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, system).await?;
    check_name(&named, &system)?;
    state.activity_limit.change(user.id, Instant::now())?;
    let actor = Actor::from(user);
    snapshots::ask_restore(&mut tx, &system, id, actor.clone()).await?;
    activity::record(&mut tx, entry(actor, "restore_snapshot", &system, id)).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context(context)?;
    Ok(StatusCode::ACCEPTED)
}

pub async fn delete(
    State(state): State<AppState>,
    user: CurrentUser,
    both: Both,
) -> Result<StatusCode, ApiError> {
    let (system, id) = ids(both)?;
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot delete a snapshot")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, system).await?;
    delete_snapshot(&state, tx, user, system, id).await
}

/// As [`delete`], for an admin and anybody's system: the room belongs to everybody.
pub async fn delete_any(
    State(state): State<AppState>,
    admin: CurrentUser,
    both: Both,
) -> Result<StatusCode, ApiError> {
    let (system, id) = ids(both)?;
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot delete a snapshot")?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let system = systems::find_for_admin(&mut tx, &admin, system).await?;
    delete_snapshot(&state, tx, admin, system, id).await
}

async fn delete_snapshot(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    user: CurrentUser,
    system: System,
    id: SnapshotId,
) -> Result<StatusCode, ApiError> {
    state.activity_limit.change(user.id, Instant::now())?;
    let actor = Actor::from(user);
    snapshots::ask_drop(&mut tx, &system, id, actor.clone()).await?;
    activity::record(&mut tx, entry(actor, "delete_snapshot", &system, id)).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context("cannot delete a snapshot")?;
    Ok(StatusCode::ACCEPTED)
}

/// Admins read the log, so it does not say what the owner calls it.
fn entry(actor: Actor, action: &'static str, system: &System, id: SnapshotId) -> Entry {
    Entry {
        actor,
        action,
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "snapshot": id.0 }),
    }
}
