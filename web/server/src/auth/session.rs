//! Sessions: a random token in a cookie, and its hash in the database.
//!
//! The functions take the current time, and any executor, so that a change
//! can share a transaction with its activity entry. `max_age` is
//! [`crate::config::Config::session_max_age`]: a session older than that has
//! expired, however much it is used, also one from before it was shortened.

use std::fmt;

use anyhow::{Context, Result};
use axum::http::{header, HeaderMap, HeaderValue};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, TimeDelta, Utc};
use sha2::{Digest, Sha256};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use super::CurrentUser;
use crate::users;

/// A session not used for this long has expired.
pub(crate) const MAX_IDLE: TimeDelta = TimeDelta::hours(12);
/// Use of a session is noted at most this often.
const SEEN_EVERY: TimeDelta = TimeDelta::minutes(1);
const COOKIE: &str = "tcw";

/// The secret that proves a session. It is never stored or logged.
#[derive(Clone)]
pub struct SessionToken(String);

impl SessionToken {
    /// The cookie value.
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn hash(&self) -> Vec<u8> {
        hash(&self.0)
    }
}

/// A session that [`lookup`] found, for [`hold`] to find again.
#[derive(Clone)]
pub(crate) struct FoundSession {
    /// What the database knows it by.
    hash: Vec<u8>,
    max_age: TimeDelta,
}

impl FoundSession {
    /// What the database knows it by.
    pub(crate) fn known_by(&self) -> &[u8] {
        &self.hash
    }
}

impl fmt::Debug for FoundSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FoundSession(<redacted>)")
    }
}

/// 256 random bits, in characters that suit a cookie and a URL.
pub(crate) fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).context("no random bytes for a token")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Whether `value` looks like one of [`random_token`].
pub(crate) fn is_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// What the database keeps of a token.
pub(crate) fn hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

/// Starts a session for `user_id`.
pub async fn create(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> Result<SessionToken> {
    let token = SessionToken(random_token()?);
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, created_at, last_seen_at)
         VALUES ($1, $2, $3, $3)",
    )
    .bind(token.hash())
    .bind(user_id)
    .bind(now)
    .execute(db)
    .await
    .context("cannot create a session")?;
    Ok(token)
}

#[derive(sqlx::FromRow)]
struct Found {
    id: Uuid,
    is_admin: bool,
    groups: Vec<String>,
    email: Option<String>,
    display_name: Option<String>,
    subject: String,
    last_seen_at: DateTime<Utc>,
}

/// The user of a valid session, whose use it notes.
pub async fn lookup(
    pool: &PgPool,
    token: &SessionToken,
    max_age: TimeDelta,
    now: DateTime<Utc>,
) -> Result<Option<CurrentUser>> {
    let Some((user, last_seen_at)) = find(pool, token, max_age, now).await? else {
        return Ok(None);
    };
    if last_seen_at <= now - SEEN_EVERY {
        touch(pool, &user.session, now).await?;
    }
    Ok(Some(user))
}

/// The user of a valid session. Asking does not count as using it.
pub(crate) async fn peek(
    pool: &PgPool,
    token: &SessionToken,
    max_age: TimeDelta,
    now: DateTime<Utc>,
) -> Result<Option<CurrentUser>> {
    let found = find(pool, token, max_age, now).await?;
    Ok(found.map(|(user, _)| user))
}

/// The user of a valid session, and when it was last used.
async fn find(
    pool: &PgPool,
    token: &SessionToken,
    max_age: TimeDelta,
    now: DateTime<Utc>,
) -> Result<Option<(CurrentUser, DateTime<Utc>)>> {
    let hash = token.hash();
    let found: Option<Found> = sqlx::query_as(
        "SELECT u.id, u.is_admin, u.groups, u.email, u.display_name, u.subject, s.last_seen_at
         FROM sessions s JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = $1 AND NOT u.blocked
           AND s.last_seen_at > $2 AND s.created_at > $3",
    )
    .bind(&hash)
    .bind(now - MAX_IDLE)
    .bind(now - max_age)
    .fetch_optional(pool)
    .await
    .context("cannot look up a session")?;
    let Some(found) = found else {
        return Ok(None);
    };
    let user = CurrentUser {
        id: found.id,
        is_admin: found.is_admin,
        groups: found.groups,
        label: users::label(found.email, found.display_name, found.subject),
        // The guard's to fill in, which has the request.
        address: None,
        session: FoundSession { hash, max_age },
    };
    Ok(Some((user, found.last_seen_at)))
}

