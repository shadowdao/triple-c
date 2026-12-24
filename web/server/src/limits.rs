//! What each user may have at most, on all platforms together: the default, or
//! what an admin set for them. [`crate::machines::admit`] applies it.
//!
//! A lower limit stops nothing that there is: it only refuses what is new.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

/// As the API writes it. All fields have to be there: one that was forgotten
/// must not become no limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, FromRow)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_systems: i32,
    /// Of running systems together, as the next.
    pub max_cores: i32,
    pub max_memory_mib: i32,
    /// Of the data disks of all systems, stopped ones too.
    pub max_data_gib: i32,
    /// The sizes that can be chosen for a new system; `None` for all.
    #[serde(deserialize_with = "Option::deserialize")]
    pub sizes: Option<Vec<Uuid>>,
}

impl Limits {
    /// Whether this size can be chosen for a new system.
    pub fn allows(&self, size: Uuid) -> bool {
        self.sizes
            .as_ref()
            .is_none_or(|sizes| sizes.contains(&size))
    }
}

/// Reads limits, without the sizes that are gone.
macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT l.user_id, l.max_systems, l.max_cores, l.max_memory_mib, l.max_data_gib,
                    CASE WHEN l.sizes IS NOT NULL THEN
                        ARRAY(SELECT id FROM sizes WHERE id = ANY(l.sizes) ORDER BY id)
                    END AS sizes
             FROM limits l ",
            $rest
        )
    };
}

/// What `user` may have. It stays true until the transaction ends if the user's
/// row is locked, unless the default is changed.
pub async fn of(db: impl PgExecutor<'_>, user: Uuid) -> Result<Limits> {
    sqlx::query_as(select!(
        "WHERE l.user_id = $1 OR l.user_id IS NULL ORDER BY l.user_id NULLS LAST LIMIT 1"
    ))
    .bind(user)
    .fetch_one(db)
    .await
    .context("cannot look up a user's limits")
}

/// Whose limits these are: `None` for the default.
#[derive(Debug, FromRow)]
pub struct Row {
    pub user_id: Option<Uuid>,
    #[sqlx(flatten)]
    pub limits: Limits,
}

/// The default and those that users have of their own.
pub async fn list(pool: &PgPool) -> Result<Vec<Row>> {
    sqlx::query_as(select!("ORDER BY l.user_id"))
        .fetch_all(pool)
        .await
        .context("cannot list limits")
}

/// The user's own limits, or the default for `None`. The row stays locked until
/// `tx` ends. For a user, lock theirs before.
pub async fn find_for_update(
    tx: &mut Transaction<'_, Postgres>,
    user: Option<Uuid>,
) -> Result<Option<Limits>> {
    sqlx::query_as(select!(
        "WHERE l.user_id IS NOT DISTINCT FROM $1 FOR UPDATE"
    ))
    .bind(user)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up limits")
}

/// Sets what [`find_for_update`] finds.
pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    user: Option<Uuid>,
    limits: &Limits,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO limits
             (user_id, max_systems, max_cores, max_memory_mib, max_data_gib, sizes)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT ON CONSTRAINT limits_user DO UPDATE SET
             max_systems = excluded.max_systems, max_cores = excluded.max_cores,
             max_memory_mib = excluded.max_memory_mib, max_data_gib = excluded.max_data_gib,
             sizes = excluded.sizes",
    )
    .bind(user)
    .bind(limits.max_systems)
    .bind(limits.max_cores)
    .bind(limits.max_memory_mib)
    .bind(limits.max_data_gib)
    .bind(&limits.sizes)
    .execute(&mut **tx)
    .await
    .context("cannot save limits")?;
    Ok(())
}

/// From now on the default is for this user again.
pub async fn remove(tx: &mut Transaction<'_, Postgres>, user: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM limits WHERE user_id = $1")
        .bind(user)
        .execute(&mut **tx)
        .await
        .context("cannot remove a user's limits")?;
    Ok(())
}

/// Whether there is a size with each of these IDs, on whatever platform.
pub async fn are_sizes(tx: &mut Transaction<'_, Postgres>, ids: &[Uuid]) -> Result<bool> {
    sqlx::query_scalar("SELECT NOT EXISTS (SELECT unnest($1::uuid[]) EXCEPT SELECT id FROM sizes)")
        .bind(ids)
        .fetch_one(&mut **tx)
        .await
        .context("cannot look up sizes")
}
