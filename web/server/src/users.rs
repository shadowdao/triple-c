//! The people who have signed in. Identity is `(issuer, subject)`; an email
//! address is only ever shown.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::auth::{session, token};
use crate::moves;

/// What the provider says about someone.
#[derive(Debug, Clone)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: Uuid,
    pub blocked: bool,
}

/// A user as an admin sees one.
#[derive(Debug, sqlx::FromRow)]
pub struct Account {
    pub id: Uuid,
    pub subject: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub is_admin: bool,
    pub groups: Vec<String>,
    pub blocked: bool,
    pub last_sign_in: DateTime<Utc>,
}

impl Account {
    pub fn label(&self) -> String {
        label(
            self.email.clone(),
            self.display_name.clone(),
            self.subject.clone(),
        )
    }
}

/// Every user, by label.
pub async fn list(pool: &PgPool) -> Result<Vec<Account>> {
    let mut users: Vec<Account> = sqlx::query_as(
        "SELECT id, subject, email, display_name, is_admin, groups, blocked, last_sign_in
         FROM users",
    )
    .fetch_all(pool)
    .await
    .context("cannot list users")?;
    users.sort_by_cached_key(|user| (user.label(), user.id));
    Ok(users)
}

pub async fn exists(pool: &PgPool, id: Uuid) -> Result<bool> {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM users WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .context("cannot look up a user")
}

/// What a change to state looks at in the row of whoever makes it.
#[derive(sqlx::FromRow)]
pub(crate) struct Standing {
    pub id: Uuid,
    pub subject: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub is_admin: bool,
    pub groups: Vec<String>,
    pub blocked: bool,
    pub last_sign_in: DateTime<Utc>,
}

/// Locks the rows of these users until `tx` ends, in the order of their IDs.
pub(crate) async fn lock_rows(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[Uuid],
) -> Result<Vec<Standing>> {
    sqlx::query_as(
        "SELECT id, subject, email, display_name, is_admin, groups, blocked, last_sign_in
         FROM users WHERE id = ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(ids)
    .fetch_all(&mut **tx)
    .await
    .context("cannot lock users")
}

/// The user with this id, whose row stays locked until `tx` ends.
pub async fn find_for_update(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
) -> Result<Option<Account>> {
    sqlx::query_as(
        "SELECT id, subject, email, display_name, is_admin, groups, blocked, last_sign_in
         FROM users WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up a user")
}

/// Sets the flag alone: the sessions are the caller's to end.
pub async fn set_blocked(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    blocked: bool,
) -> Result<()> {
    sqlx::query("UPDATE users SET blocked = $2 WHERE id = $1")
        .bind(id)
        .bind(blocked)
        .execute(&mut **tx)
        .await
        .context("cannot block a user")?;
    Ok(())
}

/// Notes a sign-in: adds the user, or brings what the provider says about
/// them up to date. Who they are is decided by `(issuer, subject)` alone.
pub async fn upsert(
    tx: &mut Transaction<'_, Postgres>,
    identity: Identity,
    is_admin: bool,
) -> Result<User> {
    let (id, blocked) = sqlx::query_as(
        "INSERT INTO users (id, issuer, subject, email, display_name, is_admin, groups)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (issuer, subject) DO UPDATE SET
             email = excluded.email,
             display_name = excluded.display_name,
             is_admin = excluded.is_admin,
             groups = excluded.groups,
             last_sign_in = now()
         RETURNING id, blocked",
    )
    .bind(Uuid::new_v4())
    .bind(identity.issuer)
    .bind(identity.subject)
    .bind(identity.email)
    .bind(identity.display_name)
    .bind(is_admin)
    .bind(identity.groups)
    .fetch_one(&mut **tx)
    .await
    .context("cannot save a user")?;
    Ok(User { id, blocked })
}

/// The user with this identity, if they have signed in before. Until `tx`
/// ends, the identity and its row stay locked, so that sign-ins of one person
/// take turns, their first one too.
pub async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    issuer: &str,
    subject: &str,
) -> Result<Option<User>> {
    // A row that does not exist yet cannot be locked. The JSON array keeps
    // the two parts apart.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(
             hashtextextended(jsonb_build_array($1::text, $2::text)::text, 0))",
    )
    .bind(issuer)
    .bind(subject)
    .execute(&mut **tx)
    .await
    .context("cannot lock an identity")?;
    let found: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT id, blocked FROM users WHERE issuer = $1 AND subject = $2 FOR UPDATE",
    )
    .bind(issuer)
    .bind(subject)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up a user")?;
    Ok(found.map(|(id, blocked)| User { id, blocked }))
}

/// Takes away what a user had, after a sign-in that was refused: the admin
/// flag, every session, every API token, what is being copied into their systems, and all
/// groups but `groups`. Says how many
/// tokens there were.
pub async fn withdraw(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    groups: &[String],
) -> Result<u64> {
    sqlx::query("UPDATE users SET is_admin = false, groups = $2 WHERE id = $1")
        .bind(id)
        .bind(groups)
        .execute(&mut **tx)
        .await
        .context("cannot update a user")?;
    session::end_all(tx, id).await?;
    moves::end_all_of(tx, id).await?;
    token::revoke_all(tx, id).await
}

/// The same as [`label`] in a query, of the user with this name in it.
macro_rules! called {
    ($user:literal) => {
        concat!(
            "coalesce(nullif(",
            $user,
            ".email, ''), nullif(",
            $user,
            ".display_name, ''), ",
            $user,
            ".subject)"
        )
    };
}
pub(crate) use called;

/// What a user is called on screen and in the activity log.
pub fn label(email: Option<String>, display_name: Option<String>, subject: String) -> String {
    [email, display_name]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .unwrap_or(subject)
}

/// What the user with this ID is called.
pub(crate) async fn label_of(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<String> {
    let (email, display_name, subject) =
        sqlx::query_as("SELECT email, display_name, subject FROM users WHERE id = $1")
            .bind(id)
            .fetch_one(&mut **tx)
            .await
            .context("cannot read what a user is called")?;
    Ok(label(email, display_name, subject))
}

/// The user's email address, if the provider gave one.
pub async fn email(pool: &PgPool, id: Uuid) -> Result<Option<String>> {
    let email: Option<Option<String>> = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .context("cannot read a user")?;
    Ok(email.flatten())
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_is_the_first_name_known() {
        for (email, name, expected) in [
            (Some("a@example.com"), Some("Ann"), "a@example.com"),
            (None, Some("Ann"), "Ann"),
            (Some(""), Some("Ann"), "Ann"),
            (None, None, "sub-1"),
            (None, Some(""), "sub-1"),
        ] {
            let label = super::label(email.map(Into::into), name.map(Into::into), "sub-1".into());
            assert_eq!(label, expected);
        }
    }
}
