//! What owners do with their systems, and the little that admins do with those of
//! others.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::extract::{name, ApiJson, Id};
use super::{commit_then, in_hex};
use crate::activity::{self, Actor, Entry, Outcome};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::backends::{self, Backend};
use crate::error::ApiError;
use crate::hub::Hub;
use crate::injection;
use crate::jobs::{self, Finished, Job, JobKind};
use crate::limits;
use crate::machines::set_up::{self, Last, Repo, SetUp};
use crate::machines::{self, leftover, update, Machine, Needs, Power, SystemState, Wanted};
use crate::platforms::{self, Kind};
use crate::reconcile::request_stop;
use crate::secrets::{Scope, SecretView};
use crate::snapshots;
use crate::ssh_keys;
use crate::systems::{self, Listed, System, SystemId};
use crate::AppState;

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let systems = systems::list(&state.pool, &user, None).await?;
    Ok(Json(describe(&state, &user, systems).await?.into()))
}

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let systems = systems::list(&state.pool, &user, Some(system.id)).await?;
    // Before the rest, for the same reason as in `describe`.
    let set_up = went(&state, system.id).await?;
    let mut shown = describe(&state, &user, systems).await?;
    let mut shown = shown.pop().ok_or(ApiError::NotFound)?;
    // So that a page that follows one system needs no second question.
    shown["setup"] = set_up;
    let kind = platforms::kind_of(&state.pool, system.id).await?;
    shown["snapshots"] = match kind.is_none_or(|kind| kind.can().snapshots) {
        true => super::snapshots::of(&state, &user, system.id).await?,
        false => Value::Null,
    };
    shown["updates"] = super::updates::of(&state, &system).await?;
    // Only one with a machine can be rebuilt.
    if kind.is_some_and(|kind| kind.can().rebuild) {
        shown["rebuild_warning"] = machines::rebuild::WARNING.into();
    }
    Ok(Json(shown))
}

/// What an owner is told about these systems of theirs.
async fn describe(
    state: &AppState,
    owner: &CurrentUser,
    systems: Vec<Listed>,
) -> Result<Vec<Value>, ApiError> {
    let ids: Vec<SystemId> = systems.iter().map(|system| system.id).collect();
    // The jobs first: one that ends in between has then left its result in the
    // machine, and not the other way round.
    let jobs = jobs::unfinished_of(&state.pool, &ids).await?;
    let finished = jobs::last_finished_of(&state.pool, &ids).await?;
    let machines = machines::find_all(&state.pool, &ids).await?;
    let gone = deleted_meanwhile(state, &ids, &jobs, &machines).await?;
    let now = Utc::now();
    let usable = match systems.iter().any(|system| system.backend_id.is_some()) {
        true => backends::usable_by(&state.pool, owner.id, now, None).await?,
        false => Vec::new(),
    };
    // No name if they cannot use it now: then it is not for them to see.
    let backend = |id: Uuid| {
        let found = usable.iter().find(|usable| usable.backend.id == id);
        json!({ "id": id, "name": found.map(|usable| &usable.backend.name) })
    };
    let there = systems.into_iter().filter(|one| !gone.contains(&one.id));
    let each = there.map(|system| {
        let connected = state.hub.is_connected(system.id);
        let machine = machines.get(&system.id);
        let job = jobs.get(&system.id);
        let does = does(&state.hub, system.id, machine, job, now);
        let step = job.map(|job| job.step.as_str());
        let mut shown = json!({
            "id": system.id.0,
            "name": system.name,
            "state": does.as_str(),
            "connected": connected,
            // Why nobody gets in now, though it is connected.
            "shut": state.hub.shut(system.id),
            "last_seen": system.last_seen.map(|at| at.to_rfc3339()),
            "is_shut_out": system.is_shut_out,
            "is_lost": machine.is_some_and(|machine| is_lost(state, machine)),
            "size": machine.map(size),
            "platform": machine.map(|machine| &machine.platform_name),
            "backend": system.backend_id.map(backend),
            "created_at": system.created_at.to_rfc3339(),
            "step": step.filter(|step| !step.is_empty()),
            // The state does not say it of a snapshot that is taken or deleted.
            "doing": job.map(|job| {
                let mut doing = json!({ "kind": job.kind, "since": job.created_at.to_rfc3339() });
                // Its machine is there, and it can be deleted.
                if update::comes_before_set_up(job) {
                    doing["first_updates"] = update::progress(job);
                }
                doing
            }),
            // Going back was cut off: it can only do that again, or be deleted.
            "is_between": machine.is_some_and(|machine| machine.restore_unfinished),
            "error": error(machine, job, finished.get(&system.id)),
            "error_of": error_of(machine, job, finished.get(&system.id)),
        });
        // So that the page knows it before it shows the system.
        if state.config.ports_domain.is_some() {
            shown["has_web_ports"] = true.into();
        }
        if let Some(machine) = machine {
            if machine.kind == Kind::Aws {
                shown["is_billed"] = true.into();
                // Of one that was never ready nothing is lost.
                shown["is_gone"] = (machine.data_ready && is_gone(machine)).into();
            }
            // Where all of it can be done, nothing is said.
            let can = machine.kind.can();
            if !(can.rebuild && can.snapshots && can.updates) {
                shown["can"] = json!({
                    "rebuild": can.rebuild,
                    "snapshots": can.snapshots,
                    "updates": can.updates,
                });
            }
        }
        shown
    });
    Ok(each.collect())
}

