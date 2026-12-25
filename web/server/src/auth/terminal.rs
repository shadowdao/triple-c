//! What the agent in one terminal proves itself with to reach the shared memory at
//! `/mcp`, and nothing else. It is in the environment of that terminal, so every
//! program there can use it. Only its hash is in the database.
//!
//! Whether it still counts is asked at each request, and again in the transaction of
//! what the request does: see [`find`], which alone decides that.

use std::fmt;
use std::net::IpAddr;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{header, HeaderMap};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::session::{hash, is_token, random_token};
use crate::error::ApiError;
use crate::notes;
use crate::settings::{self, SharedMemory};
use crate::systems::{CredentialKey, SystemId};
use crate::terminals::TerminalId;
use crate::AppState;

/// So that it is known for what it is where it should not be.
const PREFIX: &str = "tcwm_";
/// How long one counts at most.
const LASTS: TimeDelta = TimeDelta::days(30);
/// How long a terminal may take to be there after its credential was made: more than
/// the service waits for it.
const STARTS: TimeDelta = TimeDelta::minutes(1);

/// The secret itself. It is never stored or logged.
pub struct TerminalCredential(Zeroizing<String>);

impl TerminalCredential {
    /// Reads an `Authorization` header: `Bearer tcwm_…`.
    fn parse(authorization: &str) -> Option<TerminalCredential> {
        let (scheme, value) = authorization.split_once(' ')?;
        let is_good = scheme.eq_ignore_ascii_case("bearer")
            && value.strip_prefix(PREFIX).is_some_and(is_token);
        is_good.then(|| TerminalCredential(Zeroizing::new(value.into())))
    }

    /// For the environment of the terminal, and for nothing else.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for TerminalCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TerminalCredential(<redacted>)")
    }
}

/// The terminal whose agent sent a request. It is no user: nothing that takes a
/// [`super::CurrentUser`] can be done with it. As an extractor it works only on an
/// [`super::Access::Terminal`] route.
#[derive(Clone)]
pub struct CurrentTerminal {
    pub terminal: TerminalId,
    pub system: SystemId,
    pub system_name: String,
    /// Whose system it is, and whose notes the agent works with.
    pub owner: Uuid,
    /// Or only read.
    pub may_write: bool,
    /// What the database knows the credential by.
    hash: Vec<u8>,
}

impl fmt::Debug for CurrentTerminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurrentTerminal")
            .field("terminal", &self.terminal.0)
            .finish_non_exhaustive()
    }
}

impl<S: Sync> FromRequestParts<S> for CurrentTerminal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let terminal = parts.extensions.get().cloned();
        terminal
            .ok_or_else(|| ApiError::Internal(anyhow!("a route without a terminal asked for one")))
    }
}

/// The terminal that a request comes from. A browser is refused, and so are a session
/// and an API token: whatever is wrong, the refusal is the same, but for what is over
/// [`crate::routes::AgentLimit`].
///
/// If the database does not answer, that is no refusal: Claude Code gives a server up
/// that refuses its credential at the start, and tries again otherwise.
pub(super) async fn admit(
    state: &AppState,
    headers: &HeaderMap,
    address: Option<IpAddr>,
) -> Result<CurrentTerminal, ApiError> {
    // Before the limit: a page could make a visitor's browser send these.
    if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
        return Err(ApiError::Forbidden);
    }
    let mut given = headers.get_all(header::AUTHORIZATION).iter();
    let credential = match (given.next(), given.next()) {
        (Some(only), None) => only.to_str().ok().and_then(TerminalCredential::parse),
        _ => None,
    };
    // Without one there is nothing to look up, and nothing to limit.
    let credential = credential.ok_or(ApiError::Unauthenticated)?;
    let key = CredentialKey::of(credential.expose());
    let place = state.agent_limit.admit(address, key, Instant::now());
    let place = place.map_err(ApiError::TooMany)?;
    let (state, running) = (state.clone(), state.sockets.clone());
    // Counted there too, or who does not wait for the answer could try without end.
    notes::to_the_end(&running, async move {
        let _place = place;
        let mut work = state.notes_room.begin(&state.pool, None).await?;
        let found = find(&mut work.tx, &hash(credential.expose()), false, Utc::now()).await;
        let limit = &state.agent_limit;
        let found = found.map_err(notes::busy_or)?;
        // Nobody tried one that is wrong only because the memory was turned off.
        match found {
            Found::Counts(_) | Found::TurnedOff => limit.is_good(key, Instant::now()),
            Found::Nothing => limit.failed(address, key, Instant::now()),
        }
        found.counts()
    })
    .await
}

