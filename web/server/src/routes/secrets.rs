//! Secrets: listing them, and changing them. Values are received, and no error or
//! activity entry holds one. The list alone has those that are visible, for whoever may
//! use them. Each change and its
//! activity entry share a transaction, which locks the user, then the team,
//! then the secret.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::time::Instant;

use anyhow::Context;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use chrono::Utc;
use futures_util::{stream, StreamExt};
use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::extract::{name_of, ApiJson, Id, Seen};
use super::systems::check_version;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, Access, Principal};
use crate::error::ApiError;
use crate::memory::NoPlace;
use crate::secrets::{
    self, variable_rule, Listed, Scope, SecretStore, SecretValue, SecretView, Terms, VariableRule,
    CREDENTIAL_ENDINGS, MAX_OWN, MAX_VARIABLE,
};
use crate::ssh_keys::{self, NotRead, Wanted};
use crate::teams::{self, TeamView};
use crate::{injection, AppState};

/// How many secrets of a list are read at once.
const PAGE: usize = 100;
/// A part of a list is sent once it is as long as this. One with a visible value makes it
/// up to 24 KiB longer, and an SSH key with its hosts about half of that. One that was chosen
/// for others adds as much again for each different choice, at most 20 times.
const PART: usize = 64 * 1024;
/// The most variables that can be added at once: as many as somebody may have.
const MOST_AT_ONCE: usize = MAX_OWN as usize;

/// The longest name of a secret: each variable can be one.
const MAX_NAME: usize = MAX_VARIABLE;

/// Who asked for a list, and how far it has got.
struct Listing {
    state: AppState,
    user: Principal,
    teams: Vec<TeamView>,
    /// Those that were read and not sent yet.
    waiting: VecDeque<Listed>,
    last: Option<SecretView>,
    has_begun: bool,
    /// Whether there is nothing more to read.
    is_read: bool,
    is_done: bool,
}

impl Listing {
    /// The next part of the list as JSON, or `None` after its end.
    async fn next(&mut self) -> anyhow::Result<Option<String>> {
        if self.is_done {
            return Ok(None);
        }
        if self.waiting.is_empty() && !self.is_read {
            let (user, last) = (&self.user, self.last.as_ref());
            let (pool, count) = (&self.state.pool, PAGE as i64);
            let page = secrets::for_user(pool, user, &self.teams, last, count, Utc::now()).await?;
            self.is_read = page.len() < PAGE;
            self.last = page.last().map(|listed| listed.secret.clone());
            self.waiting = page.into();
        }
        let mut text = String::new();
        while text.len() < PART {
            let Some(listed) = self.waiting.pop_front() else {
                break;
            };
            text.push(if self.has_begun { ',' } else { '[' });
            self.has_begun = true;
            text.push_str(&self.shown(&listed).await?.to_string());
        }
        if self.waiting.is_empty() && self.is_read {
            self.is_done = true;
            text.push_str(if self.has_begun { "]" } else { "[]" });
        }
        Ok(Some(text))
    }

    /// What whoever asked sees of it: the value too, if it is visible and they may use
    /// the secret.
    async fn shown(&self, listed: &Listed) -> anyhow::Result<Value> {
        let secret = &listed.secret;
        let mut shown = shown(secret);
        shown["can_use"] = listed.can_use.into();
        shown["systems"] = json!(listed.systems);
        if secret.kind == "ssh_key" {
            shown["chosen_for"] = self.outgrown(listed).await?;
        }
        if secret.terms.visible && listed.can_use {
            let found = self.state.secrets.visible(secret.id, secret.version).await;
            shown["value"] = match found {
                Ok(Some(SecretValue::Env { value, .. })) => value.as_str().into(),
                // It was changed since it was read.
                Ok(_) => Value::Null,
                Err(error) if error.is::<sqlx::Error>() => return Err(error),
                Err(error) => {
                    tracing::warn!("a visible value is not shown: {error:#}");
                    Value::Null
                }
            };
        }
        Ok(shown)
    }

