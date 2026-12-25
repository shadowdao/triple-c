//! Backends: listing them, and changing them. A key is only ever received: no
//! response, error or activity entry holds one. Each change and its activity
//! entry share a transaction, which locks the user, then the team, then the
//! backend.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::extract::{name, present, ApiJson, Id};
use super::secrets::{scope, ScopeName};
use super::systems::check_version;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, Access, Principal};
use crate::backends::{self, Backend, Fields, KeyChange, Kind};
use crate::error::ApiError;
use crate::secrets::Scope;
use crate::teams;
use crate::AppState;

pub async fn list(State(state): State<AppState>, user: Principal) -> Result<Json<Value>, ApiError> {
    let teams = teams::for_user(&state.pool, &user).await?;
    let listed = backends::for_user(&state.pool, &user, &teams, Utc::now()).await?;
    let each = listed
        .iter()
        .map(|one| shown(&one.backend, one.can_use, one.can_manage));
    Ok(Json(each.collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    scope: ScopeName,
    team_id: Option<Uuid>,
    kind: Kind,
    name: String,
    address: Option<String>,
    model: String,
    small_model: Option<String>,
    key: Option<Zeroizing<String>>,
}

pub async fn create(
    State(state): State<AppState>,
    user: Principal,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = "cannot create a backend";
    let scope = scope(new.scope, new.team_id, &user)?;
    let (name, address) = (name(&new.name)?, new.address.as_deref());
    let fields = Fields::checked(new.kind, name, address, new.model, new.small_model)?;
    let mut tx = state.pool.begin().await.context(context)?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    backends::require_writer(&mut tx, &actor, scope, fields.kind).await?;
    state.activity_limit.change(actor.id(), Instant::now())?;
    let key = new.key.as_ref().map(|key| key.as_str());
    let backend = backends::insert(&mut tx, &state.sealer, scope, &fields, key).await?;
    // Who may add one for a team need not be in it.
    let can_use = match actor.user_id() {
        Some(user) => {
            let usable = backends::usable_by(&mut *tx, user, Utc::now(), Some(backend.id)).await?;
            !usable.is_empty()
        }
        None => false,
    };
    let detail = values(scope, &fields);
    activity::record(&mut tx, entry(actor, "create_backend", &backend, detail)).await?;
    tx.commit().await.context(context)?;
    let shown = shown(&backend, can_use, true);
    Ok((StatusCode::CREATED, Json(shown)))
}

/// All of it, so that nothing goes because somebody forgot it; only the key may
/// be left out, which nobody can read back.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    kind: Kind,
    name: String,
    address: Option<String>,
    model: String,
    #[serde(deserialize_with = "Option::deserialize")]
    small_model: Option<String>,
    /// Stays as it is if absent, and is removed by `null`.
    #[serde(default, deserialize_with = "present")]
    key: Option<Option<Zeroizing<String>>>,
    /// These two cannot change. They may be repeated.
    scope: Option<ScopeName>,
    team_id: Option<Uuid>,
    /// The one that the change was made from. Without it nothing is compared.
    version: Option<String>,
}

pub async fn update(
    State(state): State<AppState>,
    user: Principal,
    Id(id): Id,
    ApiJson(change): ApiJson<Change>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a backend";
    let scope_name = change.scope.or(change.team_id.map(|_| ScopeName::Team));
    let scope = scope_name
        .map(|scope_name| scope(scope_name, change.team_id, &user))
        .transpose()?;
    let (name, address) = (name(&change.name)?, change.address.as_deref());
    let fields = Fields::checked(change.kind, name, address, change.model, change.small_model)?;
    let key = match &change.key {
        None => KeyChange::Keep,
        Some(None) => KeyChange::Remove,
        Some(Some(key)) => KeyChange::Set(key),
    };
    let mut tx = state.pool.begin().await.context(context)?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    let old = backends::find_for_change(&mut tx, &actor, id).await?;
    if scope.is_some_and(|scope| scope != old.scope()) {
        return Err(ApiError::Conflict("a backend's scope cannot change".into()));
    }
    if let Some(given) = &change.version {
        check_version(given, &old.version.to_string())?;
    }
    backends::require_writer(&mut tx, &actor, old.scope(), fields.kind).await?;
    let is_kept = matches!(key, KeyChange::Keep);
    if is_kept && fields == old.fields() {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(actor.id(), Instant::now())?;
    backends::update(&mut tx, &state.sealer, &old, &fields, &key).await?;
    let detail = json!({
        "old": values(old.scope(), &old.fields()),
        "new": values(old.scope(), &fields),
        "key_changed": !is_kept,
    });
    let mut new = old;
    new.name = fields.name;
    activity::record(&mut tx, entry(actor, "update_backend", &new, detail)).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// What may be said of a backend that is to be deleted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seen {
    version: Option<String>,
}

/// Systems that have it keep it as their choice, and say that it is gone.
pub async fn delete(
    State(state): State<AppState>,
    user: Principal,
    Id(id): Id,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot delete a backend";
    let mut tx = state.pool.begin().await.context(context)?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    let backend = backends::find_for_change(&mut tx, &actor, id).await?;
    if let Some(given) = seen.and_then(|ApiJson(seen)| seen.version) {
        check_version(&given, &backend.version.to_string())?;
    }
    state.activity_limit.change(actor.id(), Instant::now())?;
    backends::delete(&mut tx, id).await?;
    let detail = values(backend.scope(), &backend.fields());
    activity::record(&mut tx, entry(actor, "delete_backend", &backend, detail)).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

fn shown(backend: &Backend, can_use: bool, can_manage: bool) -> Value {
    json!({
        "id": backend.id,
        "scope": backend.scope().name(),
        "team_id": backend.scope().team_id(),
        "kind": backend.kind,
        "name": backend.name,
        "address": backend.address,
        "model": backend.model,
        "small_model": backend.small_model,
        "has_key": backend.has_key,
        "version": backend.version.to_string(),
        "can_use": can_use,
        "can_manage": can_manage,
        "is_private": backend.is_private(),
        "is_plain": backend.is_plain(),
    })
}

/// What an activity entry says a backend was. Admins read the log: of a user's
/// own they learn where it is, and neither its name nor its models.
fn values(scope: Scope, fields: &Fields) -> Value {
    let mut values = json!({ "kind": fields.kind, "address": fields.address });
    if !matches!(scope, Scope::User(_)) {
        values["scope"] = scope.name().into();
        values["team_id"] = json!(scope.team_id());
        values["name"] = json!(fields.name);
        values["model"] = json!(fields.model);
        values["small_model"] = json!(fields.small_model);
    }
    values
}

/// The entry for something `actor` did to `backend`.
fn entry(actor: Principal, action: &'static str, backend: &Backend, detail: Value) -> Entry {
    let label = match backend.scope() {
        Scope::User(_) => "a user's own backend".into(),
        Scope::Global | Scope::Team(_) => backend.name.clone(),
    };
    Entry {
        actor: actor.into(),
        action,
        target: Some(Target {
            kind: "backend",
            id: Some(backend.id),
            label,
        }),
        result: Outcome::Ok,
        detail,
    }
}
