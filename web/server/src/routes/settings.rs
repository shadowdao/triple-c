//! Settings for Claude Code: an admin's for everybody, and people's own for all
//! their systems or for one. Each answer also says what applies, as terminals
//! get it. Each change and its activity entry share a transaction.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::extract::{ApiJson, Id};
use super::systems::check_version;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::error::ApiError;
use crate::settings::{self, Everybody, Key, Levels, Mode, Saved, Values, Whose};
use crate::systems::{self, SystemId};
use crate::AppState;

/// Whether users can change what an admin set.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Rule {
    Default,
    Enforced,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ruled {
    value: Value,
    mode: Rule,
}

pub async fn of_everybody(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let levels = settings::find(&state.pool, None, None).await?;
    let everybody = &levels.everybody.set;
    Ok(Json(json!({
        "settings": ruled(everybody),
        "max_permission_mode": everybody.max_permission_mode,
        "version": levels.everybody.version.to_string(),
        "effective": levels.effective(),
    })))
}

/// Each with its value and rule, `null` if it is not set.
fn ruled(everybody: &Everybody) -> Map<String, Value> {
    let mut map = everybody.values.to_map();
    let enforced: Vec<Value> = everybody.enforced.iter().map(|key| json!(key)).collect();
    for (name, value) in &mut map {
        if !value.is_null() {
            let is_enforced = enforced.iter().any(|key| key == name);
            let mode = if is_enforced {
                Rule::Enforced
            } else {
                Rule::Default
            };
            *value = json!({ "value": value.take(), "mode": mode });
        }
    }
    map
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForEverybody {
    settings: Map<String, Value>,
    /// `null` for no limit. It cannot be left out.
    #[serde(deserialize_with = "Option::deserialize")]
    max_permission_mode: Option<Mode>,
    /// The one that the change was made from. Without it nothing is compared.
    version: Option<String>,
}

impl ForEverybody {
    fn checked(self) -> Result<Everybody, ApiError> {
        let mut values = Map::new();
        let mut enforced = Vec::new();
        for (name, given) in self.settings {
            let given: Option<Ruled> = serde_json::from_value(given).map_err(|_| {
                let known = Values::default().to_map().contains_key(&name);
                ApiError::Invalid(match known {
                    true => format!("{name} must be null, or have a value and a mode"),
                    false => "settings has one that does not exist".into(),
                })
            })?;
            if given
                .as_ref()
                .is_some_and(|given| given.mode == Rule::Enforced)
            {
                enforced.push(name.clone());
            }
            values.insert(name, given.map_or(Value::Null, |given| given.value));
        }
        let everybody = Everybody {
            values: Values::from_map(values)?,
            // Those there are, since the values were read.
            enforced: enforced
                .into_iter()
                .map(|name| serde_json::from_value::<Key>(name.into()))
                .collect::<Result<_, _>>()
                .context("cannot read the name of a setting")?,
            max_permission_mode: self.max_permission_mode,
        };
        everybody.checked()
    }
}

pub async fn set_for_everybody(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(mut new): ApiJson<ForEverybody>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change the settings of everybody";
    let version = new.version.take();
    let new = new.checked()?;
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id, Instant::now())?;
    settings::lock_everybody(&mut tx).await?;
    let old = settings::find(&mut *tx, None, None).await?.everybody;
    if let Some(given) = version {
        check_version(&given, &old.version.to_string())?;
    }
    if old.set == new {
        return Ok(StatusCode::NO_CONTENT);
    }
    settings::save_everybody(&mut tx, &new).await?;
    let entry = Entry {
        actor: admin.into(),
        action: "set_settings",
        target: Some(Target {
            kind: "settings",
            id: None,
            label: "everybody".into(),
        }),
        result: Outcome::Ok,
        detail: json!({ "old": logged(&old.set), "new": logged(&new) }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Those that are set, without what the instructions say.
fn logged(everybody: &Everybody) -> Value {
    let mut map = ruled(everybody);
    map.retain(|_, value| !value.is_null());
    if let Some(instructions) = map.get_mut("instructions") {
        let text = everybody.values.instructions.as_deref();
        instructions["value"] = hidden(text.unwrap_or_default());
    }
    json!({ "settings": map, "max_permission_mode": everybody.max_permission_mode })
}

fn hidden(text: &str) -> Value {
    format!("{} characters", text.chars().count()).into()
}

pub async fn mine(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let levels = settings::find(&state.pool, Some(user.id), None).await?;
    Ok(Json(own(levels, |levels| &mut levels.user)))
}

pub async fn of_system(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    let system = systems::find(&state.pool, &user, SystemId(id)).await?;
    let levels = settings::find(&state.pool, Some(user.id), Some(system.id)).await?;
    Ok(Json(own(levels, |levels| &mut levels.system)))
}

/// `level` is what somebody can change there. `inherited` is what would apply if
/// nothing were set at it.
fn own(mut levels: Levels, level: fn(&mut Levels) -> &mut Saved<Values>) -> Value {
    let effective = levels.effective();
    let saved = std::mem::take(level(&mut levels));
    json!({
        "settings": saved.set,
        "version": saved.version.to_string(),
        "effective": effective,
        "inherited": levels.effective(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Own {
    settings: Map<String, Value>,
    /// The one that the change was made from. Without it nothing is compared.
    version: Option<String>,
}

pub async fn set_mine(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(new): ApiJson<Own>,
) -> Result<StatusCode, ApiError> {
    change(&state, &user, None, new).await
}

pub async fn set_for_system(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(new): ApiJson<Own>,
) -> Result<StatusCode, ApiError> {
    change(&state, &user, Some(SystemId(id)), new).await
}

/// Replaces what the user set for this system of theirs, or for all if there is
/// none.
async fn change(
    state: &AppState,
    user: &CurrentUser,
    system: Option<SystemId>,
    new: Own,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change settings";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, user, Access::SignedIn, None).await?;
    let system = match system {
        Some(id) => {
            let system = systems::find(&mut *tx, &user, id).await?;
            systems::lock(&mut tx, system.id).await?;
            Some(system)
        }
        None => None,
    };
    let values = Values::from_map(new.settings)?;
    state.activity_limit.change(user.id, Instant::now())?;
    let id = system.as_ref().map(|system| system.id);
    let levels = settings::find(&mut *tx, Some(user.id), id).await?;
    let old = match id {
        Some(_) => levels.system,
        None => levels.user,
    };
    if let Some(given) = new.version {
        check_version(&given, &old.version.to_string())?;
    }
    if old.set == values {
        return Ok(StatusCode::NO_CONTENT);
    }
    levels.everybody.set.check_change(&old.set, &values)?;
    let whose = id.map_or(Whose::User(user.id), Whose::System);
    settings::save(&mut tx, whose, &values).await?;
    // Admins read the log. How somebody works is not for them, but for how much
    // Claude Code may do.
    let (before, after) = (old.set.to_map(), values.to_map());
    let changed = before
        .iter()
        .filter(|(name, value)| after[*name] != **value);
    let changed: Vec<&String> = changed.map(|(name, _)| name).collect();
    let target = system.map(|system| system.target());
    let entry = Entry {
        target: Some(target.unwrap_or_else(|| Target {
            kind: "settings",
            id: None,
            label: "a user's own settings".into(),
        })),
        actor: user.into(),
        action: "set_settings",
        result: Outcome::Ok,
        detail: json!({ "changed": changed, "permission_mode": values.permission_mode }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
