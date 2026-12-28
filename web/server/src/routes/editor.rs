//! Who may use the editor of their systems: see [`crate::editor`].

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use anyhow::Context;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::extract::{check_text, parameters, ApiJson, Seen};
use super::systems::{check_version, version};
use super::teams::MAX_GROUP;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change, Access, CurrentUser};
use crate::editor::{self, Rule};
use crate::error::ApiError;
use crate::{limits, users, AppState};

/// The rules, and the groups that users have, to choose from. Without addresses for ports
/// nobody has an editor, whatever the rules say.
pub async fn rules(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let groups = limits::groups(&state.pool).await?.into_iter();
    // An admin has named some of them there.
    let names: HashMap<_, _> = groups
        .filter_map(|group| Some((group.oidc_group, group.limits.name?)))
        .collect();
    let mut everybody = Value::Null;
    let mut groups = Vec::new();
    for (group, rule) in editor::rules(&state.pool).await? {
        let mut shown = json!(rule);
        shown["version"] = version(&Some(rule)).into();
        match group {
            None => everybody = shown,
            Some(group) => {
                shown["name"] = json!(names.get(&group));
                shown["group"] = group.into();
                groups.push(shown);
            }
        }
    }
    let users = users::list(&state.pool).await?;
    let known: BTreeSet<&String> = users.iter().flat_map(|user| &user.groups).collect();
    Ok(Json(json!({
        "has_ports": state.config.ports_domain.is_some(),
        "everybody": everybody,
        "groups": groups,
        "known_groups": known,
        "version_of_none": version(&None::<Rule>),
    })))
}

/// A [`Rule`], and which state the change was made from. Without that, whatever is there is
/// replaced.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    allowed: bool,
    version: Option<String>,
}

/// The group that the query names: see `limits.rs`.
fn group(query: Option<String>) -> Result<String, ApiError> {
    let group = parameters(query).remove("group").unwrap_or_default();
    check_text("group", &group, MAX_GROUP)?;
    Ok(group)
}

pub async fn set_everybody(
    State(state): State<AppState>,
    admin: CurrentUser,
    ApiJson(Fields { allowed, version }): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    set(&state, &admin, None, Some(Rule { allowed }), version).await
}

pub async fn set_group(
    State(state): State<AppState>,
    admin: CurrentUser,
    RawQuery(query): RawQuery,
    ApiJson(Fields { allowed, version }): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    let group = Some(group(query)?);
    set(&state, &admin, group, Some(Rule { allowed }), version).await
}

pub async fn remove_group(
    State(state): State<AppState>,
    admin: CurrentUser,
    RawQuery(query): RawQuery,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    let group = Some(group(query)?);
    set(&state, &admin, group, None, Seen::version(seen)).await
}

/// Sets or removes a rule, and records that. The same as before is no change. It counts within
/// 10 seconds, also for an editor that is open.
async fn set(
    state: &AppState,
    admin: &CurrentUser,
    group: Option<String>,
    new: Option<Rule>,
    seen: Option<String>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a rule for the editor";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change(&mut tx, admin, Access::Admin, None).await?;
    let old = editor::rule_for_update(&mut tx, group.as_deref()).await?;
    if let Some(seen) = seen {
        check_version(&seen, &version(&old))?;
    }
    if old == new {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(admin.id, Instant::now())?;
    match (new, &group) {
        (Some(new), group) => editor::save_rule(&mut tx, group.as_deref(), new).await?,
        (None, Some(group)) => editor::remove_rule(&mut tx, group).await?,
        (None, None) => return Err(anyhow::anyhow!("there has to be one for everybody").into()),
    }
    let entry = Entry {
        actor: admin.into(),
        action: "set_editor",
        target: Some(Target {
            kind: if group.is_some() { "group" } else { "editor" },
            id: None,
            label: group.unwrap_or_else(|| "everybody".into()),
        }),
        result: Outcome::Ok,
        detail: json!({ "old": old, "new": new }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
