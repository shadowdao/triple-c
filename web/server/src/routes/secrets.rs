//! Secrets: listing them, and changing them. A value is only ever received:
//! no response, error or activity entry holds one. Each change and its
//! activity entry share a transaction, which locks the user, then the team,
//! then the secret.

use std::time::Instant;

use anyhow::Context;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use futures_util::{stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{name, ApiJson, Id, Seen};
use super::systems::check_version;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, Access, Principal};
use crate::error::ApiError;
use crate::secrets::{
    self, variable_rule, Scope, SecretValue, SecretView, VariableRule, CREDENTIAL_ENDINGS,
};
use crate::teams::{self, TeamView};
use crate::AppState;

/// How many secrets of a list are read at once.
const PAGE: usize = 100;

/// Who asked for a list, and how far it has got.
struct Listing {
    state: AppState,
    user: Principal,
    teams: Vec<TeamView>,
    last: Option<SecretView>,
    is_done: bool,
}

impl Listing {
    /// The next part of the list as JSON, or `None` after its end.
    async fn next(&mut self) -> anyhow::Result<Option<String>> {
        if self.is_done {
            return Ok(None);
        }
        let Listing { user, teams, .. } = self;
        let last = self.last.as_ref();
        let page = secrets::for_user(&self.state.pool, user, teams, last, PAGE as i64).await?;
        let mut text = String::new();
        for (n, secret) in page.iter().enumerate() {
            text.push(if n == 0 && last.is_none() { '[' } else { ',' });
            text.push_str(&shown(secret).to_string());
        }
        self.is_done = page.len() < PAGE;
        if self.is_done {
            text.push_str(if text.is_empty() && last.is_none() {
                "[]"
            } else {
                "]"
            });
        }
        self.last = page.into_iter().last();
        Ok(Some(text))
    }
}