/// Notes that the session was used at `at`, unless that was done in the minute
/// before. One that had expired by then stays so.
pub(crate) async fn touch(pool: &PgPool, session: &FoundSession, at: DateTime<Utc>) -> Result<()> {
    sqlx::query(
        "UPDATE sessions SET last_seen_at = $2
         WHERE token_hash = $1 AND last_seen_at <= $3 AND last_seen_at > $4 AND created_at > $5",
    )
    .bind(&session.hash)
    .bind(at)
    .bind(at - SEEN_EVERY)
    .bind(at - MAX_IDLE)
    .bind(at - session.max_age)
    .execute(pool)
    .await
    .context("cannot note the use of a session")?;
    Ok(())
}

/// Whether a session is still there and unexpired, and its user not blocked.
/// Asking does not count as using it.
pub(crate) async fn still_valid(
    pool: &PgPool,
    session: &FoundSession,
    now: DateTime<Utc>,
) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND NOT u.blocked
               AND s.last_seen_at > $2 AND s.created_at > $3)",
    )
    .bind(&session.hash)
    .bind(now - MAX_IDLE)
    .bind(now - session.max_age)
    .fetch_one(pool)
    .await
    .context("cannot check a session")
}

/// Whether the session of `user_id` is still there and unexpired. If so, it
/// cannot be ended until `tx` ends.
pub(crate) async fn hold(
    tx: &mut Transaction<'_, Postgres>,
    session: &FoundSession,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool> {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM sessions
         WHERE token_hash = $1 AND user_id = $2 AND last_seen_at > $3 AND created_at > $4
         FOR SHARE",
    )
    .bind(&session.hash)
    .bind(user_id)
    .bind(now - MAX_IDLE)
    .bind(now - session.max_age)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot check a session")?;
    Ok(found.is_some())
}

/// Whether [`end`] would end anything: a session, also one that is over, or the device
/// of one that is not there any more. In one statement: a device that is being added is
/// not seen yet, but its session is.
pub(super) async fn has_something_to_end(pool: &PgPool, token: &SessionToken) -> Result<bool> {
    if !is_token(&token.0) {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM sessions WHERE token_hash = $1)
             OR EXISTS (SELECT FROM devices WHERE session_hash = $1)",
    )
    .bind(token.hash())
    .fetch_one(pool)
    .await
    .context("cannot look for a session")
}

/// Ends one session, and says whether it was still there. The browser that had it
/// is told nothing any more.
///
/// The devices go in a statement of their own after the sessions: whoever is adding
/// one holds the session, so what this waited for is there to be seen by then.
pub async fn end(tx: &mut Transaction<'_, Postgres>, token: &SessionToken) -> Result<bool> {
    let done = sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(token.hash())
        .execute(&mut **tx)
        .await
        .context("cannot end a session")?;
    sqlx::query("DELETE FROM devices WHERE session_hash = $1")
        .bind(token.hash())
        .execute(&mut **tx)
        .await
        .context("cannot remove the device of a session")?;
    Ok(done.rows_affected() > 0)
}

/// Ends this session if it is of somebody other than `user_id`, and says of whom. Then the
/// browser that had it is theirs no more.
pub(crate) async fn end_of_another(
    tx: &mut Transaction<'_, Postgres>,
    token: &SessionToken,
    user_id: Uuid,
) -> Result<Option<Uuid>> {
    let ended: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM sessions WHERE token_hash = $1 AND user_id <> $2 RETURNING user_id",
    )
    .bind(token.hash())
    .bind(user_id)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot end the session of another user")?;
    // Also of a session that is over by itself, as in `end`.
    sqlx::query("DELETE FROM devices WHERE session_hash = $1 AND user_id <> $2")
        .bind(token.hash())
        .bind(user_id)
        .execute(&mut **tx)
        .await
        .context("cannot remove the device of another user")?;
    Ok(ended)
}

/// Ends every session of a user, and says how many there were. None of their
/// devices is told anything any more.
pub async fn end_all(tx: &mut Transaction<'_, Postgres>, user_id: Uuid) -> Result<u64> {
    let done = sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut **tx)
        .await
        .context("cannot end a user's sessions")?;
    sqlx::query("DELETE FROM devices WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut **tx)
        .await
        .context("cannot remove a user's devices")?;
    Ok(done.rows_affected())
}

/// Removes expired sessions, and says how many there were.
pub async fn prune(pool: &PgPool, max_age: TimeDelta, now: DateTime<Utc>) -> Result<u64> {
    let done = sqlx::query("DELETE FROM sessions WHERE last_seen_at <= $1 OR created_at <= $2")
        .bind(now - MAX_IDLE)
        .bind(now - max_age)
        .execute(pool)
        .await
        .context("cannot prune sessions")?;
    Ok(done.rows_affected())
}

/// Whether cookies can be `Secure`. The configuration allows plain HTTP only
/// on this machine.
pub(crate) fn is_secure(public_url: &Url) -> bool {
    public_url.scheme() == "https"
}

