//! Teams: listing them, and what an admin does with them. Each change and its
//! activity entry share a transaction.

use std::time::Instant;

use anyhow::Context;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::extract::{check_text, name, ApiJson, Id, Seen};
use super::systems::{check_version, version};
use crate::activity::{self, Entry, Outcome, Target};
use crate::auth::{authorize_change_in_area, Access, Principal};
use crate::error::ApiError;
use crate::teams::{self, Team};
use crate::AppState;

pub(super) const MAX_GROUP: usize = 256;

pub async fn list(State(state): State<AppState>, user: Principal) -> Result<Json<Value>, ApiError> {
    let teams = teams::for_user(&state.pool, &user).await?;
    let teams: Vec<Value> = teams
        .into_iter()
        .map(|view| shown(&view.team, view.can_manage, user.sees_all()))
        .collect();
    Ok(Json(teams.into()))
}

/// Unknown fields are refused: a misspelled `manager_group` would otherwise
/// remove the team's managers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    /// Only of a new team. Whoever sends the request again, because no answer came,
    /// makes no second one.
    id: Option<Uuid>,
    name: String,
    oidc_group: String,
    manager_group: Option<String>,
    /// Only in a change: which state it was made from. Without it, whatever is
    /// there is replaced.
    version: Option<String>,
}

impl Fields {
    /// The team with these fields, if they will do. Groups are kept exactly as
    /// given: they are matched as the provider writes them.
    fn into_team(self, id: Uuid) -> Result<Team, ApiError> {
        let name = name(&self.name)?;
        check_text("oidc_group", &self.oidc_group, MAX_GROUP)?;
        if let Some(group) = &self.manager_group {
            check_text("manager_group", group, MAX_GROUP)?;
        }
        Ok(Team {
            id,
            name,
            oidc_group: self.oidc_group,
            manager_group: self.manager_group,
        })
    }
}

pub async fn create(
    State(state): State<AppState>,
    admin: Principal,
    ApiJson(fields): ApiJson<Fields>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    if fields.version.is_some() {
        return Err(ApiError::Invalid("a new team has no version yet".into()));
    }
    let id = fields.id.unwrap_or_else(Uuid::new_v4);
    let team = fields.into_team(id)?;
    let mut tx = state.pool.begin().await.context("cannot create a team")?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    teams::insert(&mut tx, &team).await?;
    let entry = entry(admin, "create_team", &team, values(&team));
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot create a team")?;
    Ok((StatusCode::CREATED, Json(shown(&team, true, true))))
}

pub async fn update(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
    ApiJson(mut fields): ApiJson<Fields>,
) -> Result<StatusCode, ApiError> {
    if fields.id.is_some() {
        return Err(ApiError::Invalid("a team's id cannot change".into()));
    }
    let seen = fields.version.take();
    let team = fields.into_team(id)?;
    let mut tx = state.pool.begin().await.context("cannot change a team")?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    let old = teams::find_for_update(&mut tx, id).await?;
    check_seen(old.as_ref(), seen)?;
    if old.as_ref() == Some(&team) {
        return Ok(StatusCode::NO_CONTENT);
    }
    state.activity_limit.change(admin.id(), Instant::now())?;
    let old = old.ok_or(ApiError::NotFound)?;
    teams::update(&mut tx, &team).await?;
    let detail = json!({ "old": values(&old), "new": values(&team) });
    activity::record(&mut tx, entry(admin, "update_team", &team, detail)).await?;
    tx.commit().await.context("cannot change a team")?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(
    State(state): State<AppState>,
    admin: Principal,
    Id(id): Id,
    seen: Option<ApiJson<Seen>>,
) -> Result<StatusCode, ApiError> {
    let mut tx = state.pool.begin().await.context("cannot delete a team")?;
    let admin = authorize_change_in_area(&mut tx, &admin, Access::Admin, None).await?;
    state.activity_limit.change(admin.id(), Instant::now())?;
    // Locked before the count, so that the count stays true.
    let team = teams::find_for_update(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    check_seen(Some(&team), Seen::version(seen))?;
    let secrets = teams::secrets(&mut tx, id).await?;
    if secrets > 0 {
        let plural = if secrets == 1 { "" } else { "s" };
        return Err(ApiError::Conflict(format!(
            "this team still has {secrets} secret{plural}"
        )));
    }
    let backends = teams::backends(&mut tx, id).await?;
    if backends > 0 {
        let plural = if backends == 1 { "" } else { "s" };
        return Err(ApiError::Conflict(format!(
            "this team still has {backends} backend{plural}"
        )));
    }
    let notes = teams::notes(&mut tx, id).await?;
    if notes > 0 {
        let plural = if notes == 1 { "" } else { "s" };
        return Err(ApiError::Conflict(format!(
            "this team still has {notes} note{plural}, deleted ones included"
        )));
    }
    teams::delete(&mut tx, id).await?;
    let entry = entry(admin, "delete_team", &team, values(&team));
    activity::record(&mut tx, entry).await?;
    tx.commit().await.context("cannot delete a team")?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether the team is still as it was `seen`. One that is not there is for the
/// caller to refuse.
fn check_seen(team: Option<&Team>, seen: Option<String>) -> Result<(), ApiError> {
    match (team, seen) {
        (Some(team), Some(seen)) => check_version(&seen, &version(&values(team))),
        _ => Ok(()),
    }
}

/// A team in a response. The provider's group names are for admins alone, and for
/// tokens. So is the version, which would tell whether a guess at them is right.
fn shown(team: &Team, can_manage: bool, to_admin: bool) -> Value {
    let mut shown = json!({ "id": team.id, "name": team.name, "can_manage": can_manage });
    if to_admin {
        shown["oidc_group"] = json!(team.oidc_group);
        shown["manager_group"] = json!(team.manager_group);
        shown["version"] = version(&values(team)).into();
    }
    shown
}

/// What an activity entry says a team was.
fn values(team: &Team) -> Value {
    json!({
        "name": team.name,
        "oidc_group": team.oidc_group,
        "manager_group": team.manager_group,
    })
}

/// The entry for something `admin` did to `team`.
fn entry(admin: Principal, action: &'static str, team: &Team, detail: Value) -> Entry {
    Entry {
        actor: admin.into(),
        action,
        target: Some(Target {
            kind: "team",
            id: Some(team.id),
            label: team.name.clone(),
        }),
        result: Outcome::Ok,
        detail,
    }
}
