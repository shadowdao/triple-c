//! What owners do with their systems, and the little that admins do with those of
//! others.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::commit_then;
use super::extract::{name, ApiJson, Id};
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::hub::Hub;
use crate::jobs::{self, Finished, Job, JobKind};
use crate::machines::{self, leftover, Machine, Needs, Power, SystemState, Wanted};
use crate::platforms;
use crate::reconcile::request_stop;
use crate::systems::{self, Listed, System, SystemId};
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
    let mut shown = shown.pop().ok_or(ApiError::NotFound)?;
    // Only one with a machine can be rebuilt.
    if !shown["platform"].is_null() {
        shown["rebuild_warning"] = machines::rebuild::WARNING.into();
    }
    Ok(Json(shown))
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
        let does = does(&state.hub, system.id, machine, job, now);
        let step = job.map(|job| job.step.as_str());
        json!({
            "id": system.id.0,
            "name": system.name,
            "state": does.as_str(),
            "connected": connected,
            "last_seen": system.last_seen.map(|at| at.to_rfc3339()),
            "size": machine.map(size),
            "platform": machine.map(|machine| &machine.platform_name),
            "created_at": system.created_at.to_rfc3339(),
            "step": step.filter(|step| !step.is_empty()),
            "error": error(machine, job, finished.get(&system.id)),
        })
    });
    Ok(each.collect())
}

fn does(
    hub: &Hub,
    system: SystemId,
    machine: Option<&Machine>,
    job: Option<&Job>,
    now: DateTime<Utc>,
) -> SystemState {
    let connected = hub.is_connected(system);
    match (machine, job) {
        (Some(machine), job) => machines::state(machine, job, connected, now),
        (None, Some(job)) if job.kind == JobKind::Delete => SystemState::Deleting,
        // One that somebody enrolled by hand.
        (None, _) if connected => SystemState::Running,
        (None, _) => SystemState::Unreachable,
    }
}

