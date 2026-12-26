//! What users may have: an admin sets it, and everybody sees their own. Each
//! change and its activity entry share a transaction.

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use anyhow::Context;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::extract::{check_text, name, parameters, ApiJson, Id, Seen};
use super::systems::{check_version, version};
use super::teams::MAX_GROUP;
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, Access, Area, CurrentUser, Principal};
use crate::error::ApiError;
use crate::hub::MOST_PER_USER;
use crate::limits::{self, GroupLimits, Limits, Source, DEFAULT_SNAPSHOTS, MOST_SNAPSHOTS};
use crate::machines::{self, By};
use crate::users;
use crate::AppState;

/// The caller's own limits, and how much of them is taken.
pub async fn mine(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    let (limits, source) = limits::of_with_source(&state.pool, user.id).await?;
    let taken = machines::taken(&state.pool, By::Owner(user.id)).await?;
    Ok(Json(
        json!({ "limits": limits, "from": from(source), "use": taken }),
    ))
}

/// What holds for a user, and why. `version` is that of their own limits, also if
/// they have none. A token that may not read the area `users` gets no more than
/// their own: what holds by a group could be compared with what each group has.
pub async fn of_one(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
) -> Result<Json<Value>, ApiError> {
    if !users::exists(&state.pool, id).await? {
        return Err(ApiError::NotFound);
    }
    let (limits, source) = limits::of_with_source(&state.pool, id).await?;
    let own = (source == Source::User).then_some(&limits);
    let version = version(&own);
    Ok(Json(match admin.may_read(Area::Users) {
        true => json!({ "limits": limits, "from": from(source), "version": version }),
        false => json!({ "limits": own, "version": version }),
    }))
}

fn from(source: Source) -> Value {
    let (kind, groups) = match source {
        Source::User => ("user", Vec::new()),
        Source::Groups(groups) => ("groups", groups),
        Source::Everybody => ("everybody", Vec::new()),
    };
    json!({ "kind": kind, "groups": groups })
}

/// The default, the groups with limits, and the users who have limits of their
/// own. Also the groups that users have, to choose from. What users are called and
/// which groups they have is kept from a token that may not read the area `users`.
pub async fn list(
    State(state): State<AppState>,
    admin: Principal,
) -> Result<Json<Value>, ApiError> {
    let sees_users = admin.may_read(Area::Users);
    let rows = limits::list(&state.pool).await?;
    let mut default = None;
    let mut own: HashMap<Uuid, Limits> = HashMap::new();
    for row in rows {
        match row.user_id {
            Some(user) => drop(own.insert(user, row.limits)),
            None => default = Some(row.limits),
        }
    }
    let groups = limits::groups(&state.pool).await?;
    let groups = groups.iter().map(|group| {
        let mut shown = json!(group);
        shown["version"] = version(&Some(&group.limits)).into();
        shown
    });
    let groups: Vec<Value> = groups.collect();
    let default = default.map(|limits| with_version(&limits));
    let users = users::list(&state.pool).await?;
    let known: BTreeSet<&String> = match sees_users {
        true => users.iter().flat_map(|user| &user.groups).collect(),
        false => BTreeSet::new(),
    };
    let users: Vec<Value> = users
        .iter()
        .filter_map(|user| Some((user, own.get(&user.id)?)))
        .map(|(user, limits)| {
            let mut shown = with_version(limits);
            shown["user"] = json!(user.id);
            shown["label"] = json!(sees_users.then(|| user.label()));
            shown
        })
        .collect();
    Ok(Json(json!({
        "default": default,
        "groups": groups,
        "known_groups": known,
        "users": users,
        // For whoever sets limits where there are none, and must not replace any
        // that were set meanwhile.
        "version_of_none": version(&None::<&Limits>),
    })))
}

/// The limits, and the version of a state that has them.
fn with_version(limits: &Limits) -> Value {
    let mut shown = json!(limits);
    shown["version"] = version(&Some(limits)).into();
    shown
}

/// Limits as they were sent. Without `max_snapshots`, which older programs do not know,
/// the number that is there or applies now stays: nobody gets another by accident.
struct Sent<T> {
    limits: T,
    max_snapshots: Option<i32>,
}

/// A field that may be left out, but is not `null`.
fn number<'de, D: Deserializer<'de>>(from: D) -> Result<Option<i32>, D::Error> {
    i32::deserialize(from).map(Some)
}

/// [`Limits`], and which state the change was made from. Without that, whatever is
/// there is replaced.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    max_systems: i32,
    max_cores: i32,
    max_memory_mib: i32,
    max_data_gib: i32,
    #[serde(default, deserialize_with = "number")]
    max_snapshots: Option<i32>,
    #[serde(deserialize_with = "Option::deserialize")]
    sizes: Option<Vec<Uuid>>,
    version: Option<String>,
}

