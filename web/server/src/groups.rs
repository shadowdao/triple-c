//! The groups of the sign-in provider that the service knows of. It cannot ask the provider
//! for all: a sign-in names only those of the person who signs in.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};

use crate::secrets::SHARED_FOR;
use crate::teams::may_share;

/// A group that somebody had at their last sign-in, or that something is set for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct Known {
    /// As the provider writes it.
    pub group: String,
    /// What admins call it, if they gave it a name.
    pub name: Option<String>,
    /// How many people had it at their last sign-in, without those who are blocked.
    pub people: i64,
    /// How many of them have signed in so lately that they get what is shared.
    pub recent: i64,
    pub blocked: i64,
    /// Whether it has limits, a rule for dictation and reading aloud, one for backends, and
    /// one for the editor.
    pub limits: bool,
    pub voice: bool,
    pub backend_rule: bool,
    pub editor: bool,
    /// The team whose members it has.
    pub team: Option<String>,
    /// The teams that its members manage.
    pub manages: Vec<String>,
}

/// All of them at `now`, by what they are called.
pub async fn known(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<Known>> {
    sqlx::query_as(concat!(
        "WITH had AS (
               SELECT g AS id, count(DISTINCT u.id) FILTER (WHERE NOT u.blocked) AS people,
                   count(DISTINCT u.id) FILTER (WHERE ",
        may_share!("$1"),
        ") AS recent,
                   count(DISTINCT u.id) FILTER (WHERE u.blocked) AS blocked
               FROM users u, unnest(u.groups) g GROUP BY g),
           known AS (
               SELECT id FROM had
               UNION SELECT oidc_group FROM group_limits
               UNION SELECT oidc_group FROM voice_rules
               UNION SELECT oidc_group FROM backend_rules
               UNION SELECT oidc_group FROM editor_rules
               UNION SELECT oidc_group FROM teams
               UNION SELECT manager_group FROM teams)
           SELECT known.id AS \"group\", coalesce(l.name, r.name) AS name,
               coalesce(had.people, 0) AS people, coalesce(had.recent, 0) AS recent,
               coalesce(had.blocked, 0) AS blocked,
               l.oidc_group IS NOT NULL AS limits,
               v.oidc_group IS NOT NULL AS voice,
               r.oidc_group IS NOT NULL AS backend_rule,
               e.oidc_group IS NOT NULL AS editor,
               t.name AS team,
               ARRAY(SELECT name FROM teams WHERE manager_group = known.id ORDER BY name)
                   AS manages
           FROM known
           LEFT JOIN had ON had.id = known.id
           LEFT JOIN group_limits l ON l.oidc_group = known.id
           LEFT JOIN voice_rules v ON v.oidc_group = known.id
           LEFT JOIN backend_rules r ON r.oidc_group = known.id
           LEFT JOIN editor_rules e ON e.oidc_group = known.id
           LEFT JOIN teams t ON t.oidc_group = known.id
           WHERE known.id IS NOT NULL
           ORDER BY lower(coalesce(l.name, r.name, known.id)), known.id",
    ))
    .bind(now - SHARED_FOR)
    .fetch_all(pool)
    .await
    .context("cannot list the known groups")
}