/// Those of `systems` that were deleted after they were listed. They have neither
/// a job nor a machine any more, as one that somebody enrolled by hand.
async fn deleted_meanwhile(
    state: &AppState,
    systems: &[SystemId],
    jobs: &HashMap<SystemId, Job>,
    machines: &HashMap<SystemId, Machine>,
) -> Result<HashSet<SystemId>, ApiError> {
    let has_none = |id: &SystemId| !jobs.contains_key(id) && !machines.contains_key(id);
    let mut bare: HashSet<SystemId> = systems.iter().copied().filter(has_none).collect();
    if !bare.is_empty() {
        let ids: Vec<SystemId> = bare.iter().copied().collect();
        let left = systems::those_left(&state.pool, &ids).await?;
        bare.retain(|id| !left.contains(id));
    }
    Ok(bare)
}

/// Whether there may be files on a machine that cannot be found now, or was not
/// proven to be the system's when it was to be deleted. An admin may be able to
/// bring them back, as long as nobody deletes the system.
fn is_lost(state: &AppState, machine: &Machine) -> bool {
    let is_out_of_sight = || {
        let seen = state.seen.of(machine.platform);
        let mut machines = seen.out_of_sight.iter().chain(&seen.without_tags);
        let mut at_aws = seen.unseen_instances.iter().chain(&seen.untagged_instances);
        machines.any(|seen| seen.system == machine.system.0)
            || at_aws.any(|seen| seen.system == machine.system.0)
    };
    if is_gone(machine) {
        return false;
    }
    // Of a machine that was ready once, only a deletion that failed says that it
    // has failed.
    let is_gone = machine.power == Some(Power::Missing) || machine.failure.is_some();
    machine.data_ready && (is_gone || is_out_of_sight())
}

