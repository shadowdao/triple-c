//! VS Code in the browser for each system: code-server, which this service puts there.
//!
//! It listens on 127.0.0.1 of the system, and only its owner gets to it, at an address that is
//! made as those of other [`crate::ports`] are.
//!
//! An admin can forbid it to everybody or to a group. What is set for groups counts for their
//! members instead of what is set for everybody, and off wins among them. Where web ports are
//! off there is no editor either: whoever is root on a system can put any program in its place.

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

pub mod on_system;
pub mod pinned;

/// Where it listens. Below those that Linux gives to connections that go out, which could else
/// be there first. An address keeps the number that it was made with, and nobody can remove
/// what a person had at a new one from the page: **another number needs a migration** as 0032.
pub const EDITOR_PORT: u16 = 27901;

/// How long it goes on without a tab: `editor.sh` tells it so.
pub const IDLE: Duration = Duration::from_secs(60 * 60);

pub const FORBIDDEN: &str = "the editor is turned off by an admin";

/// What is set for everybody or for a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rule {
    pub allowed: bool,
}

/// Whether `user` may use the editor, as far as the rules go.
pub async fn is_allowed(db: impl PgExecutor<'_>, user: Uuid) -> Result<bool> {
    let allowed: Option<bool> = sqlx::query_scalar(
        "SELECT coalesce(bool_and(allowed) FILTER (WHERE oidc_group IS NOT NULL),
             bool_and(allowed))
         FROM editor_rules
         WHERE oidc_group IS NULL
             OR oidc_group = ANY(SELECT unnest(groups) FROM users WHERE id = $1)",
    )
    .bind(user)
    .fetch_one(db)
    .await
    .context("cannot look up who may use the editor")?;
    // There is always one for everybody.
    allowed.context("there is no rule for the editor")
}

/// All rules: first that for everybody, then those of groups by their names.
pub async fn rules(pool: &PgPool) -> Result<Vec<(Option<String>, Rule)>> {
    let rows: Vec<(Option<String>, bool)> = sqlx::query_as(
        "SELECT oidc_group, allowed FROM editor_rules ORDER BY oidc_group NULLS FIRST",
    )
    .fetch_all(pool)
    .await
    .context("cannot list who may use the editor")?;
    let rules = rows.into_iter();
    Ok(rules
        .map(|(group, allowed)| (group, Rule { allowed }))
        .collect())
}

/// What is set for `group`, or for everybody. No other change can be made to any rule until
/// the transaction ends.
pub async fn rule_for_update(
    tx: &mut Transaction<'_, Postgres>,
    group: Option<&str>,
) -> Result<Option<Rule>> {
    sqlx::query("LOCK TABLE editor_rules IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .context("cannot lock who may use the editor")?;
    let allowed: Option<bool> = sqlx::query_scalar(
        "SELECT allowed FROM editor_rules WHERE oidc_group IS NOT DISTINCT FROM $1",
    )
    .bind(group)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up who may use the editor")?;
    Ok(allowed.map(|allowed| Rule { allowed }))
}

pub async fn save_rule(
    tx: &mut Transaction<'_, Postgres>,
    group: Option<&str>,
    rule: Rule,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO editor_rules (oidc_group, allowed) VALUES ($1, $2)
         ON CONFLICT (oidc_group) DO UPDATE SET allowed = $2",
    )
    .bind(group)
    .bind(rule.allowed)
    .execute(&mut **tx)
    .await
    .context("cannot save who may use the editor")?;
    Ok(())
}

/// For its members, that for everybody or for their other groups counts again.
pub async fn remove_rule(tx: &mut Transaction<'_, Postgres>, group: &str) -> Result<()> {
    sqlx::query("DELETE FROM editor_rules WHERE oidc_group = $1")
        .bind(group)
        .execute(&mut **tx)
        .await
        .context("cannot remove a rule for the editor")?;
    Ok(())
}
