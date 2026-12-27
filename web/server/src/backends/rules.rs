//! Only these backends: what admins leave to people of what Claude Code can be opened with.
//! Without a rule nobody is limited.
//!
//! **It is a rule for what this service hands out**: at the choice of a backend, at the start
//! of each terminal and at each request for credentials of AWS. Whoever has a system is root
//! there, and can sign in to something else without this service.
//!
//! A user's own rule takes the place of all others, as with [`crate::limits`]. Else those of
//! their groups and the one for everybody count together: any of them may allow a backend,
//! and each of them has to allow the rest.

use anyhow::{Context, Result};
use serde::Serialize;
use sqlx::{FromRow, PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;

/// The most backends that a rule can name: more than there usually are.
pub const MOST_NAMED: usize = 500;

/// Whether the rule `r` counts for the user `u`.
macro_rules! counts {
    () => {
        "(r.user_id = u.id OR r.user_id IS NULL
             AND (r.oidc_group IS NULL OR r.oidc_group = ANY(u.groups))
             AND NOT EXISTS (SELECT FROM backend_rules own WHERE own.user_id = u.id))"
    };
}

/// Whether the rules let the user `u` have the backend `b`. Also true for a token, which
/// is nobody.
macro_rules! allowed {
    () => {
        concat!(
            "(u.id IS NULL
              OR NOT EXISTS (SELECT FROM backend_rules r WHERE ",
            $crate::backends::rules::counts!(),
            ")
              OR CASE WHEN b.scope = 'user'
                 THEN NOT EXISTS (SELECT FROM backend_rules r WHERE NOT r.own_backends AND ",
            $crate::backends::rules::counts!(),
            ")
                 ELSE EXISTS (SELECT FROM backend_rules r
                     JOIN backend_rule_backends named ON named.rule_id = r.id
                     WHERE named.backend_id = b.id AND ",
            $crate::backends::rules::counts!(),
            ")
                 END)"
        )
    };
}

/// Whether any rule names the backend `b`, whomever it is for.
macro_rules! is_named {
    () => {
        "EXISTS (SELECT FROM backend_rule_backends named WHERE named.backend_id = b.id)"
    };
}

pub(crate) use {allowed, counts, is_named};

/// What the rules leave to a user beside the shared backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, FromRow)]
pub struct Allowed {
    /// Whether there is a rule for them at all.
    pub is_limited: bool,
    pub own_backends: bool,
    /// Whether what no admin has shared may sign Claude Code in, or lead it elsewhere: what
    /// they or a team's manager have saved.
    pub own_keys: bool,
    /// Whether Claude Code may open with no key of this service, for a login of their own.
    pub claude_login: bool,
}

pub async fn of(db: impl PgExecutor<'_>, user: Uuid) -> Result<Allowed> {
    sqlx::query_as(concat!(
        "SELECT count(r.id) > 0 AS is_limited,
             coalesce(bool_and(r.own_backends), true) AS own_backends,
             coalesce(bool_and(r.own_keys), true) AS own_keys,
             coalesce(bool_and(r.claude_login), true) AS claude_login
         FROM users u JOIN backend_rules r ON ",
        counts!(),
        " WHERE u.id = $1"
    ))
    .bind(user)
    .fetch_one(db)
    .await
    .context("cannot look up which backends a user may have")
}

/// Whom a rule is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whom {
    Everybody,
    /// As the provider writes it.
    Group(String),
    User(Uuid),
}

impl Whom {
    fn columns(&self) -> (Option<Uuid>, Option<&str>) {
        match self {
            Whom::Everybody => (None, None),
            Whom::Group(group) => (None, Some(group)),
            Whom::User(id) => (Some(*id), None),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, FromRow)]
pub struct Rule {
    /// What admins call the group, if it is for one.
    pub name: Option<String>,
    /// The shared ones that are allowed, sorted.
    pub backends: Vec<Uuid>,
    pub own_backends: bool,
    pub own_keys: bool,
    pub claude_login: bool,
}

/// A rule, and whom it is for: everybody if both are `None`.
#[derive(Debug, FromRow)]
pub struct Listed {
    pub user_id: Option<Uuid>,
    pub oidc_group: Option<String>,
    #[sqlx(flatten)]
    pub rule: Rule,
}

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "SELECT r.user_id, r.oidc_group, r.name, r.own_backends, r.own_keys, r.claude_login,
                 ARRAY(SELECT backend_id FROM backend_rule_backends WHERE rule_id = r.id
                       ORDER BY backend_id) AS backends
             FROM backend_rules r ",
            $rest
        )
    };
}

/// That for everybody first, then those of groups by name, then those of users.
pub async fn list(pool: &PgPool) -> Result<Vec<Listed>> {
    sqlx::query_as(select!(
        "ORDER BY r.user_id NULLS FIRST, r.oidc_group IS NOT NULL,
             lower(coalesce(r.name, r.oidc_group)), r.oidc_group"
    ))
    .fetch_all(pool)
    .await
    .context("cannot list the rules for backends")
}

/// Until `tx` ends nobody else changes any: a row that does not exist yet cannot be locked.
pub async fn find_for_update(
    tx: &mut Transaction<'_, Postgres>,
    whom: &Whom,
) -> Result<Option<Rule>> {
    sqlx::query("LOCK TABLE backend_rules IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut **tx)
        .await
        .context("cannot lock the rules for backends")?;
    let (user, group) = whom.columns();
    let found: Option<Listed> = sqlx::query_as(select!(
        "WHERE r.user_id IS NOT DISTINCT FROM $1 AND r.oidc_group IS NOT DISTINCT FROM $2"
    ))
    .bind(user)
    .bind(group)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up a rule for backends")?;
    Ok(found.map(|found| found.rule))
}

/// Sets what [`find_for_update`] finds. Nobody sees half of a rule, as long as `tx` runs.
pub async fn save(tx: &mut Transaction<'_, Postgres>, whom: &Whom, new: &Rule) -> Result<()> {
    remove(tx, whom).await?;
    let (user, group) = whom.columns();
    sqlx::query(
        "WITH rule AS (
             INSERT INTO backend_rules
                 (user_id, oidc_group, name, own_backends, own_keys, claude_login)
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id)
         INSERT INTO backend_rule_backends (rule_id, backend_id)
         SELECT rule.id, named FROM rule, unnest($7::uuid[]) named",
    )
    .bind(user)
    .bind(group)
    .bind(&new.name)
    .bind(new.own_backends)
    .bind(new.own_keys)
    .bind(new.claude_login)
    .bind(&new.backends)
    .execute(&mut **tx)
    .await
    .context("cannot save a rule for backends")?;
    Ok(())
}

pub async fn remove(tx: &mut Transaction<'_, Postgres>, whom: &Whom) -> Result<()> {
    let (user, group) = whom.columns();
    sqlx::query(
        "DELETE FROM backend_rules
         WHERE user_id IS NOT DISTINCT FROM $1 AND oidc_group IS NOT DISTINCT FROM $2",
    )
    .bind(user)
    .bind(group)
    .execute(&mut **tx)
    .await
    .context("cannot remove a rule for backends")?;
    Ok(())
}

/// Whether each of these is a backend for everybody or of a team. They stay until `tx` ends.
pub async fn are_shared(tx: &mut Transaction<'_, Postgres>, ids: &[Uuid]) -> Result<bool> {
    let found: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM backends WHERE id = ANY($1) AND scope <> 'user' ORDER BY id FOR KEY SHARE",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await
    .context("cannot look up shared backends")?;
    Ok(ids.iter().all(|id| found.contains(id)))
}
