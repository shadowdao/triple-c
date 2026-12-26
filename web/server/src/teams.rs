//! Teams: a name an admin gives to one of the provider's groups. No membership
//! is kept here: who is in a team, and who manages it, follows the groups a
//! user signed in with.

use anyhow::{Context, Result};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::auth::Principal;
use crate::error::ApiError;

/// Whether the user `u` is in the team `t`.
macro_rules! is_member {
    () => {
        "(t.oidc_group = ANY(u.groups))"
    };
}
/// Whether the user `u` may use anything at all that is shared, if they signed in after
/// the parameter that is named: see [`crate::secrets::SHARED_FOR`].
macro_rules! may_share {
    ($after:literal) => {
        concat!("(NOT u.blocked AND u.last_sign_in > ", $after, ")")
    };
}
/// Whether the user `u` manages the team `t`: [`manages`], for a query.
macro_rules! is_manager {
    () => {
        "(u.is_admin OR coalesce(t.manager_group = ANY(u.groups), false))"
    };
}
pub(crate) use {is_manager, is_member, may_share};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Team {
    pub id: Uuid,
    pub name: String,
    /// Whose members are the team's, and may use its secrets.
    pub oidc_group: String,
    /// Whose members may manage the team's secrets, whether or not they are
    /// in the team. Managing them does not let them use them.
    pub manager_group: Option<String>,
}

impl Team {
    fn managed_by(&self, user: &Principal) -> bool {
        manages(user.is_admin(), user.groups(), self.manager_group.as_ref())
    }

    /// Whether `user` may know that the team exists.
    fn seen_by(&self, user: &Principal) -> bool {
        user.sees_all() || self.managed_by(user) || user.groups().contains(&self.oidc_group)
    }
}

/// Whether someone with these groups manages the secrets of a team with this
/// manager group.
pub(crate) fn manages(is_admin: bool, groups: &[String], manager_group: Option<&String>) -> bool {
    is_admin || manager_group.is_some_and(|group| groups.contains(group))
}

/// A team as one user sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamView {
    pub team: Team,
    pub can_manage: bool,
}

/// The teams `user` is in or manages, by name. An admin gets all of them, and a
/// token.
pub async fn for_user(pool: &PgPool, user: &Principal) -> Result<Vec<TeamView>> {
    let teams: Vec<Team> =
        sqlx::query_as("SELECT id, name, oidc_group, manager_group FROM teams ORDER BY name, id")
            .fetch_all(pool)
            .await
            .context("cannot list teams")?;
    Ok(teams
        .into_iter()
        .filter(|team| team.seen_by(user))
        .map(|team| TeamView {
            can_manage: team.managed_by(user),
            team,
        })
        .collect())
}

/// The team, if `user` may manage it: not found if they may not know of it,
/// and forbidden if they are only a member.
///
/// Pass the transaction of the change this allows, after
/// [`crate::auth::authorize_change_in_area`] and with the user it returned: the team
/// can then be neither deleted nor given other groups until the change ends.
pub async fn require_manager(
    tx: &mut Transaction<'_, Postgres>,
    user: &Principal,
    team_id: Uuid,
) -> Result<Team, ApiError> {
    let team: Option<Team> = sqlx::query_as(
        "SELECT id, name, oidc_group, manager_group FROM teams WHERE id = $1 FOR SHARE",
    )
    .bind(team_id)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up a team")?;
    let team = team
        .filter(|team| team.seen_by(user))
        .ok_or(ApiError::NotFound)?;
    if !team.managed_by(user) {
        return Err(ApiError::Forbidden);
    }
    Ok(team)
}

/// The team with this id, whose row stays locked until `tx` ends: no secret,
/// backend or note can be added to it in the meantime.
pub async fn find_for_update(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<Option<Team>> {
    sqlx::query_as("SELECT id, name, oidc_group, manager_group FROM teams WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a team")
}

/// Fails as a conflict if another team has the name or the OIDC group.
pub async fn insert(tx: &mut Transaction<'_, Postgres>, team: &Team) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO teams (id, name, oidc_group, manager_group) VALUES ($1, $2, $3, $4)")
        .bind(team.id)
        .bind(&team.name)
        .bind(&team.oidc_group)
        .bind(&team.manager_group)
        .execute(&mut **tx)
        .await
        .map_err(|error| refused(error, "cannot create a team"))?;
    Ok(())
}

/// Fails as a conflict as [`insert`] does.
pub async fn update(tx: &mut Transaction<'_, Postgres>, team: &Team) -> Result<(), ApiError> {
    sqlx::query("UPDATE teams SET name = $2, oidc_group = $3, manager_group = $4 WHERE id = $1")
        .bind(team.id)
        .bind(&team.name)
        .bind(&team.oidc_group)
        .bind(&team.manager_group)
        .execute(&mut **tx)
        .await
        .map_err(|error| refused(error, "cannot change a team"))?;
    Ok(())
}

/// How many secrets the team has.
pub async fn secrets(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM secrets WHERE team_id = $1")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .context("cannot count a team's secrets")
}

/// How many backends the team has.
pub async fn backends(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM backends WHERE team_id = $1")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .context("cannot count a team's backends")
}

/// How many notes the team has, with those that can still be brought back.
pub async fn notes(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM notes WHERE team_id = $1")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .context("cannot count a team's notes")
}

/// The database refuses to delete a team that has secrets, backends or notes.
pub async fn delete(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM teams WHERE id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .context("cannot delete a team")?;
    Ok(())
}

/// What a failed write means: which of the unique columns was taken, or that
/// something else went wrong.
fn refused(error: sqlx::Error, context: &'static str) -> ApiError {
    let constraint = error.as_database_error().and_then(|e| e.constraint());
    let taken = match constraint {
        Some("teams_pkey") => {
            return ApiError::Conflict("a team with this id was already made".into())
        }
        Some("teams_name_key") => "name",
        Some("teams_oidc_group_key") => "OIDC group",
        _ => return anyhow::Error::new(error).context(context).into(),
    };
    ApiError::Conflict(format!("there is already a team with this {taken}"))
}
