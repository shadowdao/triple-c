//! API tokens: what a program proves with that an admin lets it do a part of what
//! admins do. Only a token's hash is in the database.
//!
//! A token works until it ends or is revoked, and only while whoever made it is an
//! admin, is not blocked and has signed in lately: the service learns only at a
//! sign-in that somebody is no admin any more. As for sessions, the functions take
//! the current time.

use std::fmt;
use std::net::IpAddr;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{header, HeaderMap};
use chrono::{DateTime, SubsecRound, TimeDelta, Utc};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::session::{hash, is_token, random_token};
use super::{Area, Areas};
use crate::activity::Maker;
use crate::error::ApiError;
use crate::systems::CredentialKey;
use crate::{users, AppState};

/// So that a token is known for what it is where it should not be.
const PREFIX: &str = "tcwt_";
/// Use of a token is noted at most this often.
const USED_EVERY: TimeDelta = TimeDelta::minutes(1);

/// The secret itself. It is never stored or logged.
pub struct TokenValue(String);

impl TokenValue {
    /// Reads an `Authorization` header: `Bearer tcwt_…`.
    fn parse(authorization: &str) -> Option<TokenValue> {
        let (scheme, value) = authorization.split_once(' ')?;
        let is_good = scheme.eq_ignore_ascii_case("bearer")
            && value.strip_prefix(PREFIX).is_some_and(is_token);
        is_good.then(|| TokenValue(value.into()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for TokenValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenValue(<redacted>)")
    }
}

/// The token that a request came with. It is no user. As an extractor it works
/// only where a token is let in.
#[derive(Debug, Clone)]
pub struct CurrentToken {
    pub id: Uuid,
    pub name: String,
    pub areas: Areas,
    pub ends_at: DateTime<Utc>,
    /// The end, or when its maker has to have signed in again if that is sooner.
    pub works_until: DateTime<Utc>,
    pub maker: Maker,
    /// See [`crate::config::Config::token_sign_in_age`].
    pub(super) sign_in_age: TimeDelta,
    /// Of the route that it was let in to.
    pub(super) area: Option<Area>,
    /// Where the request came from, for the activity log only.
    pub(super) address: Option<IpAddr>,
}

impl CurrentToken {
    /// Whether it may change what the route is about.
    pub(super) fn may_change(&self) -> bool {
        self.area.is_some_and(|area| self.areas.may_change(area))
    }
}

impl<S: Sync> FromRequestParts<S> for CurrentToken {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let token = parts.extensions.get().cloned();
        token.ok_or_else(|| ApiError::Internal(anyhow!("a route without a token asked for one")))
    }
}

/// The token of a request that has an `Authorization` header. Whatever is wrong
/// with it, the refusal is the same, but for what is over the limit on wrong ones.
pub(super) async fn admit(
    state: &AppState,
    headers: &HeaderMap,
    address: Option<IpAddr>,
) -> Result<CurrentToken, ApiError> {
    let mut given = headers.get_all(header::AUTHORIZATION).iter();
    let value = match (given.next(), given.next()) {
        (Some(only), None) => only.to_str().ok().and_then(TokenValue::parse),
        _ => None,
    };
    let key = value.as_ref().map(|value| CredentialKey::of(&value.0));
    let limit = &state.token_limit;
    let _place = limit
        .admit(address, key, Instant::now())
        .map_err(ApiError::TooMany)?;
    let found = match &value {
        Some(value) => {
            let sign_in_age = state.config.token_sign_in_age;
            lookup(&state.pool, value, address, sign_in_age, Utc::now()).await?
        }
        None => None,
    };
    match (found, key) {
        (Some(token), Some(key)) => {
            limit.is_good(key, Instant::now());
            Ok(token)
        }
        _ => {
            limit.failed(address, key, Instant::now());
            Err(ApiError::Unauthenticated)
        }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    name: String,
    areas: Json<Areas>,
    ends_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    works_until: DateTime<Utc>,
    maker: Uuid,
    subject: String,
    email: Option<String>,
    display_name: Option<String>,
}

/// The token, if it works, whose use from `address` it notes.
async fn lookup(
    pool: &PgPool,
    value: &TokenValue,
    address: Option<IpAddr>,
    sign_in_age: TimeDelta,
    now: DateTime<Utc>,
) -> Result<Option<CurrentToken>> {
    let found: Option<Row> = sqlx::query_as(
        "SELECT t.id, t.name, t.areas, t.ends_at, t.last_used_at,
                least(t.ends_at, u.last_sign_in + $3) AS works_until,
                u.id AS maker, u.subject, u.email, u.display_name
         FROM api_tokens t JOIN users u ON u.id = t.made_by
         WHERE t.token_hash = $1 AND least(t.ends_at, u.last_sign_in + $3) > $2
             AND u.is_admin AND NOT u.blocked",
    )
    .bind(hash(&value.0))
    .bind(now)
    .bind(sign_in_age)
    .fetch_optional(pool)
    .await
    .context("cannot look up an API token")?;
    let Some(row) = found else {
        return Ok(None);
    };
    let is_noted = |at| at <= now - USED_EVERY;
    if row.last_used_at.is_none_or(is_noted) {
        note_use(pool, row.id, address, now).await?;
    }
    Ok(Some(CurrentToken {
        id: row.id,
        name: row.name,
        areas: row.areas.0,
        ends_at: row.ends_at,
        works_until: row.works_until,
        sign_in_age,
        maker: Maker {
            id: row.maker,
            label: users::label(row.email, row.display_name, row.subject),
        },
        // The guard's to fill in, which has the route.
        area: None,
        address,
    }))
}

/// Not in the activity log: a program may come every minute.
async fn note_use(
    pool: &PgPool,
    id: Uuid,
    address: Option<IpAddr>,
    now: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "UPDATE api_tokens SET last_used_at = $2, last_used_from = $3
         WHERE id = $1 AND (last_used_at IS NULL OR last_used_at <= $4)",
    )
    .bind(id)
    .bind(now)
    .bind(address.map(|address| address.to_string()))
    .bind(now - USED_EVERY)
    .execute(pool)
    .await
    .context("cannot note the use of an API token")?;
    Ok(())
}

/// What the token may do, if it is still there and has not ended. If so, it cannot
/// be revoked until `tx` ends, while its other uses go on. Whether its maker
/// may still have one is for the caller to check.
pub(super) async fn hold(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<Areas>> {
    let areas: Option<Json<Areas>> = sqlx::query_scalar(
        "SELECT areas FROM api_tokens WHERE id = $1 AND ends_at > $2 FOR KEY SHARE",
    )
    .bind(id)
    .bind(now)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot check an API token")?;
    Ok(areas.map(|Json(areas)| areas))
}

/// A token as admins see it.
#[derive(Debug, sqlx::FromRow)]
pub struct Listed {
    pub id: Uuid,
    pub name: String,
    #[sqlx(json)]
    pub areas: Areas,
    pub created_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub last_used_from: Option<String>,
    made_by: Uuid,
    subject: String,
    email: Option<String>,
    display_name: Option<String>,
    /// See [`CurrentToken::works_until`].
    pub works_until: DateTime<Utc>,
    /// Whether that is to come, and its maker may still have one.
    pub works: bool,
}

impl Listed {
    pub fn maker(&self) -> Maker {
        let (email, name) = (self.email.clone(), self.display_name.clone());
        Maker {
            id: self.made_by,
            label: users::label(email, name, self.subject.clone()),
        }
    }
}

/// Every token that was not revoked, by name, also those that have ended.
pub async fn list(
    pool: &PgPool,
    sign_in_age: TimeDelta,
    now: DateTime<Utc>,
) -> Result<Vec<Listed>> {
    sqlx::query_as(
        "SELECT t.id, t.name, t.areas, t.created_at, t.ends_at, t.last_used_at, t.last_used_from,
                t.made_by, u.subject, u.email, u.display_name,
                w.works_until, w.works_until > $1 AND u.is_admin AND NOT u.blocked AS works
         FROM api_tokens t JOIN users u ON u.id = t.made_by,
             LATERAL (SELECT least(t.ends_at, u.last_sign_in + $2) AS works_until) w
         ORDER BY t.name, t.id",
    )
    .bind(now)
    .bind(sign_in_age)
    .fetch_all(pool)
    .await
    .context("cannot list API tokens")
}

/// Makes a token for `maker`. Returns its end, and its value, which nobody can find
/// out later. None if there is one with this ID already.
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    maker: Uuid,
    name: &str,
    areas: &Areas,
    lasts: TimeDelta,
    now: DateTime<Utc>,
) -> Result<Option<(DateTime<Utc>, TokenValue)>> {
    let value = TokenValue(format!("{PREFIX}{}", random_token()?));
    // As the database keeps it.
    let ends_at = (now + lasts).trunc_subsecs(6);
    let done = sqlx::query(
        "INSERT INTO api_tokens (id, token_hash, name, areas, made_by, created_at, ends_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(hash(&value.0))
    .bind(name)
    .bind(Json(areas))
    .bind(maker)
    .bind(now)
    .bind(ends_at)
    .execute(&mut **tx)
    .await
    .context("cannot create an API token")?;
    Ok((done.rows_affected() > 0).then_some((ends_at, value)))
}

/// Removes the token, once no change that it is making is under way, and returns
/// its name.
pub async fn revoke(tx: &mut Transaction<'_, Postgres>, id: Uuid) -> Result<Option<String>> {
    sqlx::query_scalar("DELETE FROM api_tokens WHERE id = $1 RETURNING name")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot revoke an API token")
}

/// The same for all that a user has made. Says how many there were.
pub async fn revoke_all(tx: &mut Transaction<'_, Postgres>, maker: Uuid) -> Result<u64> {
    let done = sqlx::query("DELETE FROM api_tokens WHERE made_by = $1")
        .bind(maker)
        .execute(&mut **tx)
        .await
        .context("cannot revoke a user's API tokens")?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bearer_token_of_the_right_form_is_read() {
        let value = format!("tcwt_{}", "a".repeat(43));
        for scheme in ["Bearer", "bearer", "BEARER"] {
            let read = TokenValue::parse(&format!("{scheme} {value}")).unwrap();
            assert_eq!(read.expose(), value);
            assert!(!format!("{read:?}").contains("tcwt_"));
        }
        let long = format!("Bearer {value}a");
        let short = format!("Bearer tcwt_{}", "a".repeat(42));
        let odd = format!("Bearer tcwt_{}=", "a".repeat(42));
        let without = format!("Bearer {}", "a".repeat(43));
        let basic = format!("Basic {value}");
        let spaced = format!("Bearer  {value}");
        for refused in [&long, &short, &odd, &without, &basic, &spaced, &value, ""] {
            assert!(TokenValue::parse(refused).is_none(), "{refused}");
        }
    }
}