/// Whether its machine has ended at AWS, with its disks, or AWS has not shown it for long. At
/// Proxmox a backup can bring back one that is missing.
fn is_gone(machine: &Machine) -> bool {
    machine.kind == Kind::Aws && machine.power == Some(Power::Missing)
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

/// Of a machine that is between two moments, and of which nothing is under way.
const BETWEEN: &str = "Going back was cut off, so the system is not started: its disks may be of \
                       two different moments. An administrator has to look at it first. Then go \
                       back again, or delete the system.";

/// What went wrong last, if nothing has gone well since.
fn error(machine: Option<&Machine>, job: Option<&Job>, last: Option<&Finished>) -> Option<String> {
    if let Some(job) = job {
        let error = job.error.clone();
        return match machines::work::needs_admin(job) {
            true if job.kind == JobKind::Rebuild => {
                Some(machines::rebuild::stuck(error.as_deref()))
            }
            true => Some(machines::work::left_by(job)),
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
    let is_at_aws = machine.is_some_and(|machine| machine.kind == Kind::Aws);
    let missing = || match is_at_aws {
        true => "its machine was ended at AWS, or AWS does not show it any more".to_owned(),
        false => "its machine is no longer in Proxmox".to_owned(),
    };
    if machine.is_some_and(|machine| machine.restore_unfinished) {
        if is_missing {
            return Some(missing());
        }
        // Whatever was done last. If that was to go back, why it failed comes after it.
        let own = failed.filter(|last| last.job.kind == JobKind::Restore);
        let own = own.and_then(|last| last.job.error.as_deref());
        return Some(match own {
            Some(own) => format!("{BETWEEN} The last attempt failed: {own}"),
            None => BETWEEN.into(),
        });
    }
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

/// What did not work, if that is over. Whoever reads `error` has to know which
/// machine there is after a rebuild. Not if there is none any more.
fn error_of(
    machine: Option<&Machine>,
    job: Option<&Job>,
    last: Option<&Finished>,
) -> Option<JobKind> {
    let is_missing = machine.is_some_and(|machine| machine.power == Some(Power::Missing));
    let failed = last.filter(|last| last.has_failed && job.is_none() && !is_missing);
    failed.map(|last| last.job.kind)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    name: String,
    size_id: Uuid,
    #[serde(default)]
    secret_ids: Vec<Uuid>,
    /// As in [`Choice`].
    #[serde(default)]
    seen: injection::Seen,
    /// Claude if there is none.
    backend_id: Option<Uuid>,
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
    let chosen =
        injection::choose(&mut tx, user.id, &new.secret_ids, &new.seen, Utc::now()).await?;
    injection::check_seen(&chosen, &new.seen, &[])?;
    let backend = find_backend(&mut tx, user.id, new.backend_id).await?;
    let unknown = || ApiError::Invalid("there is no such size".into());
    // One that is kept from the user is the same to them.
    let limits = limits::of(&mut *tx, user.id).await?;
    let size = platforms::find_size(&mut *tx, new.size_id, user.is_admin).await?;
    let size = size.filter(|size| limits.allows(size.id));
    let size = size.ok_or_else(unknown)?;
    let platform = platforms::find_for_update(&mut tx, size.platform_id).await?;
    // As it is now that nobody else can change the platform or its sizes.
    let size = platforms::find_size(&mut *tx, new.size_id, user.is_admin).await?;
    let size = size.ok_or_else(unknown)?;
    let needs = Needs {
        new_system: true,
        cores: size.cores,
        memory_mib: size.memory_mib,
    };
    machines::admit(&mut tx, platform.id, user.id, needs).await?;
    machines::admit_data(&mut tx, &platform, user.id, size.data_gib).await?;
    let system = systems::create(&mut tx, user.id, &name).await?;
    machines::add(&mut tx, system.id, &platform, &size).await?;
    injection::save(&mut tx, system.id, &chosen, &new.seen).await?;
    set_up.save(&mut tx, system.id).await?;
    systems::set_backend(&mut tx, system.id, new.backend_id).await?;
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
    if backend.is_some() {
        let entry = choice_of_backend(actor.clone(), &system, backend.as_ref());
        activity::record(&mut tx, entry).await?;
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

/// Names a state, so that a change can say which one it was made from. Whoever
/// has seen an older one would undo a change that they do not know of.
pub(super) fn version(state: &impl Serialize) -> String {
    let state = serde_json::to_vec(state).expect("a state is plain data");
    in_hex(&Sha256::digest(state))
}

fn version_of_secrets(mut chosen: Vec<Uuid>) -> String {
    chosen.sort_unstable();
    version(&chosen)
}

fn version_of_set_up(set_up: &SetUp) -> String {
    version(&(&set_up.repos, &set_up.script))
}

pub(super) fn check_version(given: &str, now: &str) -> Result<(), ApiError> {
    match given == now {
        true => Ok(()),
        false => Err(ApiError::changed()),
    }
}

/// The secrets of a system: those that were chosen, the required ones, and those that its
/// owner has on all.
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
            "required": secret.is_some_and(|s| s.terms.required),
            "on_all_systems": secret.is_some_and(|s| s.terms.on_all_systems),
            "chosen": listed.chosen,
            "withheld": listed.withheld,
            "remark": listed.remark,
            // For `seen` in a choice.
            "version": secret.map(|s| s.version.to_string()),
            // Of an SSH key: which it is for, and which it was chosen for if that is less.
            "servers": secret.filter(|s| s.kind == "ssh_key").map(|s| ssh_keys::servers(&s.meta)),
            "chosen_for": listed.chosen_for,
        })
    });
    let each: Vec<Value> = each.collect();
    let chosen = listed.iter().filter(|listed| listed.chosen);
    let chosen = chosen.map(|listed| listed.id).collect();
    Ok(Json(json!({
        "secrets": each,
        "version": version_of_secrets(chosen),
        "note": "A change reaches only terminals that are opened after it. Those that are open \
                 keep what they were given, but for SSH keys: these change for the whole system.",
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    secret_ids: Vec<Uuid>,
    /// The versions of those of them that were looked at, each as the list has it. A shared SSH
    /// key has to be among these to be chosen, and to be given again once its servers were
    /// changed.
    #[serde(default)]
    seen: injection::Seen,
    /// That of the choice that this one replaces.
    version: String,
}

/// Replaces what was chosen before.
pub async fn choose_secrets(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<Choice>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change the secrets of a system";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let chosen =
        injection::choose(&mut tx, user.id, &new.secret_ids, &new.seen, Utc::now()).await?;
    systems::lock(&mut tx, system.id).await?;
    let before = injection::chosen(&mut *tx, system.id).await?;
    let before: Vec<_> = before.into_iter().map(|(id, _)| id).collect();
    check_version(&new.version, &version_of_secrets(before.clone()))?;
    injection::check_seen(&chosen, &new.seen, &before)?;
    injection::save(&mut tx, system.id, &chosen, &new.seen).await?;
    activity::record(&mut tx, choice(user.into(), &system, &chosen)).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The backend with this id, if they may choose it now. `None` is Claude.
async fn find_backend(
    tx: &mut Transaction<'_, Postgres>,
    owner: Uuid,
    id: Option<Uuid>,
) -> Result<Option<Backend>, ApiError> {
    match id {
        Some(id) => Ok(Some(backends::choose(tx, owner, id, Utc::now()).await?)),
        None => Ok(None),
    }
}

/// The entry about the backend of a system. Where its owner's code goes is for
/// the log, and what they call their own backend is not.
fn choice_of_backend(actor: Actor, system: &System, backend: Option<&Backend>) -> Entry {
    Entry {
        actor,
        action: "set_system_backend",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail: json!({
            "kind": backend.map_or("claude", |backend| backend.kind.as_str()),
            "address": backend.map(|backend| &backend.address),
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChosenBackend {
    /// `null` for Claude. It cannot be left out.
    #[serde(deserialize_with = "Option::deserialize")]
    backend_id: Option<Uuid>,
}

/// For the terminals that are opened from now on.
pub async fn choose_backend(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<ChosenBackend>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot choose a system's backend";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let backend = find_backend(&mut tx, user.id, new.backend_id).await?;
    systems::set_backend(&mut tx, system.id, new.backend_id).await?;
    let entry = choice_of_backend(user.into(), &system, backend.as_ref());
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangedSetUp {
    repos: Vec<Repo>,
    script: Option<String>,
    /// That of the set-up that this one replaces.
    version: String,
}

/// What the system's next machine begins with. The one that it has stays as it
/// is.
pub async fn change_set_up(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<ChangedSetUp>,
) -> Result<Json<Value>, ApiError> {
    let context = "cannot change how a system is set up";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    let (repos, script, version) = (new.repos, new.script, new.version);
    let new = SetUp { repos, script }.checked()?;
    state.activity_limit.change(user.id, Instant::now())?;
    systems::lock(&mut tx, system.id).await?;
    let before = SetUp::find(&mut *tx, system.id).await?;
    let (_, before) = before.ok_or(ApiError::NotFound)?;
    check_version(&version, &version_of_set_up(&before))?;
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
    // As it was saved, whatever somebody else has saved since.
    shown_set_up(&state, system.id, new).await
}

/// What a new machine of the system begins with, and what became of the last
/// time.
pub async fn set_up(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let found = SetUp::find(&state.pool, system.id).await?;
    let (_, set_up) = found.ok_or(ApiError::NotFound)?;
    shown_set_up(&state, system.id, set_up).await
}

async fn shown_set_up(
    state: &AppState,
    system: SystemId,
    set_up: SetUp,
) -> Result<Json<Value>, ApiError> {
    let mut shown = went(state, system).await?;
    shown["version"] = version_of_set_up(&set_up).into();
    shown["repos"] = json!(set_up.repos);
    shown["script"] = set_up.script.into();
    shown["note"] = "The script is stored in the clear: put no secrets in it. Choose a secret for \
                     the system instead, which the script then has as a variable."
        .into();
    Ok(Json(shown))
}

/// How setting the system up went, or whether that is still to come.
async fn went(state: &AppState, system: SystemId) -> Result<Value, ApiError> {
    // The job first: when it ends, what became of it is there.
    let job = jobs::unfinished(&state.pool, system).await?;
    let last = Last::find(&state.pool, system).await?;
    Ok(json!({
        "is_starting": job.is_some_and(|job| set_up::is_for(&job)),
        "last": last.map(|last| json!({
            "at": last.at.to_rfc3339(),
            "terminal": last.terminal,
            "problem": last.problem,
            "ssh_key_problem": last.ssh_key_problem,
            "backend_problem": last.backend_problem,
            "settings_problem": last.settings_problem,
            "was_left_out": last.was_left_out,
        })),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSetUp {
    /// That of the set-up that is to run.
    version: String,
}

/// Starts another set-up terminal. Repositories that are there are left alone.
pub async fn run_set_up(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(wanted): ApiJson<RunSetUp>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot set a system up again";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    state.activity_limit.change(user.id, Instant::now())?;
    let actor = Actor::from(user);
    systems::lock(&mut tx, system.id).await?;
    let found = SetUp::find(&mut *tx, system.id).await?;
    let (_, set_up) = found.ok_or(ApiError::NotFound)?;
    check_version(&wanted.version, &version_of_set_up(&set_up))?;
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
        let text = match machine.kind.can().rebuild {
            true => "this system cannot be started as it is; it can be rebuilt, or deleted",
            false => "this system cannot be started as it is; it can only be deleted",
        };
        return Err(ApiError::Conflict(text.into()));
    }
    if !machine.data_ready {
        return Err(ApiError::Conflict(
            "this system cannot be used, so it is not started".into(),
        ));
    }
    if machine.restore_unfinished {
        return Err(snapshots::not_whole(&mut tx, system.id).await?);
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
    stop_system(&state, tx, user, system, IfUpdating::Refuse).await
}

/// What an admin says who knows that updates are being installed. Anything else that is
/// under way is waited for all the same.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interrupts {
    #[serde(default)]
    even_if_updating: bool,
}

/// As [`stop`], for an admin and anybody's system.
pub async fn stop_any(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    said: Option<ApiJson<Interrupts>>,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot stop a system")?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let system = systems::find_for_admin(&mut tx, &admin, SystemId(id)).await?;
    let said = said.map(|ApiJson(said)| said).unwrap_or_default();
    stop_system(
        &state,
        tx,
        admin,
        system,
        IfUpdating::by_admin(said.even_if_updating),
    )
    .await
}

/// What becomes of a stop or a deletion while updates are being installed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IfUpdating {
    /// Its owner waits: it ends by itself, at the latest after some hours.
    Refuse,
    /// The same, but its first updates do not keep an owner who `knows` of them from
    /// deleting it.
    RefuseUnlessFirst {
        knows: bool,
    },
    /// An admin is told that they need not wait, and what that may break.
    Warn,
    Interrupt,
}

impl IfUpdating {
    fn by_admin(knows: bool) -> IfUpdating {
        match knows {
            true => IfUpdating::Interrupt,
            false => IfUpdating::Warn,
        }
    }
}

async fn stop_system(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    user: CurrentUser,
    system: System,
    if_updating: IfUpdating,
) -> Result<StatusCode, ApiError> {
    state.activity_limit.change(user.id, Instant::now())?;
    systems::lock(&mut tx, system.id).await?;
    let machine = machines::find(&mut *tx, system.id).await?;
    if machine.is_none_or(|machine| !machine.is_made()) {
        return Err(no_machine());
    }
    if if_updating == IfUpdating::Warn {
        update::may_break(&mut tx, system.id).await?;
    }
    let even_if_updating = matches!(if_updating, IfUpdating::Warn | IfUpdating::Interrupt);
    request_stop(&mut tx, &system, user.into(), json!({}), even_if_updating).await?;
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

/// As [`Named`], and whether an update that goes on is ended. For the owner that is so only
/// of the first updates of a new or rebuilt system.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedToDelete {
    name: String,
    #[serde(default)]
    even_if_updating: bool,
}

pub(super) fn check_name(named: &Named, system: &System) -> Result<(), ApiError> {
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
    ApiJson(said): ApiJson<NamedToDelete>,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot delete a system")?;
    let user = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, SystemId(id)).await?;
    let knows = said.even_if_updating;
    let named = Named { name: said.name };
    let if_updating = IfUpdating::RefuseUnlessFirst { knows };
    delete_system(&state, tx, user, system, named, if_updating).await
}

/// As [`delete`], for an admin and anybody's system.
pub async fn delete_any(
    State(state): State<AppState>,
    admin: CurrentUser,
    Id(id): Id,
    ApiJson(said): ApiJson<NamedToDelete>,
) -> Result<StatusCode, ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot delete a system")?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    let system = systems::find_for_admin(&mut tx, &admin, SystemId(id)).await?;
    let named = Named { name: said.name };
    check_name(&named, &system)?;
    let if_updating = IfUpdating::by_admin(said.even_if_updating);
    delete_system(&state, tx, admin, system, named, if_updating).await
}

async fn delete_system(
    state: &AppState,
    mut tx: Transaction<'static, Postgres>,
    user: CurrentUser,
    system: System,
    named: Named,
    if_updating: IfUpdating,
) -> Result<StatusCode, ApiError> {
    check_name(&named, &system)?;
    state.activity_limit.change(user.id, Instant::now())?;
    let revoked = systems::revoke_all(&mut tx, system.id).await?;
    let actor = Actor::from(user);
    let kind = JobKind::Delete;
    set_up::go_ahead(&mut tx, system.id).await?;
    if if_updating == IfUpdating::Warn {
        update::may_break(&mut tx, system.id).await?;
    }
    let is_waited_for = match if_updating {
        IfUpdating::Refuse => true,
        IfUpdating::RefuseUnlessFirst { knows } => {
            !update::first_goes_on(&mut tx, system.id, knows).await?
        }
        IfUpdating::Warn | IfUpdating::Interrupt => false,
    };
    let wait = match is_waited_for {
        true => None,
        false => update::interrupt(&mut tx, system.id, "the system is deleted").await?,
    };
    let job = jobs::enqueue(&mut tx, system.id, kind, json!({}), actor.clone()).await?;
    let mut detail = json!({ "revoked": revoked });
    if let Some(wait) = wait {
        jobs::not_before(&mut tx, job, wait).await?;
        detail["update_interrupted"] = true.into();
    }
    let entry = Entry {
        actor,
        action: "delete_system",
        target: Some(system.target()),
        result: Outcome::Ok,
        detail,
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
/// touches nothing in Proxmox or at AWS. Its VM may be left, or its VMID may be somebody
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
    let machine = machines::find(&mut *tx, system.id).await?;
    let machine = machine.as_ref();
    let is_away = machine.is_some_and(|machine| {
        state.seen.away(machine.platform, Instant::now()) >= state.machine_timing.away
    });
    let may = machines::may_be_forgotten(&mut tx, system.id, is_away).await?;
    may.map_err(ApiError::Conflict)?;
    let mut left = json!({
        "platform": machine.map(|machine| &machine.platform_name),
        "vmid": machine.and_then(|machine| machine.vmid).map(|vmid| vmid.get()),
        "address": machine.and_then(|machine| machine.address),
    });
    let is_at_aws = machine.is_some_and(|machine| machine.kind == Kind::Aws);
    if is_at_aws {
        let instance = machine.and_then(|machine| machine.instance.as_ref());
        left["instance_id"] = json!(instance.map(|instance| instance.as_str()));
        // By this it is still found if its ID was never learnt.
        left["launch"] = json!(machine.and_then(|machine| machine.launch_job));
    }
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
    told["message"] = match is_at_aws {
        true => {
            "the system is forgotten, and nothing was changed at AWS. Its machine may still be \
             there, and costs money until somebody ends it: look for it in the AWS console. While \
             it carries this service's tags, it is also shown with its platform"
        }
        false => {
            "the system is forgotten, and nothing was changed in Proxmox. Its machine \
                       may still be there, with this VMID and address, and another system can get \
                       the address now. It may also disappear by itself, if Proxmox was asked to \
                       remove it before. What has the VMID may also be somebody else's: look whose \
                       it is before you do anything to it"
        }
    }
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
    let gone = deleted_meanwhile(&state, &ids, &jobs, &machines).await?;
    let mut leftovers = leftover::of(&state.pool, &ids).await?;
    let mut snapshots: HashMap<SystemId, Vec<Value>> = HashMap::new();
    for one in snapshots::list_of(&state.pool, &ids).await? {
        // Not what the owner calls it.
        let shown = json!({ "id": one.id.0, "created_at": one.created_at.to_rfc3339() });
        snapshots.entry(one.system).or_default().push(shown);
    }
    let now = Utc::now();
    let there = systems.into_iter().filter(|one| !gone.contains(&one.id));
    let each = there.map(|system| {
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
        let mut shown = json!({
            "id": id.0,
            "name": system.name.clone(),
            "owner": { "id": system.owner_id, "label": system.owner_label() },
            "state": does.as_str(),
            // Before the set-up of one that is new or was rebuilt.
            "first_updates": jobs.get(&id).is_some_and(update::comes_before_set_up),
            "size": machine.map(size),
            "platform": machine.map(|machine| &machine.platform_name),
            "vmid": machine.and_then(|machine| machine.vmid).map(|vmid| vmid.get()),
            // `null` if the network's DHCP server gives it one.
            "address": machine.and_then(|machine| machine.address),
            "leftovers": left.collect::<Vec<_>>(),
            "unknown_disks": machine.map_or(json!([]), |machine| machine.unknown_disks.clone()),
            "snapshots": snapshots.remove(&id).unwrap_or_default(),
            // `null` unless a snapshot has left one.
            "lock": machine.and_then(|machine| machine.seen_lock.as_ref()),
            "error": error(machine, jobs.get(&id), finished.get(&id)),
        });
        if let Some(machine) = machine.filter(|machine| machine.kind == Kind::Aws) {
            shown["instance_id"] = json!(machine.instance.as_ref().map(|one| one.as_str()));
            // It has none, but may have a machine all the same.
            shown["is_made"] = machine.is_made().into();
            shown["is_gone"] = is_gone(machine).into();
            // By this it is found at AWS if its ID was never learnt.
            shown["launch"] = json!(machine.launch_job);
        }
        shown
    });
    Ok(Json(each.collect()))
}
