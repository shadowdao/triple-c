//! Only these backends: an admin says it for everybody, for groups and for users, and
//! everybody sees what holds for them. Each change and its activity entry share a transaction.

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use anyhow::Context;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{check_text, name, parameters, present, ApiJson, Seen};
use super::systems::{check_version, version};
use super::teams::MAX_GROUP;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, Access, Area, CurrentUser, Principal};
use crate::backends::rules::{self, Allowed, Listed, Rule, Whom, MOST_NAMED};
use crate::error::ApiError;
use crate::users;
use crate::AppState;

/// What holds for the caller beside the shared backends, of which `GET /api/backends` says it.
pub async fn mine(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Allowed>, ApiError> {
    Ok(Json(rules::of(&state.pool, user.id).await?))
}

/// All rules, and the groups that users have, to choose from. What users are called and which
/// groups they have is kept from a token that may not read the area `users`.
pub async fn list(
    State(state): State<AppState>,
    admin: Principal,
) -> Result<Json<Value>, ApiError> {
    let listed = rules::list(&state.pool).await?;
    let (mut labels, mut known) = (HashMap::new(), BTreeSet::new());
    if admin.may_read(Area::Users) {
        for user in users::list(&state.pool).await? {
            labels.insert(user.id, user.label());
            known.extend(user.groups);
        }
    }
    let shown = listed.iter().map(|one| shown(one, &labels));
    Ok(Json(json!({
        "rules": shown.collect::<Vec<_>>(),
        "known_groups": known,
        // For whoever makes a rule where there is none, and must not replace one that was
        // made meanwhile.
        "version_of_none": version(&None::<&Rule>),
    })))
}

fn shown(listed: &Listed, labels: &HashMap<Uuid, String>) -> Value {
    let mut shown = json!(listed.rule);
    shown["group"] = json!(listed.oidc_group);
    shown["user"] = json!(listed.user_id);
    shown["label"] = json!(listed.user_id.and_then(|id| labels.get(&id)));
    shown["version"] = version(&Some(&listed.rule)).into();
    shown
}

/// Whom the query names, with exactly one of `group`, `user` and `everybody`. It has to be
/// said for everybody too: a name with a mistake in it must not become that. The group is not
/// in the path, since it can hold any character, and is kept exactly as given.
fn whom(query: Option<String>) -> Result<Whom, ApiError> {
    let mut given = parameters(query);
    let found = (
        given.remove("group"),
        given.remove("user"),
        given.remove("everybody"),
    );
    match found {
        (Some(group), None, None) if given.is_empty() => {
            check_text("group", &group, MAX_GROUP)?;
            Ok(Whom::Group(group))
        }
        (None, Some(user), None) if given.is_empty() => {
            let user = Uuid::parse_str(&user);
            let user = user.map_err(|_| ApiError::Invalid("user must be an ID".into()))?;
            Ok(Whom::User(user))
        }
        (None, None, Some(all)) if given.is_empty() && all.is_empty() => Ok(Whom::Everybody),
        _ => Err(ApiError::Invalid(
            "the address must end with ?everybody, ?group= or ?user=".into(),
        )),
    }
}

/// All of it: whoever forgot something would allow or forbid it without meaning to.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    /// Has to be there for a group, and is for nothing else.
    #[serde(default, deserialize_with = "present")]
    name: Option<Option<String>>,
    backends: Vec<Uuid>,
    own_backends: bool,
    own_keys: bool,
    claude_login: bool,
    /// The one that the change was made from. Without it, whatever is there is replaced.
    version: Option<String>,
}

impl Fields {
    fn into_rule(self, whom: &Whom) -> Result<Rule, ApiError> {
        let called = match (whom, self.name) {
            (Whom::Group(_), None) => {
                return Err(ApiError::Invalid(
                    "name must be given for a group, and is null if there is none".into(),
                ))
            }
            (Whom::Group(_), Some(called)) => called.filter(|called| !called.trim().is_empty()),
            (_, None | Some(None)) => None,
            (_, Some(Some(_))) => {
                return Err(ApiError::Invalid("name is only for a group".into()));
            }
        };
        let mut backends = self.backends;
        backends.sort_unstable();
        backends.dedup();
        if backends.len() > MOST_NAMED {
            return Err(ApiError::Invalid(format!(
                "backends can have {MOST_NAMED} at most"
            )));
        }
        Ok(Rule {
            name: called.as_deref().map(name).transpose()?,
            backends,
            own_backends: self.own_backends,
            own_keys: self.own_keys,
            claude_login: self.claude_login,
        })
    }
}

pub async fn set(
    State(state): State<AppState>,
    admin: Principal,
    RawQuery(query): RawQuery,
    ApiJson(mut new): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    let (whom, seen) = (whom(query)?, new.version.take());
    let new = new.into_rule(&whom)?;
    change(&state, &admin, whom, Some(new), seen).await
}

/// Other rules count for them again, or none.
pub async fn remove(
    State(state): State<AppState>,
    admin: Principal,
    RawQuery(query): RawQuery,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    change(&state, &admin, whom(query)?, None, Seen::version(seen)).await
}

/// Sets or removes a rule, and records that. The same as before is no change.
async fn change(
    state: &AppState,
    admin: &Principal,
    whom: Whom,
    new: Option<Rule>,
    seen: Option<String>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a rule for backends";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = match whom {
        Whom::User(id) => Some(id),
        Whom::Everybody | Whom::Group(_) => None,
    };
    let admin = authorize_change_in_area(&mut tx, admin, Access::Admin, user).await?;
    let mut target = Target {
        kind: "backend_rule",
        id: None,
        label: "everybody".into(),
    };
    if let Some(id) = user {
        let Some(user) = users::find_for_update(&mut tx, id).await? else {
            state.activity_limit.change(admin.id(), Instant::now())?;
            return Err(ApiError::NotFound);
        };
        (target.kind, target.id, target.label) = ("user", Some(id), user.label());
    }
    if let Some(new) = &new {
        // Which one it is may not be for a token to know.
        if !rules::are_shared(&mut tx, &new.backends).await? {
            return Err(ApiError::Invalid(
                "backends has one that does not exist or is somebody's own".into(),
            ));
        }
    }
    let old = rules::find_for_update(&mut tx, &whom).await?;
    if let Some(seen) = seen {
        check_version(&seen, &version(&old))?;
    }
    if old == new {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(admin.id(), Instant::now())?;
    match &new {
        Some(new) => rules::save(&mut tx, &whom, new).await?,
        None => rules::remove(&mut tx, &whom).await?,
    }
    let mut detail = json!({ "old": old, "new": new });
    if let Whom::Group(group) = whom {
        let called = new.or(old).and_then(|rule| rule.name);
        (target.kind, target.label) = ("group", called.unwrap_or_else(|| group.clone()));
        detail["group"] = group.into();
    }
    let entry = Entry {
        actor: admin.into(),
        action: "set_backend_rule",
        target: Some(target),
        result: Outcome::Ok,
        detail,
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}
