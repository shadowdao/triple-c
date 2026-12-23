//! Secrets: listing them, and changing them. A value is only ever received:
//! no response, error or activity entry holds one. Each change and its
//! activity entry share a transaction, which locks the user, then the team,
//! then the secret.

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{check_text, ApiJson, Id};
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::secrets::{self, Scope, SecretValue, SecretView};
use crate::AppState;

const MAX_NAME: usize = 100;

pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let secrets = secrets::for_user(&state.pool, &user).await?;
    let secrets: Vec<Value> = secrets.iter().map(shown).collect();
    Ok(Json(secrets.into()))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScopeName {
    Global,
    Team,
    /// Always the caller: a request cannot name another user.
    User,
}

fn scope(name: ScopeName, team_id: Option<Uuid>, caller: Uuid) -> Result<Scope, ApiError> {
    match (name, team_id) {
        (ScopeName::Global, None) => Ok(Scope::Global),
        (ScopeName::Team, Some(id)) => Ok(Scope::Team(id)),
        (ScopeName::User, None) => Ok(Scope::User(caller)),
        _ => Err(ApiError::Invalid(
            "team_id goes with the scope team, and with no other".into(),
        )),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    scope: ScopeName,
    team_id: Option<Uuid>,
    name: String,
    #[serde(default)]
    required: bool,
    value: SecretValue,
}

pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let scope = scope(new.scope, new.team_id, user.id)?;
    check_text("name", &new.name, MAX_NAME)?;
    new.value.check()?;
    let mut tx = state.pool.begin().await.context("cannot create a secret")?;
    let actor = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    secrets::require_writer(&mut tx, &actor, scope).await?;
    if new.required {
        may_set_required(&actor, scope)?;
    }
    let secret = secrets::insert(
        &mut tx,
        &state.secrets,
        scope,
        &new.name,
        new.required,
        &new.value,
    )
    .await?;
    let detail = values(&secret);
    activity::record(&mut tx, entry(actor, "create_secret", &secret, detail)).await?;
    tx.commit().await.context("cannot create a secret")?;
    Ok((StatusCode::CREATED, Json(shown(&secret))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: String,
    /// Stays as it is if absent, and so does the value.
    required: Option<bool>,
    value: Option<SecretValue>,
    /// These two cannot change. They may be repeated.
    scope: Option<ScopeName>,
    team_id: Option<Uuid>,
}

pub async fn update(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(change): ApiJson<Change>,
) -> Result<StatusCode, ApiError> {
    let scope_name = change.scope.or(change.team_id.map(|_| ScopeName::Team));
    let scope = scope_name
        .map(|name| scope(name, change.team_id, user.id))
        .transpose()?;
    check_text("name", &change.name, MAX_NAME)?;
    if let Some(value) = &change.value {
        value.check()?;
    }
    let mut tx = state.pool.begin().await.context("cannot change a secret")?;
    let actor = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let old = secrets::find_for_change(&mut tx, &actor, id).await?;
    if scope.is_some_and(|scope| scope != old.scope) {
        return Err(ApiError::Conflict("a secret's scope cannot change".into()));
    }
    if change.value.as_ref().is_some_and(|v| v.kind() != old.kind) {
        return Err(ApiError::Conflict("a secret's kind cannot change".into()));
    }
    let required = change.required.unwrap_or(old.required);
    if required != old.required {
        may_set_required(&actor, old.scope)?;
    }
    if change.value.is_none() && change.name == old.name && required == old.required {
        return Ok(StatusCode::NO_CONTENT);
    }
    let value = change.value.as_ref();
    secrets::update(&mut tx, &state.secrets, &old, &change.name, required, value).await?;
    let new = SecretView {
        name: change.name,
        required,
        ..old.clone()
    };
    let detail = json!({
        "old": values(&old),
        "new": values(&new),
        "value_changed": value.is_some(),
    });
    activity::record(&mut tx, entry(actor, "update_secret", &new, detail)).await?;
    tx.commit().await.context("cannot change a secret")?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot delete a secret")?;
    let actor = authorize_change(&mut tx, &user, Access::SignedIn, None).await?;
    let secret = secrets::find_for_change(&mut tx, &actor, id).await?;
    secrets::delete(&mut tx, id).await?;
    let detail = values(&secret);
    activity::record(&mut tx, entry(actor, "delete_secret", &secret, detail)).await?;
    tx.commit().await.context("cannot delete a secret")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether `actor` may say if a secret there is required, given that they may
/// change it.
fn may_set_required(actor: &CurrentUser, scope: Scope) -> Result<(), ApiError> {
    if matches!(scope, Scope::User(_)) {
        return Err(ApiError::Invalid(
            "required is only for global and team secrets".into(),
        ));
    }
    if !actor.is_admin {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

fn shown(secret: &SecretView) -> Value {
    json!({
        "id": secret.id,
        "scope": secret.scope.name(),
        "team_id": secret.scope.team_id(),
        "kind": secret.kind,
        "name": secret.name,
        "meta": secret.meta,
        "required": secret.required,
        "version": secret.version,
        "updated_at": secret.updated_at.to_rfc3339(),
        "can_manage": secret.can_manage,
    })
}

/// What an activity entry says a shared secret was.
fn values(secret: &SecretView) -> Value {
    json!({
        "scope": secret.scope.name(),
        "team_id": secret.scope.team_id(),
        "kind": secret.kind,
        "name": secret.name,
        "required": secret.required,
    })
}

/// The entry for something `actor` did to `secret`. Admins read the log, and
/// what users call their own secrets is not for them: for those `detail` is
/// dropped, and only the kind is kept.
fn entry(actor: CurrentUser, action: &'static str, secret: &SecretView, detail: Value) -> Entry {
    let (label, detail) = match secret.scope {
        Scope::User(_) => ("a user's own secret".into(), json!({ "kind": secret.kind })),
        Scope::Global | Scope::Team(_) => (secret.name.clone(), detail),
    };
    Entry {
        actor: actor.into(),
        action,
        target: Some(Target {
            kind: "secret",
            id: Some(secret.id),
            label,
        }),
        result: Outcome::Ok,
        detail,
    }
}