impl CurrentTerminal {
    /// The same terminal as it is now, in the transaction of what it asks for: a
    /// request's body takes its time. With `for_change` neither can its credential be
    /// withdrawn nor its owner be blocked until `tx` ends.
    pub async fn again(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        for_change: bool,
        now: DateTime<Utc>,
    ) -> Result<CurrentTerminal, ApiError> {
        if for_change {
            // First, as everywhere: users before what belongs to them.
            sqlx::query("SELECT FROM users WHERE id = $1 FOR SHARE")
                .bind(self.owner)
                .execute(&mut **tx)
                .await
                .context("cannot hold the owner of a terminal")?;
        }
        find(tx, &self.hash, for_change, now).await?.counts()
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    system_id: SystemId,
    system_name: String,
    terminal: Uuid,
    owner_id: Uuid,
}

/// What there is to a credential.
enum Found {
    Counts(CurrentTerminal),
    /// It would, but the shared memory is off for its system.
    TurnedOff,
    Nothing,
}

impl Found {
    fn counts(self) -> Result<CurrentTerminal, ApiError> {
        match self {
            Found::Counts(terminal) => Ok(terminal),
            Found::TurnedOff | Found::Nothing => Err(ApiError::Unauthenticated),
        }
    }
}

/// The terminal of a credential that counts: it was not withdrawn and is not too old,
/// its system still belongs to whom it did, they are not blocked, and the shared memory
/// is not turned off.
async fn find(
    tx: &mut Transaction<'_, Postgres>,
    hash: &[u8],
    holds: bool,
    now: DateTime<Utc>,
) -> Result<Found> {
    macro_rules! counting {
        ($lock:literal) => {
            concat!(
                "SELECT c.system_id, s.name AS system_name, c.terminal, c.owner_id
                 FROM terminal_credentials c
                     JOIN systems s ON s.id = c.system_id AND s.owner_id = c.owner_id
                     JOIN users u ON u.id = c.owner_id
                 WHERE c.hash = $1 AND c.made_at > $2 AND NOT u.blocked",
                $lock
            )
        };
    }
    let query = match holds {
        true => counting!(" FOR KEY SHARE OF c"),
        false => counting!(""),
    };
    let row: Option<Row> = sqlx::query_as(query)
        .bind(hash)
        .bind(now - LASTS)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up the credential of a terminal")?;
    let Some(row) = row else {
        return Ok(Found::Nothing);
    };
    let levels = settings::find(&mut **tx, Some(row.owner_id), Some(row.system_id)).await?;
    let may_write = match levels.effective().shared_memory() {
        SharedMemory::Off => return Ok(Found::TurnedOff),
        SharedMemory::Read => false,
        SharedMemory::Write => true,
    };
    Ok(Found::Counts(CurrentTerminal {
        terminal: TerminalId(row.terminal),
        system: row.system_id,
        system_name: row.system_name,
        owner: row.owner_id,
        may_write,
        hash: hash.to_vec(),
    }))
}

/// Makes the credential of a terminal that is about to start on a system of `owner`:
/// not found if it is not theirs. Nobody can find out later what it is.
pub async fn create(
    db: impl PgExecutor<'_>,
    owner: Uuid,
    system: SystemId,
    terminal: TerminalId,
    now: DateTime<Utc>,
) -> Result<TerminalCredential, ApiError> {
    let credential = TerminalCredential(Zeroizing::new(format!("{PREFIX}{}", random_token()?)));
    let done = sqlx::query(
        "INSERT INTO terminal_credentials (hash, system_id, terminal, owner_id, made_at)
         SELECT $1, s.id, $3, s.owner_id, $5 FROM systems s WHERE s.id = $2 AND s.owner_id = $4",
    )
    .bind(hash(credential.expose()))
    .bind(system)
    .bind(terminal.0)
    .bind(owner)
    .bind(now)
    .execute(db)
    .await
    .context("cannot save the credential of a terminal")?;
    match done.rows_affected() {
        0 => Err(ApiError::NotFound),
        _ => Ok(credential),
    }
}

/// Once this is committed, nothing more is done with the terminal's credential.
pub async fn withdraw(
    db: impl PgExecutor<'_>,
    system: SystemId,
    terminal: TerminalId,
) -> Result<()> {
    sqlx::query("DELETE FROM terminal_credentials WHERE system_id = $1 AND terminal = $2")
        .bind(system)
        .bind(terminal.0)
        .execute(db)
        .await
        .context("cannot withdraw the credential of a terminal")?;
    Ok(())
}

/// [`withdraw`] for a terminal that is gone. If that fails, the next look at its system
/// makes up for it: see [`withdraw_others`].
pub async fn ended(pool: &PgPool, system: SystemId, terminal: TerminalId) {
    if let Err(error) = withdraw(pool, system, terminal).await {
        tracing::error!("terminal {} is gone: {error:#}", terminal.0);
    }
}

/// The same for all terminals of a system, which was turned off.
pub async fn withdraw_all(db: impl PgExecutor<'_>, system: SystemId) -> Result<()> {
    sqlx::query("DELETE FROM terminal_credentials WHERE system_id = $1")
        .bind(system)
        .execute(db)
        .await
        .context("cannot withdraw the credentials of a system's terminals")?;
    Ok(())
}

/// The same for those of a system that are not `there`, of which it was asked at
/// `asked`. One that is opened then has its credential first, so what is new stays.
pub async fn withdraw_others(
    db: impl PgExecutor<'_>,
    system: SystemId,
    there: &[TerminalId],
    asked: DateTime<Utc>,
) -> Result<()> {
    let there: Vec<Uuid> = there.iter().map(|terminal| terminal.0).collect();
    sqlx::query(
        "DELETE FROM terminal_credentials
         WHERE system_id = $1 AND made_at < $2 AND terminal <> ALL($3)",
    )
    .bind(system)
    .bind(asked - STARTS)
    .bind(there)
    .execute(db)
    .await
    .context("cannot withdraw the credentials of terminals that are gone")?;
    Ok(())
}

/// Removes those that are too old to count, and says how many there were.
pub async fn prune(pool: &PgPool, now: DateTime<Utc>) -> Result<u64> {
    let done = sqlx::query("DELETE FROM terminal_credentials WHERE made_at <= $1")
        .bind(now - LASTS)
        .execute(pool)
        .await
        .context("cannot remove old credentials of terminals")?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bearer_credential_of_the_right_form_is_read() {
        let value = format!("tcwm_{}", "a".repeat(43));
        let read = TerminalCredential::parse(&format!("Bearer {value}")).unwrap();
        assert_eq!(read.expose(), value);
        assert!(!format!("{read:?}").contains("aaa"));
        let token = format!("Bearer tcwt_{}", "a".repeat(43));
        let short = format!("Bearer tcwm_{}", "a".repeat(42));
        let odd = format!("Bearer tcwm_{}=", "a".repeat(42));
        let system = format!("Triple-C {}", "a".repeat(43));
        for refused in [&token, &short, &odd, &system, &value, "Bearer ${TOKEN}", ""] {
            assert!(TerminalCredential::parse(refused).is_none(), "{refused}");
        }
    }

    #[test]
    fn a_terminal_is_in_no_log_with_more_than_its_id() {
        let terminal = CurrentTerminal {
            terminal: TerminalId(Uuid::nil()),
            system: SystemId(Uuid::nil()),
            system_name: "marker".into(),
            owner: Uuid::nil(),
            may_write: true,
            hash: vec![77; 32],
        };
        let debug = format!("{terminal:?}");
        assert!(
            !debug.contains("marker") && !debug.contains("77"),
            "{debug}"
        );
    }
}
