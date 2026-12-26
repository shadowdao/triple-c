//! How much there is, for whoever manages teams: never what it says, about what or by
//! whom.

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::Serialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{text, COST};
use crate::teams::is_manager;

/// Of which time the published ones are counted.
const LATELY: TimeDelta = TimeDelta::days(30);

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct OfTeam {
    id: Uuid,
    name: String,
    notes: i64,
    deleted: i64,
    /// With old versions and deleted notes, as it counts for the limit.
    bytes: i64,
    published: i64,
    /// The day of the last change, and no time: that could tell who made it.
    changed_on: Option<NaiveDate>,
}

/// All that people keep for themselves, as one sum.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct OfAll {
    notes: i64,
    deleted: i64,
    bytes: i64,
}

#[derive(Debug, Serialize)]
pub struct Numbers {
    teams: Vec<OfTeam>,
    /// Only for an admin.
    own: Option<OfAll>,
}

/// For the teams that the user manages, by what the database says of them now.
pub async fn numbers(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    now: DateTime<Utc>,
) -> Result<Numbers> {
    let mut teams: Vec<OfTeam> = sqlx::query_as(concat!(
        "SELECT t.id, t.name,
             (SELECT count(*) FROM notes n WHERE n.team_id = t.id AND n.deleted_at IS NULL)
                 AS notes,
             (SELECT count(*) FROM notes n WHERE n.team_id = t.id AND n.deleted_at IS NOT NULL)
                 AS deleted,
             (SELECT coalesce(sum(octet_length(n.title) + octet_length(n.text) + $3), 0)
              FROM notes n WHERE n.team_id = t.id)::bigint
             + (SELECT coalesce(sum(octet_length(v.title) + octet_length(v.text) + $3), 0)
                FROM note_versions v JOIN notes n ON n.id = v.note_id
                WHERE n.team_id = t.id)::bigint AS bytes,
             (SELECT count(*) FROM notes n WHERE n.team_id = t.id AND n.created_at > $2)
                 AS published,
             (SELECT max(greatest(n.changed_at, n.deleted_at)) AT TIME ZONE 'UTC'
              FROM notes n WHERE n.team_id = t.id)::date AS changed_on
         FROM users u JOIN teams t ON ",
        is_manager!(),
        " WHERE u.id = $1 AND NOT u.blocked ORDER BY t.name, t.id"
    ))
    .bind(user)
    .bind(now - LATELY)
    .bind(COST)
    .fetch_all(&mut **tx)
    .await
    .context("cannot count the notes of teams")?;
    for team in &mut teams {
        team.name = text::shown(&team.name);
    }
    let own = sqlx::query_as(
        "SELECT (SELECT count(*) FROM notes WHERE user_id IS NOT NULL AND deleted_at IS NULL)
                 AS notes,
             (SELECT count(*) FROM notes WHERE user_id IS NOT NULL AND deleted_at IS NOT NULL)
                 AS deleted,
             (SELECT coalesce(sum(octet_length(title) + octet_length(text) + $2), 0)
              FROM notes WHERE user_id IS NOT NULL)::bigint
             + (SELECT coalesce(sum(octet_length(v.title) + octet_length(v.text) + $2), 0)
                FROM note_versions v JOIN notes n ON n.id = v.note_id
                WHERE n.user_id IS NOT NULL)::bigint AS bytes
         FROM users WHERE id = $1 AND is_admin AND NOT blocked",
    )
    .bind(user)
    .bind(COST)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot count people's own notes")?;
    Ok(Numbers { teams, own })
}

/// Removes all notes of a team for good, which nobody has to see for that. The caller has
/// locked the team, so that none comes in the meantime. Says how many there were.
pub async fn erase_all(tx: &mut Transaction<'_, Postgres>, team: Uuid) -> Result<u64> {
    let done = sqlx::query("DELETE FROM notes WHERE team_id = $1")
        .bind(team)
        .execute(&mut **tx)
        .await
        .context("cannot delete the notes of a team")?;
    Ok(done.rows_affected())
}
