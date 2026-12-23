//! The people who have signed in. Identity is `(issuer, subject)`; an email
//! address is only ever shown.

use anyhow::{Context, Result};
use sqlx::PgPool;
use uuid::Uuid;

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
