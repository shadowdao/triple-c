//! What the agent in one terminal proves itself with to reach the shared memory at
//! `/mcp`, and nothing else. It is in the environment of that terminal, so every
//! program there can use it. Only its hash is in the database.
//!
//! A terminal whose backend is on AWS has a second one of the same sort, which gets the
//! credentials for that backend and nothing else.
//!
//! Whether one still counts is asked at each request, and again in the transaction of
//! what the request does: see [`look_up`], which alone decides that.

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

/// What a credential is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Opens {
    Memory,
    /// What gives out the credentials of AWS for the terminal's backend.
    Aws,
}

impl Opens {
    /// So that it is known for what it is where it should not be.
    fn prefix(self) -> &'static str {
        match self {
            Opens::Memory => "tcwm_",
            Opens::Aws => "tcwb_",
        }
    }
}

/// How long one is.
pub(crate) const LENGTH: usize = 5 + 43;
/// How long one counts at most.
const LASTS: TimeDelta = TimeDelta::days(30);
/// How long a terminal may take to be there after its credential was made: more than
/// the service waits for it.
const STARTS: TimeDelta = TimeDelta::minutes(1);

/// The secret itself. It is never stored or logged.
pub struct TerminalCredential(Zeroizing<String>);

impl TerminalCredential {
    /// Reads an `Authorization` header: `Bearer tcwm_…`.
    fn parse(authorization: &str, opens: Opens) -> Option<TerminalCredential> {
        let (scheme, value) = authorization.split_once(' ')?;
        let is_good = scheme.eq_ignore_ascii_case("bearer")
            && value.strip_prefix(opens.prefix()).is_some_and(is_token);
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
    /// What is set for its system. If that is off, the credential still counts: its
    /// Claude is told why nothing can be done, and not that the credential is wrong.
    pub may: SharedMemory,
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

/// The terminal that asks for credentials of AWS, and the backend that they are for. As an
/// extractor it works only on an [`super::Access::AwsCredentials`] route.
#[derive(Clone)]
pub struct TerminalOnAws {
    pub terminal: TerminalId,
    pub system: SystemId,
    /// Whose system it is, and by whose rights the backend is used.
    pub owner: Uuid,
    pub backend: Uuid,
    /// What the database knows the credential by.
    pub(crate) hash: Vec<u8>,
}

fn of_request<T: Clone + Send + Sync + 'static>(parts: &Parts) -> Result<T, ApiError> {
    let terminal = parts.extensions.get().cloned();
    terminal.ok_or_else(|| ApiError::Internal(anyhow!("a route without a terminal asked for one")))
}

impl<S: Sync> FromRequestParts<S> for CurrentTerminal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        of_request(parts)
    }
}

impl<S: Sync> FromRequestParts<S> for TerminalOnAws {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        of_request(parts)
    }
}

/// Who was let in.
pub(super) enum Admitted {
    Memory(CurrentTerminal),
    Aws(TerminalOnAws),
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
    opens: Opens,
) -> Result<Admitted, ApiError> {
    // Before the limit: a page could make a visitor's browser send these.
    if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
        return Err(ApiError::Forbidden);
    }
    let mut given = headers.get_all(header::AUTHORIZATION).iter();
    let credential = match (given.next(), given.next()) {
        (Some(only), None) => only
            .to_str()
            .ok()
            .and_then(|given| TerminalCredential::parse(given, opens)),
        _ => None,
    };
    // Without one there is nothing to look up, and nothing to limit.
    let credential = credential.ok_or(ApiError::Unauthenticated)?;
    let key = CredentialKey::of(credential.expose());
    let limit = match opens {
        Opens::Memory => state.agent_limit.clone(),
        Opens::Aws => state.aws_limit.terminals.clone(),
    };
    let place = limit.admit(address, key, Instant::now());
    let place = place.map_err(ApiError::TooMany)?;
    let (state, running) = (state.clone(), state.sockets.clone());
    // Counted there too, or who does not wait for the answer could try without end.
    notes::to_the_end(&running, async move {
        let _place = place;
        let mut work = state.notes_room.begin(&state.pool, None).await?;
        let (tx, hash, now) = (&mut work.tx, hash(credential.expose()), Utc::now());
        let found = match opens {
            Opens::Memory => find(tx, &hash, false, now)
                .await
                .map(|found| found.map(Admitted::Memory)),
            Opens::Aws => find_on_aws(tx, &hash, now)
                .await
                .map(|found| found.map(Admitted::Aws)),
        };
        let found = found.map_err(notes::busy_or)?;
        match found {
            Some(_) => limit.is_good(key, Instant::now()),
            None => limit.failed(address, key, Instant::now()),
        }
        found.ok_or(ApiError::Unauthenticated)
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
        let found = find(tx, &self.hash, for_change, now).await?;
        found.ok_or(ApiError::Unauthenticated)
    }
}

