//! What a person has chosen for the pages themselves, on all their devices. Settings
//! for Claude Code are in [`crate::settings`]: those have levels, and can be enforced.

use anyhow::{Context, Result};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// What applies. Without a choice all is as at first.
#[derive(Debug, Default, Serialize, sqlx::FromRow)]
pub struct Preferences {
    /// Whether the box under a terminal of Claude is open.
    pub writing_box: bool,
}

/// What is to change. `None` stays.
#[derive(Debug, Default)]
pub struct Change {
    pub writing_box: Option<bool>,
}

pub async fn find(pool: &PgPool, user: Uuid) -> Result<Preferences> {
    let found = sqlx::query_as("SELECT writing_box FROM preferences WHERE user_id = $1")
        .bind(user)
        .fetch_optional(pool)
        .await
        .context("cannot read what a user has chosen")?;
    Ok(found.unwrap_or_default())
}

pub async fn change(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    change: Change,
) -> Result<Preferences> {
    sqlx::query_as(
        "INSERT INTO preferences AS old (user_id, writing_box) VALUES ($1, coalesce($2, false))
         ON CONFLICT (user_id) DO UPDATE SET writing_box = coalesce($2, old.writing_box)
         RETURNING writing_box",
    )
    .bind(user)
    .bind(change.writing_box)
    .fetch_one(&mut **tx)
    .await
    .context("cannot save what a user has chosen")
}
