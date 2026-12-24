//! What owners do with their systems.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::commit_then;
use super::extract::{name, ApiJson, Id};
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::jobs::{self, Finished, Job, JobKind};
use crate::machines::{self, Machine, Needs, Power, SystemState};
use crate::platforms;
use crate::systems::{self, Listed, SystemId};
use crate::AppState;

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let systems = systems::list(&state.pool, &user, None).await?;
    Ok(Json(describe(&state, systems).await?.into()))
}

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let systems = systems::list(&state.pool, &user, Some(system.id)).await?;
    let mut shown = describe(&state, systems).await?;
    shown.pop().map(Json).ok_or(ApiError::NotFound)
}

/// What an owner is told about these systems of theirs.
async fn describe(state: &AppState, systems: Vec<Listed>) -> Result<Vec<Value>, ApiError> {
    let ids: Vec<SystemId> = systems.iter().map(|system| system.id).collect();
    // The jobs first: one that ends in between has then left its result in the
    // machine, and not the other way round.
    let jobs = jobs::unfinished_of(&state.pool, &ids).await?;
    let finished = jobs::last_finished_of(&state.pool, &ids).await?;
    let machines = machines::find_all(&state.pool, &ids).await?;
    let now = Utc::now();
    let each = systems.into_iter().map(|system| {
        let connected = state.hub.is_connected(system.id);
        let machine = machines.get(&system.id);
        let job = jobs.get(&system.id);
        let does = match machine {
            Some(machine) => machines::state(machine, job, connected, now),
            // One that somebody enrolled by hand.
            None if connected => SystemState::Running,
            None => SystemState::Unreachable,
        };
        let step = job.map(|job| job.step.as_str());
        json!({
            "id": system.id.0,
            "name": system.name,
            "state": does.as_str(),
            "connected": connected,
            "last_seen": system.last_seen.map(|at| at.to_rfc3339()),
            "size": machine.map(|machine| json!({
                "cores": machine.cores,
                "memory_mib": machine.memory_mib,
                "data_gib": machine.data_gib,
            })),
            "platform": machine.map(|machine| &machine.platform_name),
            "created_at": system.created_at.to_rfc3339(),
            "step": step.filter(|step| !step.is_empty()),
            "error": error(machine, job, finished.get(&system.id)),
        })
    });
    Ok(each.collect())
}

/// What went wrong last, if nothing has gone well since.
fn error(machine: Option<&Machine>, job: Option<&Job>, last: Option<&Finished>) -> Option<String> {
    if let Some(job) = job {
        let error = job.error.clone();
        return match machines::work::needs_admin(job) {
            true if job.kind == JobKind::Rebuild => {
                Some(machines::rebuild::stuck(error.as_deref()))
            }
            true => Some(machines::work::left(error.as_deref())),
            false => error,
        };
    }
    // Of a creation the machine knows more: whether something is left.
    if last.is_some_and(|last| last.has_failed && last.job.kind == JobKind::Create) {
        if let Some(failure) = machine.and_then(|machine| machine.failure.clone()) {
            return Some(failure);
        }
    }
    let failed = last.filter(|last| last.has_failed);
    let is_missing = machine.is_some_and(|machine| machine.power == Some(Power::Missing));
    // Nor is why it was rebuilt of any use to somebody whose machine is gone.
    if is_missing && failed.is_some_and(|last| last.job.kind == JobKind::Rebuild) {
        if let Some(failure) = machine.and_then(|machine| machine.failure.clone()) {
            return Some(failure);
        }
    }
    failed
        .and_then(|last| last.job.error.clone())
        // Jobs are not kept for ever.
        .or_else(|| machine?.failure.clone())
        .or_else(|| is_missing.then(|| "its machine is no longer in Proxmox".into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    name: String,
    size_id: Uuid,
}

/// Answers before the machine is there: its state says how far it is.
pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = name(&new.name)?;
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot create a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let unknown = || ApiError::Invalid("there is no such size".into());
    let size = platforms::find_size(&mut *tx, new.size_id).await?;
    let size = size.ok_or_else(unknown)?;
    let platform = platforms::find_for_update(&mut tx, size.platform_id).await?;
    // As it is now that nobody else can change the platform or its sizes.
    let size = platforms::find_size(&mut *tx, new.size_id).await?;
    let size = size.ok_or_else(unknown)?;
    let needs = Needs {
        new_system: true,
        cores: size.cores,
        memory_mib: size.memory_mib,
    };
    machines::admit(&mut tx, platform.id, user.id, needs).await?;
    let system = systems::create(&mut tx, user.id, &name).await?;
    machines::add(&mut tx, system.id, &platform, &size).await?;
    let actor = Actor::from(user);
    jobs::enqueue(
        &mut tx,
        system.id,
        JobKind::Create,
        json!({}),
        actor.clone(),
    )
    .await?;
    let entry = Entry {
        actor,
        action: "create_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "platform": platform.name, "size": size.name }),
    };
    activity::record(&mut tx, entry).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context("cannot create a system")?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "id": system.id.0 }))))
}

/// Shuts the system's machine out until it is enrolled again.
pub async fn disconnect(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot disconnect a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let revoked = systems::revoke_all(&mut tx, system.id).await?;
    let entry = Entry {
        actor: user.into(),
        action: "disconnect_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "revoked": revoked }),
    };
    activity::record(&mut tx, entry).await?;
    let hub = state.hub.clone();
    commit_then(tx, move || hub.disconnect_system(system.id))
        .await
        .context("cannot disconnect a system")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Gives the system a new machine with the same data: a new copy of the
/// template, with the platform's image as it is now. **What is in the home and
/// the workspace is kept. Whatever else was installed is lost, and so is all that
/// runs.** Answers before that is done.
pub async fn rebuild(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot rebuild a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let actor = Actor::from(user);
    let asked = machines::rebuild::ask(&mut tx, &system, actor.clone()).await?;
    let entry = Entry {
        actor,
        action: "rebuild_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "platform": asked.platform }),
    };
    activity::record(&mut tx, entry).await?;
    let (hub, wake) = (state.hub.clone(), state.wake_jobs.clone());
    commit_then(tx, move || {
        for credential in asked.revoked {
            hub.disconnect(credential);
        }
        wake.notify_one();
    })
    .await
    .context("cannot rebuild a system")?;
    Ok(StatusCode::ACCEPTED)
}