fn size(machine: &Machine) -> Value {
    json!({
        "cores": machine.cores,
        "memory_mib": machine.memory_mib,
        "data_gib": machine.data_gib,
    })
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
    let missing = || "its machine is no longer in Proxmox".to_owned();
    // Why it was given up is of no use to somebody whose machine is gone.
    if is_missing && failed.is_some_and(|last| last.job.kind == JobKind::Rebuild) {
        return Some(missing());
    }
    failed
        .and_then(|last| last.job.error.clone())
        // Jobs are not kept for ever.
        .or_else(|| machine?.failure.clone())
        .or_else(|| is_missing.then(missing))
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

/// Answers before the machine runs: its state says how far it is.
pub async fn start(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot start a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let machine = machines::find(&mut *tx, system.id).await?;
    let platform = machine.ok_or_else(no_machine)?.platform;
    // In this order everywhere. Then nobody else can take the last room, and what
    // the machine does stays as it is read now.
    platforms::find_for_update(&mut tx, platform).await?;
    systems::lock(&mut tx, system.id).await?;
    let system = systems::find(&mut *tx, &user, system.id).await?;
    let machine = machines::find(&mut *tx, system.id).await?;
    let machine = machine.ok_or_else(no_machine)?;
    if machine.data_ready && machine.failure.is_some() {
        return Err(ApiError::Conflict(
            "this system cannot be started as it is; it can be rebuilt, or deleted".into(),
        ));
    }
    if !machine.data_ready {
        return Err(ApiError::Conflict(
            "this system cannot be used, so it is not started".into(),
        ));
    }
    if machine.wanted == Wanted::Stopped {
        let needs = Needs {
            new_system: false,
            cores: machine.cores,
            memory_mib: machine.memory_mib,
        };
        machines::admit(&mut tx, platform, user.id, needs).await?;
    }
    sqlx::query("UPDATE machines SET wanted = 'running' WHERE system_id = $1")
        .bind(system.id)
        .execute(&mut *tx)
        .await
        .context("cannot start a system")?;
    let actor = Actor::from(user);
    let kind = JobKind::Start;
    jobs::enqueue(&mut tx, system.id, kind, json!({}), actor.clone()).await?;
    let entry = Entry {
        actor,
        action: "start_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context("cannot start a system")?;
    Ok(StatusCode::ACCEPTED)
}

fn no_machine() -> ApiError {
    ApiError::Conflict("this system has no machine that this service could start or stop".into())
}

/// Its address and its disks stay.
pub async fn stop(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot stop a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    stop_system(&state, tx, user, system).await
}

/// As [`stop`], for an admin and anybody's system.
pub async fn stop_any(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot stop a system")?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let system = systems::find_for_admin(&mut tx, &admin, SystemId(id)).await?;
    stop_system(&state, tx, admin, system).await
}

async fn stop_system(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    user: CurrentUser,
    system: System,
) -> Result<StatusCode, ApiError> {
    state.activity_limit.change(user.id, Instant::now())?;
    systems::lock(&mut tx, system.id).await?;
    let machine = machines::find(&mut *tx, system.id).await?;
    if machine.is_none_or(|machine| machine.vmid.is_none()) {
        return Err(no_machine());
    }
    request_stop(&mut tx, &system, user.into(), json!({})).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context("cannot stop a system")?;
    Ok(StatusCode::ACCEPTED)
}

/// What somebody types to show that they mean this system.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Named {
    name: String,
}

fn check_name(named: &Named, system: &System) -> Result<(), ApiError> {
    match named.name == system.name {
        true => Ok(()),
        false => Err(ApiError::Invalid(
            "name must be exactly that of the system".into(),
        )),
    }
}

/// Destroys the system with all its data. It is shut out at once.
pub async fn delete(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(named): ApiJson<Named>,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot delete a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    delete_system(&state, tx, user, system, named).await
}

/// As [`delete`], for an admin and anybody's system.
pub async fn delete_any(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    ApiJson(named): ApiJson<Named>,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot delete a system")?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let system = systems::find_for_admin(&mut tx, &admin, SystemId(id)).await?;
    delete_system(&state, tx, admin, system, named).await
}

async fn delete_system(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    user: CurrentUser,
    system: System,
    named: Named,
) -> Result<StatusCode, ApiError> {
    check_name(&named, &system)?;
    state.activity_limit.change(user.id, Instant::now())?;
    let revoked = systems::revoke_all(&mut tx, system.id).await?;
    let actor = Actor::from(user);
    let kind = JobKind::Delete;
    jobs::enqueue(&mut tx, system.id, kind, json!({}), actor.clone()).await?;
    let entry = Entry {
        actor,
        action: "delete_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "revoked": revoked }),
    };
    activity::record(&mut tx, entry).await?;
    let (hub, wake) = (state.hub.clone(), state.wake_jobs.clone());
    let then = move || {
        hub.disconnect_system(system.id);
        wake.notify_one();
    };
    commit_then(tx, then)
        .await
        .context("cannot delete a system")?;
    Ok(StatusCode::ACCEPTED)
}

/// Removes what the database has of a system that could not be deleted, and
/// touches nothing in Proxmox. Its VM may be left, or its VMID may be somebody
/// else's by now, so the answer says where to look.
pub async fn forget(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    ApiJson(named): ApiJson<Named>,
) -> Result<Json<Value>, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot forget a system")?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let system = systems::find_for_admin(&mut tx, &admin, SystemId(id)).await?;
    check_name(&named, &system)?;
    state.activity_limit.change(admin.id, Instant::now())?;
    systems::lock(&mut tx, system.id).await?;
    if !machines::may_be_forgotten(&mut tx, system.id).await? {
        return Err(ApiError::Conflict(
            "a system can be forgotten only once its deletion has failed, or has waited for \
             10 minutes to begin"
                .into(),
        ));
    }
    let machine = machines::find(&mut *tx, system.id).await?;
    let machine = machine.as_ref();
    let left = json!({
        "platform": machine.map(|machine| &machine.platform_name),
        "vmid": machine.and_then(|machine| machine.vmid).map(|vmid| vmid.get()),
        "address": machine.and_then(|machine| machine.address),
    });
    systems::delete(&mut tx, system.id).await?;
    let entry = Entry {
        actor: admin.into(),
        action: "forget_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: left.clone(),
    };
    activity::record(&mut tx, entry).await?;
    let hub = state.hub.clone();
    commit_then(tx, move || hub.disconnect_system(system.id))
        .await
        .context("cannot forget a system")?;
    let mut told = left;
    told["message"] = "the system is forgotten, and nothing was changed in Proxmox. Its machine \
                       may still be there, with this VMID and address, and another system can get \
                       the address now. What has the VMID may also be somebody else's: look whose \
                       it is before you do anything to it"
        .into();
    Ok(Json(told))
}

/// Every system, for an admin: what it is and whose, and nothing of what is on
/// it.
pub async fn list_all(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let systems = systems::list_all(&state.pool).await?;
    let ids: Vec<SystemId> = systems.iter().map(|system| system.id).collect();
    // In this order: see `describe`.
    let jobs = jobs::unfinished_of(&state.pool, &ids).await?;
    let finished = jobs::last_finished_of(&state.pool, &ids).await?;
    let machines = machines::find_all(&state.pool, &ids).await?;
    let mut leftovers = leftover::of(&state.pool, &ids).await?;
    let now = Utc::now();
    let each = systems.into_iter().map(|system| {
        let id = system.id;
        let left = leftovers.remove(&id).unwrap_or_default().into_iter();
        let left = left.map(|left| {
            json!({
                "volume": left.volume,
                "since": left.since.to_rfc3339(),
                "error": left.error,
            })
        });
        let machine = machines.get(&id);
        let does = does(&state.hub, id, machine, jobs.get(&id), now);
        json!({
            "id": id.0,
            "name": system.name.clone(),
            "owner": { "id": system.owner_id, "label": system.owner_label() },
            "state": does.as_str(),
            "size": machine.map(size),
            "platform": machine.map(|machine| &machine.platform_name),
            "vmid": machine.and_then(|machine| machine.vmid).map(|vmid| vmid.get()),
            "leftovers": left.collect::<Vec<_>>(),
            "error": error(machine, jobs.get(&id), finished.get(&id)),
        })
    });
    Ok(Json(each.collect()))
}