    /// On which systems of whoever asked a shared SSH key has to be chosen again, and which
    /// servers it was chosen for. Its metadata has those of now.
    async fn outgrown(&self, listed: &Listed) -> anyhow::Result<Value> {
        let secret = &listed.secret;
        let user = self.user.user_id().filter(|_| listed.can_use);
        let Some(user) = user.filter(|_| !listed.systems.is_empty()) else {
            return Ok(json!([]));
        };
        let choices = secrets::choices(&self.state.pool, user, secret.id).await?;
        let each = choices.into_iter().filter_map(|(then, systems)| {
            let mut then = injection::outgrown(secret, then.as_ref())?;
            then["systems"] = json!(systems);
            Some(then)
        });
        Ok(each.collect())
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
        waiting: VecDeque::new(),
        last: None,
        has_begun: false,
        is_read: false,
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
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    on_all_systems: bool,
    /// This or the next.
    value: Option<SecretValue>,
    ssh_key: Option<ssh_keys::Given>,
}

/// Reads or makes the key. Before the database is asked for anything: it takes a while, and
/// there are few connections.
async fn read_ssh_key(
    state: &AppState,
    user: &Principal,
    given: ssh_keys::Given,
) -> Result<Wanted, ApiError> {
    if given.is_to_be_read() {
        state.activity_limit.unlock(user.id(), Instant::now())?;
    }
    let read = given.read(&state.ssh_keys, user.id()).await;
    read.map_err(|why| match why {
        NotRead::Refused(error) => error,
        NotRead::NoPlace(NoPlace::OfUser) => {
            ApiError::Busy("another SSH key of yours is being read: try again in a moment")
        }
        NotRead::NoPlace(NoPlace::AtAll) => {
            state.hub.full().note("SSH keys that are read");
            ApiError::Full
        }
    })
}

/// Whoever it is now, if they may add a secret there.
async fn may_create(
    tx: &mut Transaction<'_, Postgres>,
    user: &Principal,
    scope: Scope,
    required: bool,
) -> Result<Principal, ApiError> {
    let actor = authorize_change_in_area(tx, user, Access::SignedIn, None).await?;
    secrets::require_writer(tx, &actor, scope).await?;
    if required {
        may_set_required(&actor, scope)?;
    }
    Ok(actor)
}

fn one_of_both() -> ApiError {
    ApiError::Invalid("a secret has either a value or an ssh_key".into())
}

pub async fn create(
    State(state): State<AppState>,
    user: Principal,
    ApiJson(new): ApiJson<New>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let scope = scope(new.scope, new.team_id, &user)?;
    let name = name_of(&new.name, MAX_NAME)?;
    let value = match (new.value, new.ssh_key) {
        (Some(value), None) => value,
        (None, Some(given)) => {
            // Before the key is read, which takes a while, and again when it is saved.
            let mut tx = state.pool.begin().await.context("cannot create a secret")?;
            may_create(&mut tx, &user, scope, new.required).await?;
            drop(tx);
            let key = read_ssh_key(&state, &user, given).await?.whole()?;
            SecretValue::SshKey(Box::new(key))
        }
        _ => return Err(one_of_both()),
    };
    value.check()?;
    let terms = Terms {
        required: new.required,
        visible: new.visible,
        on_all_systems: new.on_all_systems,
    };
    terms.check(scope, value.kind(), Some(&value))?;
    let mut tx = state.pool.begin().await.context("cannot create a secret")?;
    let actor = may_create(&mut tx, &user, scope, terms.required).await?;
    may_set_variable(&actor, scope, &value.meta())?;
    state.activity_limit.change(actor.id(), Instant::now())?;
    let secret =
        secrets::insert(&mut tx, &state.secrets, scope, &name, terms, &value, &actor).await?;
    check_on_all(&mut tx, scope, terms).await?;
    let detail = values(&secret);
    activity::record(&mut tx, entry(actor, "create_secret", &secret, detail)).await?;
    tx.commit().await.context("cannot create a secret")?;
    Ok((StatusCode::CREATED, Json(shown(&secret))))
}

/// Fails if the secret that was just saved there is on all systems and in the way of
/// another that is.
async fn check_on_all(
    tx: &mut Transaction<'_, Postgres>,
    scope: Scope,
    terms: Terms,
) -> Result<(), ApiError> {
    match scope {
        Scope::User(owner) if terms.on_all_systems => injection::check_on_all(tx, owner).await,
        _ => Ok(()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Variable {
    variable: String,
    value: Zeroizing<String>,
}

/// Several variables, whose names are also those of the secrets.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Several {
    scope: ScopeName,
    team_id: Option<Uuid>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    on_all_systems: bool,
    #[serde(deserialize_with = "one_too_many")]
    variables: Vec<Variable>,
}

/// Keeps no more than one above [`MOST_AT_ONCE`], which is enough to refuse them: many
/// short ones would take more memory than is counted for a body.
fn one_too_many<'de, D: Deserializer<'de>>(list: D) -> Result<Vec<Variable>, D::Error> {
    struct Bounded;
    impl<'de> Visitor<'de> for Bounded {
        type Value = Vec<Variable>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list of variables")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Self::Value, A::Error> {
            let mut kept = Vec::new();
            while kept.len() <= MOST_AT_ONCE {
                match list.next_element()? {
                    Some(one) => kept.push(one),
                    None => return Ok(kept),
                }
            }
            while list.next_element::<IgnoredAny>()?.is_some() {}
            Ok(kept)
        }
    }
    list.deserialize_seq(Bounded)
}

/// Adds all of them or none. That is one change, with one entry: one for each would let
/// nobody add more than 30.
pub async fn create_several(
    State(state): State<AppState>,
    user: Principal,
    ApiJson(new): ApiJson<Several>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let context = "cannot create several secrets";
    let scope = scope(new.scope, new.team_id, &user)?;
    let terms = Terms {
        required: new.required,
        visible: new.visible,
        on_all_systems: new.on_all_systems,
    };
    let given = checked(new.variables, scope, terms)?;
    let mut tx = state.pool.begin().await.context(context)?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    secrets::require_writer(&mut tx, &actor, scope).await?;
    if terms.required {
        may_set_required(&actor, scope)?;
    }
    let names: Vec<&str> = given.iter().map(|(name, _)| name.as_str()).collect();
    may_set_variables(&actor, scope, &names)?;
    state.activity_limit.change(actor.id(), Instant::now())?;
    let store = &state.secrets;
    let added = secrets::insert_several(&mut tx, store, scope, terms, &given, &actor).await?;
    check_on_all(&mut tx, scope, terms).await?;
    activity::record(&mut tx, entry_of_several(actor, scope, terms, &added)).await?;
    tx.commit().await.context(context)?;
    let added = added.iter().map(shown).collect();
    Ok((StatusCode::CREATED, Json(added)))
}

/// The variables with their names, if all of them will do. An error says which one does
/// not by its number: what is there instead of a name can be a part of a value.
fn checked(
    variables: Vec<Variable>,
    scope: Scope,
    terms: Terms,
) -> Result<Vec<(String, SecretValue)>, ApiError> {
    if variables.is_empty() || variables.len() > MOST_AT_ONCE {
        return Err(ApiError::Invalid(format!(
            "variables must be at least one and at most {MOST_AT_ONCE}"
        )));
    }
    let mut names = HashSet::new();
    let mut checked = Vec::with_capacity(variables.len());
    for (index, Variable { variable, value }) in variables.into_iter().enumerate() {
        let name = variable.clone();
        let value = SecretValue::Env { variable, value };
        let upper = name.to_ascii_uppercase();
        let is_good = value
            .check()
            .and_then(|()| terms.check(scope, value.kind(), Some(&value)))
            // A terminal gets only one of them, whichever case they are written in.
            .and_then(|()| match names.contains(&upper) {
                true => Err(ApiError::Invalid(format!(
                    "the variable {upper} is there twice"
                ))),
                false => Ok(()),
            });
        is_good.map_err(|error| match error {
            ApiError::Invalid(reason) => {
                ApiError::Invalid(format!("number {}: {reason}", index + 1))
            }
            other => other,
        })?;
        names.insert(upper);
        checked.push((name, value));
    }
    Ok(checked)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: String,
    /// Stays as it is if absent, and so do the next three.
    required: Option<bool>,
    /// A hidden value becomes visible only together with a new one.
    visible: Option<bool>,
    on_all_systems: Option<bool>,
    value: Option<SecretValue>,
    /// A new key, other hosts, or both. What is left out stays.
    ssh_key: Option<ssh_keys::Given>,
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
    let name = name_of(&change.name, MAX_NAME)?;
    if change.value.is_some() && change.ssh_key.is_some() {
        return Err(one_of_both());
    }
    if let Some(value) = &change.value {
        value.check()?;
    }
    let ssh_key = match change.ssh_key {
        Some(given) => {
            // As in `create`.
            let mut tx = state.pool.begin().await.context("cannot change a secret")?;
            let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
            let old = secrets::find_for_change(&mut tx, &actor, id).await?;
            check_kind("ssh_key", &old)?;
            drop(tx);
            Some(read_ssh_key(&state, &user, given).await?)
        }
        None => None,
    };
    let mut tx = state.pool.begin().await.context("cannot change a secret")?;
    let actor = authorize_change_in_area(&mut tx, &user, Access::SignedIn, None).await?;
    let old = secrets::find_for_change(&mut tx, &actor, id).await?;
    if scope.is_some_and(|scope| scope != old.scope) {
        return Err(ApiError::Conflict("a secret's scope cannot change".into()));
    }
    let kind = change.value.as_ref().map(SecretValue::kind);
    let kind = kind.or(ssh_key.is_some().then_some("ssh_key"));
    if let Some(kind) = kind {
        check_kind(kind, &old)?;
    }
    if let Some(given) = &change.version {
        check_version(given, &old.version.to_string())?;
    }
    let terms = Terms {
        required: change.required.unwrap_or(old.terms.required),
        visible: change.visible.unwrap_or(old.terms.visible),
        on_all_systems: change.on_all_systems.unwrap_or(old.terms.on_all_systems),
    };
    let has_new_key = ssh_key.as_ref().is_some_and(|wanted| wanted.key.is_some());
    let ssh_key = match ssh_key {
        Some(wanted) => Some(changed_key(&state, &mut tx, &old, wanted).await?),
        None => None,
    };
    // The same hosts are no change, as long as the key stays.
    let ssh_key = ssh_key.filter(|key| has_new_key || key.meta() != old.meta);
    let value = change.value.or(ssh_key);
    let value = value.as_ref();
    let has_new_value = value.is_some_and(|value| value.kind() != "ssh_key") || has_new_key;
    terms.check(old.scope, &old.kind, value)?;
    if terms.required != old.terms.required {
        may_set_required(&actor, old.scope)?;
    }
    if terms.visible && !old.terms.visible && value.is_none() {
        return Err(ApiError::Invalid(
            "a hidden value becomes visible only when it is entered again".into(),
        ));
    }
    let meta = value.map_or_else(|| old.meta.clone(), SecretValue::meta);
    if value.is_some() {
        may_set_variable(&actor, old.scope, &old.meta)?;
        may_set_variable(&actor, old.scope, &meta)?;
        // People get a required secret without choosing it, so what it is for
        // was an admin's decision.
        let is_for_other = ["variable", "host", "hosts", "host_keys"]
            .iter()
            .any(|of| meta[of] != old.meta[of]);
        if old.terms.required && is_for_other && !actor.is_admin() {
            return Err(ApiError::Refused(
                "an admin must change the variable or host of a required secret".into(),
            ));
        }
    }
    if value.is_none() && name == old.name && terms == old.terms {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(actor.id(), Instant::now())?;
    secrets::update(&mut tx, &state.secrets, &old, &name, terms, value, &actor).await?;
    check_on_all(&mut tx, old.scope, terms).await?;
    let new = SecretView {
        name,
        terms,
        meta,
        ..old.clone()
    };
    let detail = json!({
        "old": values(&old),
        "new": values(&new),
        "value_changed": has_new_value,
    });
    activity::record(&mut tx, entry(actor, "update_secret", &new, detail)).await?;
    tx.commit().await.context("cannot change a secret")?;
    Ok(StatusCode::NO_CONTENT)
}

fn check_kind(kind: &str, old: &SecretView) -> Result<(), ApiError> {
    match kind == old.kind {
        true => Ok(()),
        false => Err(ApiError::Conflict("a secret's kind cannot change".into())),
    }
}

/// The SSH key that `old` is to be, with what stays of it.
async fn changed_key(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    old: &SecretView,
    wanted: Wanted,
) -> Result<SecretValue, ApiError> {
    let key =
        if wanted.leaves_something() {
            match state.secrets.get_for_change(tx, old.id).await {
                Ok(SecretValue::SshKey(key)) => wanted.instead_of(*key)?,
                Err(error) if error.is::<sqlx::Error>() => return Err(error.into()),
                Ok(_) | Err(_) => return Err(ApiError::Conflict(
                    "the key that is there cannot be read: enter a new one, its hosts and their \
                     keys"
                        .into(),
                )),
            }
        } else {
            wanted.whole()?
        };
    Ok(SecretValue::SshKey(Box::new(key)))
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

/// The entry for several that `actor` has added. As in [`entry`], what somebody calls
/// their own is not for admins.
fn entry_of_several(actor: Principal, scope: Scope, terms: Terms, added: &[SecretView]) -> Entry {
    let count = added.len();
    let (label, detail) = match scope {
        Scope::User(_) => (
            "a user's own secrets".into(),
            json!({ "kind": "env", "count": count }),
        ),
        Scope::Global | Scope::Team(_) => {
            let each = added.iter();
            let each = each.map(|secret| json!({ "id": secret.id, "name": secret.name }));
            let detail = json!({
                "scope": scope.name(),
                "team_id": scope.team_id(),
                "kind": "env",
                "required": terms.required,
                "visible": terms.visible,
                "secrets": each.collect::<Vec<_>>(),
            });
            let s = if count == 1 { "" } else { "s" };
            (format!("{count} shared variable{s}"), detail)
        }
    };
    Entry {
        actor: actor.into(),
        action: "create_secrets",
        target: Some(Target {
            kind: "secret",
            id: None,
            label,
        }),
        result: Outcome::Ok,
        detail,
    }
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
    let variable = meta["variable"].as_str();
    may_set_variables(actor, scope, variable.as_slice())
}

/// The same for several. The error names all that need an admin.
fn may_set_variables(actor: &Principal, scope: Scope, names: &[&str]) -> Result<(), ApiError> {
    if matches!(scope, Scope::User(_)) || actor.is_admin() {
        return Ok(());
    }
    let mut refused = names.to_vec();
    refused.retain(|name| variable_rule(name) != VariableRule::Anyone);
    if refused.is_empty() {
        return Ok(());
    }
    let s = if refused.len() == 1 { "" } else { "s" };
    Err(ApiError::Refused(format!(
        "an admin must set the variable{s} {}: a team's manager may set only names that end \
         in {}, and none that a known tool acts on; an admin can set any other name",
        refused.join(", "),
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
        "required": secret.terms.required,
        "visible": secret.terms.visible,
        "on_all_systems": secret.terms.on_all_systems,
        "version": secret.version.to_string(),
        "updated_at": secret.updated_at.to_rfc3339(),
        "can_manage": secret.can_manage,
    })
}

/// What an activity entry says a shared secret was.
fn values(secret: &SecretView) -> Value {
    let meta = match &*secret.kind {
        "ssh_key" => ssh_keys::for_activity(&secret.meta),
        _ => secret.meta.clone(),
    };
    json!({
        "scope": secret.scope.name(),
        "team_id": secret.scope.team_id(),
        "kind": secret.kind,
        "name": secret.name,
        "meta": meta,
        "required": secret.terms.required,
        "visible": secret.terms.visible,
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