impl TerminalOnAws {
    /// Whether it still counts, in the transaction that asks whether its owner may still use
    /// the backend.
    pub(crate) async fn counts(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        Ok(find_on_aws(tx, &self.hash, now).await?.is_some())
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    system_id: SystemId,
    system_name: String,
    terminal: Uuid,
    owner_id: Uuid,
    backend_id: Option<Uuid>,
}

/// The terminal of a credential for this that counts: it was not withdrawn and is not too
/// old, its system still belongs to whom it did, and they are not blocked.
async fn look_up(
    tx: &mut Transaction<'_, Postgres>,
    hash: &[u8],
    opens: Opens,
    holds: bool,
    now: DateTime<Utc>,
) -> Result<Option<Row>> {
    macro_rules! counting {
        ($lock:literal) => {
            concat!(
                "SELECT c.system_id, s.name AS system_name, c.terminal, c.owner_id,
                     c.backend_id
                 FROM terminal_credentials c
                     JOIN systems s ON s.id = c.system_id AND s.owner_id = c.owner_id
                     JOIN users u ON u.id = c.owner_id
                 WHERE c.hash = $1 AND c.made_at > $2 AND NOT u.blocked
                     AND (c.backend_id IS NOT NULL) = $3",
                $lock
            )
        };
    }
    let query = match holds {
        true => counting!(" FOR KEY SHARE OF c"),
        false => counting!(""),
    };
    sqlx::query_as(query)
        .bind(hash)
        .bind(now - LASTS)
        .bind(opens == Opens::Aws)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up the credential of a terminal")
}

async fn find_on_aws(
    tx: &mut Transaction<'_, Postgres>,
    hash: &[u8],
    now: DateTime<Utc>,
) -> Result<Option<TerminalOnAws>> {
    let row = look_up(tx, hash, Opens::Aws, false, now).await?;
    Ok(row.and_then(|row| {
        Some(TerminalOnAws {
            terminal: TerminalId(row.terminal),
            system: row.system_id,
            owner: row.owner_id,
            backend: row.backend_id?,
            hash: hash.to_vec(),
        })
    }))
}

async fn find(
    tx: &mut Transaction<'_, Postgres>,
    hash: &[u8],
    holds: bool,
    now: DateTime<Utc>,
) -> Result<Option<CurrentTerminal>> {
    let Some(row) = look_up(tx, hash, Opens::Memory, holds, now).await? else {
        return Ok(None);
    };
    let levels = settings::find(&mut **tx, Some(row.owner_id), Some(row.system_id)).await?;
    Ok(Some(CurrentTerminal {
        terminal: TerminalId(row.terminal),
        system: row.system_id,
        system_name: row.system_name,
        owner: row.owner_id,
        may: levels.effective().shared_memory(),
        hash: hash.to_vec(),
    }))
}

/// Makes the credential of a terminal that is about to start on a system of `owner`:
/// not found if it is not theirs. Nobody can find out later what it is. It is for the
/// shared memory, or for credentials of AWS for `backend`.
pub async fn create(
    db: impl PgExecutor<'_>,
    owner: Uuid,
    system: SystemId,
    terminal: TerminalId,
    backend: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<TerminalCredential, ApiError> {
    let opens = backend.map_or(Opens::Memory, |_| Opens::Aws);
    let credential = format!("{}{}", opens.prefix(), random_token()?);
    let credential = TerminalCredential(Zeroizing::new(credential));
    let done = sqlx::query(
        "INSERT INTO terminal_credentials (hash, system_id, terminal, owner_id, made_at, backend_id)
         SELECT $1, s.id, $3, s.owner_id, $5, $6 FROM systems s WHERE s.id = $2 AND s.owner_id = $4",
    )
    .bind(hash(credential.expose()))
    .bind(system)
    .bind(terminal.0)
    .bind(owner)
    .bind(now)
    .bind(backend)
    .execute(db)
    .await
    .context("cannot save the credential of a terminal")?;
    match done.rows_affected() {
        0 => Err(ApiError::NotFound),
        _ => Ok(credential),
    }
}

/// [`create`] for credentials of AWS, with whom it lets in: whoever opens the terminal asks
/// for the first ones itself.
pub(crate) async fn create_on_aws(
    db: impl PgExecutor<'_>,
    (owner, system): (Uuid, SystemId),
    terminal: TerminalId,
    backend: Uuid,
    now: DateTime<Utc>,
) -> Result<(TerminalCredential, TerminalOnAws), ApiError> {
    let credential = create(db, owner, system, terminal, Some(backend), now).await?;
    let on_aws = TerminalOnAws {
        terminal,
        system,
        owner,
        backend,
        hash: hash(credential.expose()),
    };
    Ok((credential, on_aws))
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

/// [`withdraw`] for a terminal that somebody ends, or that never was. If that fails, the
/// next look at its system makes up for it: see [`withdraw_others`].
pub async fn ended(pool: &PgPool, system: SystemId, terminal: TerminalId) {
    if let Err(error) = withdraw(pool, system, terminal).await {
        tracing::error!(
            "terminal {} keeps its credential for now: {error:#}",
            terminal.0
        );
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
        use Opens::{Aws, Memory};

        let of_memory = format!("tcwm_{}", "a".repeat(43));
        let of_aws = format!("tcwb_{}", "a".repeat(43));
        for (value, opens, other) in [(&of_memory, Memory, Aws), (&of_aws, Aws, Memory)] {
            let given = format!("Bearer {value}");
            let read = TerminalCredential::parse(&given, opens).unwrap();
            assert_eq!(read.expose(), value);
            assert!(!format!("{read:?}").contains("aaa"));
            assert!(TerminalCredential::parse(&given, other).is_none());
        }
        let token = format!("Bearer tcwt_{}", "a".repeat(43));
        let short = format!("Bearer tcwm_{}", "a".repeat(42));
        let odd = format!("Bearer tcwm_{}=", "a".repeat(42));
        let system = format!("Triple-C {}", "a".repeat(43));
        for refused in [
            &token,
            &short,
            &odd,
            &system,
            &of_memory,
            "Bearer ${TOKEN}",
            "",
        ] {
            for opens in [Memory, Aws] {
                let read = TerminalCredential::parse(refused, opens);
                assert!(read.is_none(), "{refused}");
            }
        }
    }

    #[test]
    fn a_terminal_is_in_no_log_with_more_than_its_id() {
        let terminal = CurrentTerminal {
            terminal: TerminalId(Uuid::nil()),
            system: SystemId(Uuid::nil()),
            system_name: "marker".into(),
            owner: Uuid::nil(),
            may: SharedMemory::Write,
            hash: vec![77; 32],
        };
        let debug = format!("{terminal:?}");
        assert!(
            !debug.contains("marker") && !debug.contains("77"),
            "{debug}"
        );
    }
}