impl Fields {
    fn into_limits(self) -> Result<Sent<Limits>, ApiError> {
        let limits = checked(Limits {
            max_systems: self.max_systems,
            max_cores: self.max_cores,
            max_memory_mib: self.max_memory_mib,
            max_data_gib: self.max_data_gib,
            max_snapshots: self.max_snapshots.unwrap_or(DEFAULT_SNAPSHOTS),
            sizes: self.sizes,
        })?;
        Ok(Sent {
            limits,
            max_snapshots: self.max_snapshots,
        })
    }
}

pub async fn set_default(
    State(state): State<AppState>,
    admin: Principal,
    ApiJson(mut new): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    let seen = new.version.take();
    let new = new.into_limits()?;
    let context = "cannot change the limits";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    let target = Target {
        kind: "limits",
        id: None,
        label: "default".into(),
    };
    change(&state, &mut tx, admin, target, Some(new), seen).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
    ApiJson(mut new): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    let seen = new.version.take();
    of_user(&state, &admin, id, Some(new.into_limits()?), seen).await
}

/// The default is for the user again.
pub async fn remove(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    of_user(&state, &admin, id, None, Seen::version(seen)).await
}

/// [`Limits`] with the group's name. All of them have to be there, the name too:
/// whoever forgets it would take it away.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupFields {
    #[serde(deserialize_with = "Option::deserialize")]
    name: Option<String>,
    max_systems: i32,
    max_cores: i32,
    max_memory_mib: i32,
    max_data_gib: i32,
    #[serde(default, deserialize_with = "number")]
    max_snapshots: Option<i32>,
    #[serde(deserialize_with = "Option::deserialize")]
    sizes: Option<Vec<Uuid>>,
    version: Option<String>,
}

impl GroupFields {
    fn into_limits(self) -> Result<Sent<GroupLimits>, ApiError> {
        let given = self.name.filter(|name| !name.trim().is_empty());
        let limits = GroupLimits {
            name: given.as_deref().map(name).transpose()?,
            limits: checked(Limits {
                max_systems: self.max_systems,
                max_cores: self.max_cores,
                max_memory_mib: self.max_memory_mib,
                max_data_gib: self.max_data_gib,
                max_snapshots: self.max_snapshots.unwrap_or(DEFAULT_SNAPSHOTS),
                sizes: self.sizes,
            })?,
        };
        Ok(Sent {
            limits,
            max_snapshots: self.max_snapshots,
        })
    }
}

/// The group that the query names. It is not in the path, since it can hold any
/// character. As for a team it is kept exactly as given.
fn group(query: Option<String>) -> Result<String, ApiError> {
    let group = parameters(query).remove("group").unwrap_or_default();
    check_text("group", &group, MAX_GROUP)?;
    Ok(group)
}

pub async fn set_group(
    State(state): State<AppState>,
    admin: Principal,
    RawQuery(query): RawQuery,
    ApiJson(mut new): ApiJson<GroupFields>,
) -> Result<StatusCode, ApiError> {
    let (group, seen) = (group(query)?, new.version.take());
    of_group(&state, &admin, group, Some(new.into_limits()?), seen).await
}

/// Its members have other limits again: see [`limits::of`].
pub async fn remove_group(
    State(state): State<AppState>,
    admin: Principal,
    RawQuery(query): RawQuery,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    let seen = Seen::version(seen);
    of_group(&state, &admin, group(query)?, None, seen).await
}

