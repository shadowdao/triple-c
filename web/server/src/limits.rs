//! What each user may have at most, on all platforms together: what an admin set
//! for them, or else for their groups, or else the default. [`of`] alone decides
//! which, and [`crate::machines::admit`] applies it.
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

    /// Whatever either allows: the highest of each, and the sizes of both.
    fn or(self, other: Limits) -> Limits {
        let sizes = self.sizes.zip(other.sizes).map(|(mut sizes, others)| {
            sizes.extend(others);
            sizes.sort_unstable();
            sizes.dedup();
            sizes
        });
        Limits {
            max_systems: self.max_systems.max(other.max_systems),
            max_cores: self.max_cores.max(other.max_cores),
            max_memory_mib: self.max_memory_mib.max(other.max_memory_mib),
            max_data_gib: self.max_data_gib.max(other.max_data_gib),
            sizes,
        }
    }
}

/// Where a user's limits come from. Nothing is mixed between these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    User,
    /// Those of the user's groups that have limits, as they are shown.
    Groups(Vec<String>),
    Everybody,
}

/// The columns of [`Limits`] in `l`, without the sizes that are gone.
macro_rules! columns {
    () => {
        "l.max_systems, l.max_cores, l.max_memory_mib, l.max_data_gib,
         CASE WHEN l.sizes IS NOT NULL THEN
             ARRAY(SELECT id FROM sizes WHERE id = ANY(l.sizes) ORDER BY id)
         END AS sizes"
    };
}

macro_rules! select {
    ($rest:literal) => {
        concat!("SELECT l.user_id, ", columns!(), " FROM limits l ", $rest)
    };
}

macro_rules! select_groups {
    ($rest:literal) => {
        concat!(
            "SELECT l.oidc_group, l.name, ",
            columns!(),
            " FROM group_limits l ",
            $rest
        )
    };
}

/// What `user` may have. It stays true until the transaction ends if the user's
/// row is locked, unless the default or a group's limits are changed.
pub async fn of(db: impl PgExecutor<'_>, user: Uuid) -> Result<Limits> {
    Ok(of_with_source(db, user).await?.0)
}

/// Limits that a user could have, and where they come from.
#[derive(FromRow)]
struct Candidate {
    is_own: bool,
    /// The group as it is shown.
    shown: Option<String>,
    #[sqlx(flatten)]
    limits: Limits,
}

/// [`of`], and where it comes from. In one query, so that it is true of one
/// moment.
pub async fn of_with_source(db: impl PgExecutor<'_>, user: Uuid) -> Result<(Limits, Source)> {
    let found: Vec<Candidate> = sqlx::query_as(concat!(
        "SELECT l.user_id IS NOT NULL AS is_own, NULL AS shown, ",
        columns!(),
        " FROM limits l WHERE l.user_id = $1 OR l.user_id IS NULL
         UNION ALL
         SELECT false, coalesce(l.name, l.oidc_group), ",
        columns!(),
        " FROM group_limits l
         WHERE l.oidc_group = ANY(SELECT unnest(groups) FROM users WHERE id = $1)"
    ))
    .bind(user)
    .fetch_all(db)
    .await
    .context("cannot look up a user's limits")?;

    let mut everybody = None;
    let mut of_groups: Option<Limits> = None;
    let mut names = Vec::new();
    for Candidate {
        is_own,
        shown,
        limits,
    } in found
    {
        match shown {
            _ if is_own => return Ok((limits, Source::User)),
            Some(shown) => {
                names.push(shown);
                of_groups = Some(match of_groups {
                    Some(others) => others.or(limits),
                    None => limits,
                });
            }
            None => everybody = Some(limits),
        }
    }
    if let Some(limits) = of_groups {
        names.sort_unstable();
        return Ok((limits, Source::Groups(names)));
    }
    let everybody = everybody.context("there are no limits for everybody")?;
    Ok((everybody, Source::Everybody))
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

/// What each member of a group may have, with what admins call the group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct GroupLimits {
    pub name: Option<String>,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub limits: Limits,
}

/// A group with limits.
#[derive(Debug, Serialize, FromRow)]
pub struct Group {
    /// As the provider writes it.
    #[serde(rename = "group")]
    pub oidc_group: String,
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub limits: GroupLimits,
}

/// The groups with limits, by what is shown of them.
pub async fn groups(pool: &PgPool) -> Result<Vec<Group>> {
    let mut groups: Vec<Group> = sqlx::query_as(select_groups!(""))
        .fetch_all(pool)
        .await
        .context("cannot list the limits of groups")?;
    groups.sort_by_cached_key(|group| {
        let shown = group.limits.name.as_ref().unwrap_or(&group.oidc_group);
        (shown.clone(), group.oidc_group.clone())
    });
    Ok(groups)
}

/// The group's limits, if it has some. Until `tx` ends nobody else changes those
/// of any group: a row that does not exist yet cannot be locked.
pub async fn find_group_for_update(
    tx: &mut Transaction<'_, Postgres>,
    group: &str,
) -> Result<Option<GroupLimits>> {
    sqlx::query("LOCK TABLE group_limits IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .context("cannot lock the limits of groups")?;
    let found: Option<Group> = sqlx::query_as(select_groups!("WHERE l.oidc_group = $1"))
        .bind(group)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a group's limits")?;
    Ok(found.map(|group| group.limits))
}

/// Sets what [`find_group_for_update`] finds.
pub async fn save_group(
    tx: &mut Transaction<'_, Postgres>,
    group: &str,
    new: &GroupLimits,
) -> Result<()> {
    let limits = &new.limits;
    sqlx::query(
        "INSERT INTO group_limits
             (oidc_group, name, max_systems, max_cores, max_memory_mib, max_data_gib, sizes)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (oidc_group) DO UPDATE SET
             name = excluded.name,
             max_systems = excluded.max_systems, max_cores = excluded.max_cores,
             max_memory_mib = excluded.max_memory_mib, max_data_gib = excluded.max_data_gib,
             sizes = excluded.sizes",
    )
    .bind(group)
    .bind(&new.name)
    .bind(limits.max_systems)
    .bind(limits.max_cores)
    .bind(limits.max_memory_mib)
    .bind(limits.max_data_gib)
    .bind(&limits.sizes)
    .execute(&mut **tx)
    .await
    .context("cannot save a group's limits")?;
    Ok(())
}

/// From now on the group makes no difference to its members' limits.
pub async fn remove_group(tx: &mut Transaction<'_, Postgres>, group: &str) -> Result<()> {
    sqlx::query("DELETE FROM group_limits WHERE oidc_group = $1")
        .bind(group)
        .execute(&mut **tx)
        .await
        .context("cannot remove a group's limits")?;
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
