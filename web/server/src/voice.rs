//! Who may dictate, and the language they have chosen for it.
//!
//! Nobody may until an admin has allowed it for everybody or for a group. What is set for
//! groups counts for their members instead of what is set for everybody, and off wins among
//! them: nobody gets past a rule that forbids by being in another group too.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::dictation::Language;

/// What is set for everybody or for a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct Rule {
    pub dictation: bool,
}

/// Whether `user` may dictate, if there is a speech container.
pub async fn may_dictate(db: impl PgExecutor<'_>, user: Uuid) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT coalesce(
             bool_and(dictation) FILTER (WHERE oidc_group IS NOT NULL),
             bool_and(dictation) FILTER (WHERE oidc_group IS NULL),
             false
         )
         FROM voice_rules
         WHERE oidc_group IS NULL
             OR oidc_group = ANY(SELECT unnest(groups) FROM users WHERE id = $1)",
    )
    .bind(user)
    .fetch_one(db)
    .await
    .context("cannot look up whether a user may dictate")
}

/// All rules: first that for everybody, then those of groups by their names.
pub async fn list(pool: &PgPool) -> Result<Vec<(Option<String>, Rule)>> {
    let rows: Vec<(Option<String>, bool)> = sqlx::query_as(
        "SELECT oidc_group, dictation FROM voice_rules ORDER BY oidc_group NULLS FIRST",
    )
    .fetch_all(pool)
    .await
    .context("cannot list who may dictate")?;
    let rules = rows.into_iter();
    Ok(rules
        .map(|(group, dictation)| (group, Rule { dictation }))
        .collect())
}

/// What is set for `group`, or for everybody. No other change can be made to any rule
/// until the transaction ends.
pub async fn find_for_update(
    tx: &mut Transaction<'_, Postgres>,
    group: Option<&str>,
) -> Result<Option<Rule>> {
    sqlx::query("LOCK TABLE voice_rules IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .context("cannot lock who may dictate")?;
    sqlx::query_as("SELECT dictation FROM voice_rules WHERE oidc_group IS NOT DISTINCT FROM $1")
        .bind(group)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up who may dictate")
}

pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    group: Option<&str>,
    rule: &Rule,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO voice_rules (oidc_group, dictation) VALUES ($1, $2)
         ON CONFLICT (oidc_group) DO UPDATE SET dictation = $2",
    )
    .bind(group)
    .bind(rule.dictation)
    .execute(&mut **tx)
    .await
    .context("cannot save who may dictate")?;
    Ok(())
}

/// Its members may again what everybody may, or their other groups.
pub async fn remove(tx: &mut Transaction<'_, Postgres>, group: &str) -> Result<()> {
    sqlx::query("DELETE FROM voice_rules WHERE oidc_group = $1")
        .bind(group)
        .execute(&mut **tx)
        .await
        .context("cannot remove a rule for dictation")?;
    Ok(())
}

/// What a person speaks, or `None` to find out each time.
pub async fn language(db: impl PgExecutor<'_>, user: Uuid) -> Result<Option<Language>> {
    let chosen: Option<Option<String>> =
        sqlx::query_scalar("SELECT dictation_language FROM preferences WHERE user_id = $1")
            .bind(user)
            .fetch_optional(db)
            .await
            .context("cannot look up a user's language")?;
    Ok(chosen.flatten().and_then(|code| Language::of(&code)))
}

pub async fn choose_language(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    language: Option<Language>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO preferences (user_id, dictation_language) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET dictation_language = $2",
    )
    .bind(user)
    .bind(language.map(Language::code))
    .execute(&mut **tx)
    .await
    .context("cannot save a user's language")?;
    Ok(())
}
