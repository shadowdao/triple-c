//! The people who have signed in. Identity is `(issuer, subject)`; an email
//! address is only ever shown.

use anyhow::{Context, Result};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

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

/// What a user is called on screen and in the activity log.
pub fn label(email: Option<String>, display_name: Option<String>, subject: String) -> String {
    [email, display_name]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .unwrap_or(subject)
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