/// All secrets that the user can see: there can be thousands. The next part is
/// read once the client has taken the one before, so that nobody can have the
/// service hold them all. If that fails, the answer breaks off.
pub async fn list(
    State(state): State<AppState>,
    user: Principal,
) -> Result<impl IntoResponse, ApiError> {
    let teams = teams::for_user(&state.pool, &user).await?;
    let mut listing = Listing {
        state,
        user,
        teams,
        last: None,
        is_done: false,
    };
    // Here a failure can still be told.
    let first = listing.next().await?;
    let rest = stream::try_unfold(listing, async |mut listing| {
        let next = listing.next().await;
        let next = next.inspect_err(|error| tracing::error!("a list broke off: {error:#}"))?;
        anyhow::Ok(next.map(|text| (text, listing)))
    });
    let all = stream::iter(first.map(anyhow::Ok)).chain(rest);
    let json = [(header::CONTENT_TYPE, "application/json")];
    Ok((json, Body::from_stream(all)))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ScopeName {
    Global,
    Team,
    /// Always the caller: a request cannot name another user, and a token has none.
    User,
}

pub(super) fn scope(
    name: ScopeName,
    team_id: Option<Uuid>,
    caller: &Principal,
) -> Result<Scope, ApiError> {
    match (name, team_id) {
        (ScopeName::Global, None) => Ok(Scope::Global),
        (ScopeName::Team, Some(id)) => Ok(Scope::Team(id)),
        (ScopeName::User, None) => {
            let user = caller.user_id().ok_or(ApiError::NotInArea)?;
            Ok(Scope::User(user))
        }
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
    user: Principal,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let scope = scope(new.scope, new.team_id, &user)?;
    let name = name(&new.name)?;
    new.value.check()?;
    let mut tx = state.pool.begin().await.context("cannot create a secret")?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    secrets::require_writer(&mut tx, &actor, scope).await?;
    if new.required {
        may_set_required(&actor, scope)?;
    }
    may_set_variable(&actor, scope, &new.value.meta())?;
    state.activity_limit.change(actor.id(), Instant::now())?;
    let secret = secrets::insert(
        &mut tx,
        &state.secrets,
        scope,
        &name,
        new.required,
        &new.value,
        &actor,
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
    /// Which state the change was made from. Without it, whatever is there is
    /// replaced.
    version: Option<String>,
}

pub async fn update(
    State(state): State<AppState>,
    user: Principal,
    Id(id): Id,
    ApiJson(change): ApiJson<Change>,
) -> Result<StatusCode, ApiError> {
    let scope_name = change.scope.or(change.team_id.map(|_| ScopeName::Team));
    let scope = scope_name
        .map(|scope_name| scope(scope_name, change.team_id, &user))
        .transpose()?;
    let name = name(&change.name)?;
    if let Some(value) = &change.value {
        value.check()?;
    }
    let mut tx = state.pool.begin().await.context("cannot change a secret")?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    let old = secrets::find_for_change(&mut tx, &actor, id).await?;
    if scope.is_some_and(|scope| scope != old.scope) {
        return Err(ApiError::Conflict("a secret's scope cannot change".into()));
    }
    if change.value.as_ref().is_some_and(|v| v.kind() != old.kind) {
        return Err(ApiError::Conflict("a secret's kind cannot change".into()));
    }
    if let Some(given) = &change.version {
        check_version(given, &old.version.to_string())?;
    }
    let required = change.required.unwrap_or(old.required);
    if required != old.required {
        may_set_required(&actor, old.scope)?;
    }
    let value = change.value.as_ref();
    let meta = value.map_or_else(|| old.meta.clone(), SecretValue::meta);
    if value.is_some() {
        may_set_variable(&actor, old.scope, &old.meta)?;
        may_set_variable(&actor, old.scope, &meta)?;
        // People get a required secret without choosing it, so what it is for
        // was an admin's decision.
        let is_for_other = ["variable", "host"]
            .iter()
            .any(|of| meta[of] != old.meta[of]);
        if old.required && is_for_other && !actor.is_admin() {
            return Err(ApiError::Refused(
                "an admin must change the variable or host of a required secret".into(),
            ));
        }
    }
    if value.is_none() && name == old.name && required == old.required {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(actor.id(), Instant::now())?;
    secrets::update(
        &mut tx,
        &state.secrets,
        &old,
        &name,
        required,
        value,
        &actor,
    )
    .await?;
    let new = SecretView {
        name,
        required,
        meta,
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
    user: Principal,
    Id(id): Id,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot delete a secret")?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    let secret = secrets::find_for_change(&mut tx, &actor, id).await?;
    if let Some(given) = Seen::version(seen) {
        check_version(&given, &secret.version.to_string())?;
    }
    state.activity_limit.change(actor.id(), Instant::now())?;
    secrets::delete(&mut tx, id).await?;
    let detail = values(&secret);
    activity::record(&mut tx, entry(actor, "delete_secret", &secret, detail)).await?;
    tx.commit().await.context("cannot delete a secret")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether `actor` may say if a secret there is required, given that they may
/// change it.
fn may_set_required(actor: &Principal, scope: Scope) -> Result<(), ApiError> {
    if matches!(scope, Scope::User(_)) {
        return Err(ApiError::Invalid(
            "required is only for global and team secrets".into(),
        ));
    }
    if !actor.is_admin() {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

/// Whether `actor` may give a secret there a value with this metadata, or
/// replace one, given that they may change it. A shared variable that makes
/// programs run code would let a team's manager into its members' systems, so
/// a manager sets only those known to be harmless.
fn may_set_variable(actor: &Principal, scope: Scope, meta: &Value) -> Result<(), ApiError> {
    let Some(variable) = meta["variable"].as_str() else {
        return Ok(());
    };
    let is_own = matches!(scope, Scope::User(_));
    if is_own || actor.is_admin() || variable_rule(variable) == VariableRule::Anyone {
        return Ok(());
    }
    Err(ApiError::Refused(format!(
        "an admin must set the variable {variable}: a team's manager may set only names that end \
         in {}, and none that a known tool acts on; an admin can set any other name",
        CREDENTIAL_ENDINGS.join(", ")
    )))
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
        "version": secret.version.to_string(),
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
        "meta": secret.meta,
        "required": secret.required,
    })
}

/// The entry for something `actor` did to `secret`. Admins read the log, and
/// what users call their own secrets is not for them: for those `detail` is
/// dropped, and only the kind is kept.
fn entry(actor: Principal, action: &'static str, secret: &SecretView, detail: Value) -> Entry {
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