/// The full name of the cookie `name`. Browsers accept a `__Host-` cookie only
/// from this host over HTTPS, so no other site can plant one.
pub(crate) fn cookie_name(name: &str, public_url: &Url) -> String {
    let prefix = if is_secure(public_url) { "__Host-" } else { "" };
    format!("{prefix}{name}")
}

/// The session cookie of a request.
pub(crate) fn from_headers(headers: &HeaderMap, public_url: &Url) -> Option<SessionToken> {
    read_cookie(COOKIE, headers, public_url).map(SessionToken)
}

/// Whether a request has a session cookie at all, good or not.
pub(super) fn has_cookie(headers: &HeaderMap, public_url: &Url) -> bool {
    cookies(&cookie_name(COOKIE, public_url), headers)
        .next()
        .is_some()
}

/// The values of the cookies with this full name.
fn cookies<'a>(name: &'a str, headers: &'a HeaderMap) -> impl Iterator<Item = &'a [u8]> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .flat_map(|header| header.as_bytes().split(|byte| *byte == b';'))
        .filter_map(|pair| {
            let rest = pair.trim_ascii().strip_prefix(name.as_bytes())?;
            rest.strip_prefix(b"=")
        })
}

/// The name and the value of every cookie of a request, each as it is there. Browsers
/// can also send a value alone: its name is empty.
pub(crate) fn all_cookies(headers: &HeaderMap) -> impl Iterator<Item = (&[u8], &[u8])> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .flat_map(|header| header.as_bytes().split(|byte| *byte == b';'))
        .map(|pair| {
            let pair = pair.trim_ascii();
            match pair.iter().position(|byte| *byte == b'=') {
                Some(end) => (&pair[..end], &pair[end + 1..]),
                None => (&pair[..0], pair),
            }
        })
}

/// The value of the cookie `name`. Two of them are as good as none: one may
/// have been planted.
pub(crate) fn read_cookie(name: &str, headers: &HeaderMap, public_url: &Url) -> Option<String> {
    let name = cookie_name(name, public_url);
    let mut values = cookies(&name, headers);
    match (values.next(), values.next()) {
        (Some(value), None) => String::from_utf8(value.to_vec()).ok(),
        _ => None,
    }
}

/// The `Set-Cookie` value that signs a browser in.
pub fn set_cookie(token: &SessionToken, max_age: TimeDelta, public_url: &Url) -> HeaderValue {
    cookie(COOKIE, token.expose(), max_age, public_url)
}

/// The `Set-Cookie` value that removes the session cookie.
pub fn clear_cookie(public_url: &Url) -> HeaderValue {
    cookie(COOKIE, "", TimeDelta::zero(), public_url)
}

/// A `Set-Cookie` value. `value` is a token, or empty.
pub(crate) fn cookie(name: &str, value: &str, max_age: TimeDelta, public_url: &Url) -> HeaderValue {
    let name = cookie_name(name, public_url);
    let secure = if is_secure(public_url) {
        "; Secure"
    } else {
        ""
    };
    let max_age = max_age.num_seconds();
    let cookie =
        format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}");
    let mut cookie = HeaderValue::try_from(cookie).expect("a token is plain ASCII");
    // Keeps it out of Debug output.
    cookie.set_sensitive(true);
    cookie
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> SessionToken {
        SessionToken("s3cret-token".into())
    }

    #[test]
    fn cookie_is_secure_except_on_plain_http() {
        for (url, expected) in [
            (
                "https://tcw.example.com",
                "__Host-tcw=s3cret-token; Path=/; HttpOnly; SameSite=Lax; Max-Age=7200; Secure",
            ),
            (
                "http://localhost:8080",
                "tcw=s3cret-token; Path=/; HttpOnly; SameSite=Lax; Max-Age=7200",
            ),
        ] {
            let url = Url::parse(url).unwrap();
            assert_eq!(set_cookie(&token(), TimeDelta::hours(2), &url), expected);
        }
    }

    #[test]
    fn debug_output_hides_the_token() {
        let url = Url::parse("https://tcw.example.com").unwrap();
        let cookie = set_cookie(&token(), TimeDelta::hours(2), &url);
        let shown = format!("{:?} {cookie:?}", token());
        assert!(!shown.contains("s3cret"), "{shown}");
    }

    #[test]
    fn debug_output_of_a_user_hides_the_session() {
        let user = CurrentUser {
            id: Uuid::nil(),
            is_admin: false,
            groups: Vec::new(),
            label: "ann".into(),
            address: None,
            session: FoundSession {
                hash: vec![171; 32],
                max_age: TimeDelta::hours(2),
            },
        };
        let shown = format!("{user:?}");
        assert!(shown.contains("FoundSession(<redacted>)"), "{shown}");
        assert!(!shown.contains("171"), "{shown}");
    }
}
