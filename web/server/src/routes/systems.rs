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
use crate::injection;
use crate::jobs::{self, Finished, Job, JobKind};
use crate::machines::set_up::{self, Last, Repo, SetUp};
use crate::machines::{self, Machine, Needs, Power, SystemState};
use crate::platforms;
use crate::secrets::{Scope, SecretView};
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
    #[serde(default)]
    secret_ids: Vec<Uuid>,
    #[serde(default)]
    repos: Vec<Repo>,
    script: Option<String>,
}

/// Answers before the machine is there: its state says how far it is.
pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let name = name(&new.name)?;
    let (repos, script) = (new.repos, new.script);
    let set_up = SetUp { repos, script }.checked()?;
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot create a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let chosen = injection::choose(&mut tx, user.id, &new.secret_ids, Utc::now()).await?;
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
    injection::save(&mut tx, system.id, &chosen).await?;
    set_up.save(&mut tx, system.id).await?;
    let actor = Actor::from(user);
    jobs::enqueue(
        &mut tx,
        system.id,
        JobKind::Create,
        json!({}),
        actor.clone(),
    )
    .await?;
    if !chosen.is_empty() {
        activity::record(&mut tx, choice(actor.clone(), &system, &chosen)).await?;
    }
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

/// The entry about the secrets of a system. Admins read the log, and of a
/// user's own secrets only the kind is for them.
fn choice(actor: Actor, system: &System, chosen: &[SecretView]) -> Entry {
    let is_own = |secret: &&SecretView| matches!(secret.scope, Scope::User(_));
    let (own, shared): (Vec<_>, Vec<_>) = chosen.iter().partition(is_own);
    let own: Vec<&str> = own.iter().map(|secret| &*secret.kind).collect();
    let shared: Vec<Uuid> = shared.iter().map(|secret| secret.id).collect();
    Entry {
        actor,
        action: "choose_secrets",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({ "own": own, "shared": shared }),
    }
}

/// The secrets of a system: those that were chosen, and the required ones.
pub async fn secrets(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let listed = injection::listed(&state, user.id, system.id, Utc::now()).await?;
    let each = listed.iter().map(|listed| {
        let secret = listed.secret.as_ref();
        let variables = secret.map(|s| injection::variables(&s.kind, &s.meta));
        json!({
            "id": listed.id,
            "name": secret.map(|s| &s.name),
            "kind": secret.map(|s| &s.kind),
            "scope": secret.map(|s| s.scope.name()),
            "team_id": secret.and_then(|s| s.scope.team_id()),
            // Bedrock's four follow from its kind.
            "variable": variables.filter(|names| names.len() == 1).map(|names| names[0]),
            "value_set_by": secret.and_then(|s| s.value_set_by.as_ref()),
            "required": secret.is_some_and(|s| s.required),
            "chosen": listed.chosen,
            "withheld": listed.withheld,
            "remark": listed.remark,
        })
    });
    let each: Vec<Value> = each.collect();
    Ok(Json(json!({
        "secrets": each,
        "note": "A change reaches only terminals that are opened after it. Those that are open \
                 keep what they were given.",
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    secret_ids: Vec<Uuid>,
}

/// Replaces what was chosen before.
pub async fn choose_secrets(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Choice { secret_ids }): ApiJson<Choice>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change the secrets of a system";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let chosen = injection::choose(&mut tx, user.id, &secret_ids, Utc::now()).await?;
    systems::lock(&mut tx, system.id).await?;
    injection::save(&mut tx, system.id, &chosen).await?;
    activity::record(&mut tx, choice(user.into(), &system, &chosen)).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the system's next machine begins with. The one that it has stays as it
/// is.
pub async fn change_set_up(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<SetUp>,
) -> Result<Json<Value>, ApiError> {
    let context = "cannot change how a system is set up";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    let new = new.checked()?;
    state.activity_limit.change(user.id, Instant::now())?;
    new.save(&mut tx, system.id).await?;
    let entry = Entry {
        actor: user.into(),
        action: "change_set_up",
        target: Some(system.target()),
        result: Outcome::Ok,
        // Neither the script nor a URL: people put secrets in them.
        detail: json!({ "repos": new.repos.len(), "script": new.script.is_some() }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    shown_set_up(&state, system.id).await
}

/// What a new machine of the system begins with, and what became of the last
/// time.
pub async fn set_up(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    shown_set_up(&state, system.id).await
}

async fn shown_set_up(state: &AppState, system: SystemId) -> Result<Json<Value>, ApiError> {
    // The job first: when it ends, what became of it is there.
    let job = jobs::unfinished(&state.pool, system).await?;
    let found = SetUp::find(&state.pool, system).await?;
    let (_, set_up) = found.ok_or(ApiError::NotFound)?;
    let last = Last::find(&state.pool, system).await?;
    let is_waiting = job.is_some_and(|job| set_up::is_for(&job));
    Ok(Json(json!({
        "repos": set_up.repos,
        "script": set_up.script,
        "is_starting": is_waiting,
        "last": last.map(|last| json!({
            "at": last.at.to_rfc3339(),
            "terminal": last.terminal,
            "problem": last.problem,
        })),
        "note": "The script is stored in the clear: put no secrets in it. Choose a secret for \
                 the system instead, which the script then has as a variable.",
    })))
}

/// Starts another set-up terminal. Repositories that are there are left alone.
pub async fn run_set_up(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let context = "cannot set a system up again";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let found = SetUp::find(&mut *tx, system.id).await?;
    let (_, set_up) = found.ok_or(ApiError::NotFound)?;
    let actor = Actor::from(user);
    jobs::enqueue(&mut tx, system.id, JobKind::SetUp, json!({}), actor.clone()).await?;
    if set_up.is_empty() {
        let reason = "the system has neither repositories nor a script to set it up with";
        return Err(ApiError::Conflict(reason.into()));
    }
    if !state.hub.is_connected(system.id) {
        return Err(ApiError::Conflict("the system is not connected".into()));
    }
    let entry = Entry {
        actor,
        action: "run_set_up",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({}),
    };
    activity::record(&mut tx, entry).await?;
    let wake = state.wake_jobs.clone();
    commit_then(tx, move || wake.notify_one())
        .await
        .context(context)?;
    Ok(StatusCode::ACCEPTED)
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
