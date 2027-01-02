//! Warnings of a check that an admin has acknowledged.

use anyhow::Context;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgExecutor, Postgres, Transaction};
use uuid::Uuid;

use super::proxmox::check::REACHES_API;
use super::{Finding, Level};

/// What a warning is known by.
pub fn key(finding: &Finding) -> String {
    match &finding.digest {
        None => finding.text.clone(),
        Some(digest) => format!("{} {digest}", finding.text),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct Known {
    #[serde(skip)]
    pub platform_id: Uuid,
    #[serde(skip)]
    pub warning: String,
    #[serde(rename = "by")]
    pub known_by: String,
    #[serde(rename = "at")]
    pub known_at: DateTime<Utc>,
}

/// Of all platforms.
pub async fn list(db: impl PgExecutor<'_>) -> anyhow::Result<Vec<Known>> {
    sqlx::query_as("SELECT * FROM known_warnings")
        .fetch_all(db)
        .await
        .context("cannot list known warnings")
}

/// Whether that is new.
pub async fn add(
    tx: &mut Transaction<'_, Postgres>,
    platform: Uuid,
    warning: &Finding,
    by: &str,
) -> anyhow::Result<bool> {
    let done = sqlx::query(
        "INSERT INTO known_warnings (platform_id, warning, known_by) VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING",
    )
    .bind(platform)
    .bind(key(warning))
    .bind(by)
    .execute(&mut **tx)
    .await
    .context("cannot keep a known warning")?;
    Ok(done.rows_affected() > 0)
}

/// Whether it was known.
pub async fn remove(
    tx: &mut Transaction<'_, Postgres>,
    platform: Uuid,
    warning: &Finding,
) -> anyhow::Result<bool> {
    let done = sqlx::query("DELETE FROM known_warnings WHERE platform_id = $1 AND warning = $2")
        .bind(platform)
        .bind(key(warning))
        .execute(&mut **tx)
        .await
        .context("cannot forget a known warning")?;
    Ok(done.rows_affected() > 0)
}

/// Forgets those that a check did not find any more, so that they are warnings again should
/// they come back. Not if the check could not look at everything. And until a new system has
/// tried to reach the API of Proxmox, nobody knows whether one can.
pub async fn keep_found(
    tx: &mut Transaction<'_, Postgres>,
    platform: Uuid,
    findings: &[Finding],
    api_reachable: Option<bool>,
) -> anyhow::Result<()> {
    let is_cut_short = |one: &Finding| one.level == Level::Error || one.is_unsure;
    if findings.iter().any(is_cut_short) {
        return Ok(());
    }
    let found = findings.iter().filter(|one| one.level == Level::Warning);
    let mut found: Vec<String> = found.map(key).collect();
    if api_reachable.is_none() {
        found.push(REACHES_API.into());
    }
    sqlx::query("DELETE FROM known_warnings WHERE platform_id = $1 AND warning <> ALL($2)")
        .bind(platform)
        .bind(found)
        .execute(&mut **tx)
        .await
        .context("cannot forget known warnings")?;
    Ok(())
}

/// For a platform that is somewhere else now, where the same words are about other things.
pub async fn forget(tx: &mut Transaction<'_, Postgres>, platform: Uuid) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM known_warnings WHERE platform_id = $1")
        .bind(platform)
        .execute(&mut **tx)
        .await
        .context("cannot forget the known warnings of a platform")?;
    Ok(())
}