/// Sets or removes the limits of `group`, and records that. The same as before
/// is no change.
async fn of_group(
    state: &AppState,
    admin: &Principal,
    group: String,
    new: Option<Sent<GroupLimits>>,
    seen: Option<String>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a group's limits";
    let mut tx = state.pool.begin().await.context(context)?;
    let admin = authorize_change_in_area(&mut tx, admin, Access::Admin, None).await?;
    check_sizes(&mut tx, new.as_ref().map(|new| &new.limits.limits)).await?;
    let old = limits::find_group_for_update(&mut tx, &group).await?;
    if let Some(seen) = seen {
        check_version(&seen, &version(&old))?;
    }
    let new = match new {
        Some(Sent {
            mut limits,
            max_snapshots: None,
        }) => {
            limits.limits.max_snapshots = match &old {
                Some(old) => old.limits.max_snapshots,
                None => limits::of_everybody(&mut *tx).await?.max_snapshots,
            };
            Some(limits)
        }
        sent => sent.map(|new| new.limits),
    };
    if old == new {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(admin.id(), Instant::now())?;
    match &new {
        Some(new) => limits::save_group(&mut tx, &group, new).await?,
        None => limits::remove_group(&mut tx, &group).await?,
    }
    let named = new.as_ref().or(old.as_ref());
    let label = named.and_then(|limits| limits.name.clone());
    let entry = Entry {
        actor: admin.into(),
        action: "set_limits",
        target: Some(Target {
            kind: "group",
            id: None,
            label: label.unwrap_or_else(|| group.clone()),
        }),
        result: Outcome::Ok,
        detail: json!({ "group": group, "old": old, "new": new }),
    };
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn of_user(
    state: &AppState,
    admin: &Principal,
    id: Uuid,
    new: Option<Sent<Limits>>,
    seen: Option<String>,
) -> Result<StatusCode, ApiError> {
    let context = "cannot change a user's limits";
    let mut tx = state.pool.begin().await.context(context)?;
    // Locks the user too: nothing is given to them meanwhile.
    let admin = authorize_change_in_area(&mut tx, admin, Access::Admin, Some(id)).await?;
    let Some(user) = users::find_for_update(&mut tx, id).await? else {
        state.activity_limit.change(admin.id(), Instant::now())?;
        return Err(ApiError::NotFound);
    };
    let target = Target {
        kind: "user",
        id: Some(id),
        label: user.label(),
    };
    change(state, &mut tx, admin, target, new, seen).await?;
    tx.commit().await.context(context)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sets or removes the limits of the user that `target` is, or the default if
/// it has no ID, and records that. The same as before is no change.
async fn change(
    state: &AppState,
    tx: &mut Transaction<'_, Postgres>,
    admin: Principal,
    target: Target,
    new: Option<Sent<Limits>>,
    seen: Option<String>,
) -> Result<(), ApiError> {
    check_sizes(tx, new.as_ref().map(|new| &new.limits)).await?;
    let old = limits::find_for_update(tx, target.id).await?;
    if let Some(seen) = seen {
        check_version(&seen, &version(&old))?;
    }
    let new = match new {
        Some(Sent {
            mut limits,
            max_snapshots: None,
        }) => {
            limits.max_snapshots = match (&old, target.id) {
                (Some(old), _) => old.max_snapshots,
                // What is saved can be read back, and would say which group they are in.
                (None, Some(user)) if admin.may_read(Area::Users) => {
                    limits::of(&mut **tx, user).await?.max_snapshots
                }
                (None, Some(_)) => limits::of_everybody(&mut **tx).await?.max_snapshots,
                (None, None) => limits.max_snapshots,
            };
            Some(limits)
        }
        sent => sent.map(|new| new.limits),
    };
    if old == new {
        return Ok(());
    }
    state.activity_limit.change(admin.id(), Instant::now())?;
    match (&new, target.id) {
        (Some(new), user) => limits::save(tx, user, new).await?,
        (None, Some(user)) => limits::remove(tx, user).await?,
        (None, None) => return Err(anyhow::anyhow!("there has to be a default").into()),
    }
    let entry = Entry {
        actor: admin.into(),
        action: "set_limits",
        target: Some(target),
        result: Outcome::Ok,
        detail: json!({ "old": old, "new": new }),
    };
    Ok(activity::record(tx, entry).await?)
}

async fn check_sizes(
    tx: &mut Transaction<'_, Postgres>,
    new: Option<&Limits>,
) -> Result<(), ApiError> {
    if let Some(sizes) = new.and_then(|new| new.sizes.as_ref()) {
        if !limits::are_sizes(tx, sizes).await? {
            return Err(ApiError::Invalid(
                "sizes has one that does not exist".into(),
            ));
        }
    }
    Ok(())
}

/// The limits, if they make sense, with each size once.
fn checked(mut limits: Limits) -> Result<Limits, ApiError> {
    // More systems of one user could not connect.
    let most = MOST_PER_USER as i32;
    if !(0..=most).contains(&limits.max_systems) {
        return Err(ApiError::Invalid(format!(
            "max_systems must be from 0 to {most}"
        )));
    }
    let others = [limits.max_cores, limits.max_memory_mib, limits.max_data_gib];
    if others.iter().any(|most| *most < 0) {
        return Err(ApiError::Invalid(
            "max_cores, max_memory_mib and max_data_gib must not be below 0".into(),
        ));
    }
    if !(0..=MOST_SNAPSHOTS).contains(&limits.max_snapshots) {
        return Err(ApiError::Invalid(format!(
            "max_snapshots must be from 0 to {MOST_SNAPSHOTS}"
        )));
    }
    if let Some(sizes) = &mut limits.sizes {
        // As the database gives them.
        sizes.sort_unstable();
        sizes.dedup();
    }
    Ok(limits)
}
