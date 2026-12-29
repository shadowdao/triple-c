//! What the desktop app proves itself with to copy a project into one system. The owner of
//! the system gets a code on the page, which is good for one use within minutes. The app
//! gives it for a pass, which reaches the routes of that one move and nothing else: it is
//! no session, and whoever has it is no [`super::CurrentUser`]. Only hashes of both are in
//! the database.
//!
//! Whether a pass still counts is asked at each request, and again in the transaction of
//! what the request does: see [`CurrentMove::find`], which alone decides that.

use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{header, HeaderMap};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::session::{hash, is_token, random_token};
use crate::activity::Actor;
use crate::error::ApiError;
use crate::moves::{self, MoveId};
use crate::systems::{CredentialKey, System, SystemId};
use crate::{users, AppState};

/// How long a pass counts after it was last used, and at most.
pub(crate) const IDLE: TimeDelta = TimeDelta::hours(24);
pub(crate) const LASTS: TimeDelta = TimeDelta::days(7);
/// Use of a pass is noted at most this often.
const USED_EVERY: TimeDelta = TimeDelta::minutes(1);

macro_rules! secret {
    ($(#[$about:meta])* $name:ident, $prefix:literal) => {
        $(#[$about])*
        #[derive(Clone)]
        pub struct $name(Zeroizing<String>);

        impl $name {
            pub(crate) fn random() -> Result<$name> {
                let random = Zeroizing::new(random_token()?);
                Ok($name(Zeroizing::new(format!("{}{}", $prefix, *random))))
            }

            /// Reads an `Authorization` header: `Bearer` and one of these.
            fn parse(authorization: &str) -> Option<$name> {
                let (scheme, value) = authorization.split_once(' ')?;
                let is_good = scheme.eq_ignore_ascii_case("bearer")
                    && value.strip_prefix($prefix).is_some_and(is_token);
                is_good.then(|| $name(Zeroizing::new(value.into())))
            }

            /// For whom it was made, and for nobody else.
            pub fn expose(&self) -> &str {
                &self.0
            }

            /// What the database knows it by.
            pub(crate) fn hash(&self) -> Vec<u8> {
                hash(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(<redacted>)"))
            }
        }
    };
}

// The prefixes tell what one is where it should not be. `tcwm_` is that of a terminal.
secret!(
    /// Starts one move, once. It is never stored or logged.
    MoveCode,
    "tcwc_"
);
secret!(
    /// What the app gets for a code. It is never stored or logged.
    MovePass,
    "tcwp_"
);

/// The move that a request belongs to. As an extractor it works only on an
/// [`super::Access::Move`] route.
#[derive(Clone)]
pub struct CurrentMove {
    pub id: MoveId,
    /// As it is called now. Its owner asked for the move.
    pub system: System,
    pub owner_label: String,
    /// When the pass ends if it is not used any more.
    pub until: DateTime<Utc>,
    /// Where the request came from, for the activity log only.
    pub(crate) address: Option<IpAddr>,
    /// What the database knows the pass by.
    hash: Vec<u8>,
}

impl fmt::Debug for CurrentMove {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurrentMove")
            .field("id", &self.id.0)
            .finish_non_exhaustive()
    }
}

/// A code that was just used up, and what came of it. As an extractor it works only on an
/// [`super::Access::MoveCode`] route.
#[derive(Clone)]
pub struct Started {
    pub pass: MovePass,
    pub current: CurrentMove,
}

fn of_request<T: Clone + Send + Sync + 'static>(parts: &Parts) -> Result<T, ApiError> {
    let found = parts.extensions.get().cloned();
    found.ok_or_else(|| ApiError::Internal(anyhow!("a route without a move asked for one")))
}

impl<S: Sync> FromRequestParts<S> for CurrentMove {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        of_request(parts)
    }
}

impl<S: Sync> FromRequestParts<S> for Started {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        of_request(parts)
    }
}

/// Uses up the code that a request brings. One with a body is refused before: whatever is
/// wrong with that would be found when the code is gone.
pub(super) async fn start(
    state: &AppState,
    headers: &HeaderMap,
    has_body: bool,
    address: Option<IpAddr>,
) -> Result<Started, ApiError> {
    let code = read(headers, MoveCode::parse)?;
    if has_body {
        return Err(ApiError::Invalid("a code is sent without a body".into()));
    }
    let key = CredentialKey::of(code.expose());
    let pool = state.pool.clone();
    let start = async move { moves::start(&pool, &code, address, Utc::now()).await };
    // The code is good for nothing now.
    let good = |started: &Started| CredentialKey::of(started.pass.expose());
    judge(state, address, key, start, good).await
}

/// The move of the pass that a request brings, whose use it notes.
pub(super) async fn admit(
    state: &AppState,
    headers: &HeaderMap,
    address: Option<IpAddr>,
) -> Result<CurrentMove, ApiError> {
    let pass = read(headers, MovePass::parse)?;
    let key = CredentialKey::of(pass.expose());
    let pool = state.pool.clone();
    let look_up = async move {
        let context = "cannot look up a pass";
        let mut tx = pool.begin().await.context(context)?;
        let now = Utc::now();
        let found = CurrentMove::find(&mut tx, &pass.hash(), address, now).await?;
        if let Some(found) = &found {
            note_use(&mut tx, found.id, now).await?;
        }
        tx.commit().await.context(context)?;
        Ok(found)
    };
    judge(state, address, key, look_up, move |_| key).await
}

/// The one secret of a request. A browser is refused: no page has any business here, and
/// could make those who look at it use up what their address may get wrong.
fn read<T>(headers: &HeaderMap, parse: impl Fn(&str) -> Option<T>) -> Result<T, ApiError> {
    if headers.contains_key(header::ORIGIN) || headers.contains_key(header::COOKIE) {
        return Err(ApiError::Forbidden);
    }
    let mut given = headers.get_all(header::AUTHORIZATION).iter();
    let found = match (given.next(), given.next()) {
        (Some(only), None) => only.to_str().ok().and_then(parse),
        _ => None,
    };
    // Without one there is nothing to look up, and nothing to limit.
    found.ok_or(ApiError::Unauthenticated)
}

/// What `finding` finds out about the secret with this key, within
/// [`crate::routes::MoveLimit`]. Whatever is wrong with it, the refusal is the same. If it is
/// good, `good` says what the limit is to know as good from now on.
///
/// `finding` runs in a task of its own, which goes on if the client hangs up: who does not
/// wait for the answer could else try without end.
async fn judge<T: Send + 'static>(
    state: &AppState,
    address: Option<IpAddr>,
    key: CredentialKey,
    finding: impl Future<Output = Result<Option<T>>> + Send + 'static,
    good: impl Fn(&T) -> CredentialKey + Send + 'static,
) -> Result<T, ApiError> {
    let limit = state.move_limit.clone();
    let place = limit.admit(address, key, Instant::now());
    let place = place.map_err(ApiError::TooMany)?;
    let judged = tokio::spawn(async move {
        let _place = place;
        let found = finding.await;
        match &found {
            Ok(Some(found)) => limit.is_good(good(found), Instant::now()),
            Ok(None) => limit.failed(address, key, Instant::now()),
            // The service's own fault.
            Err(_) => {}
        }
        found
    });
    let found = judged.await.context("looking for a move broke off")??;
    found.ok_or(ApiError::Unauthenticated)
}

/// Not in the activity log: the app comes many times a minute.
async fn note_use(
    tx: &mut Transaction<'_, Postgres>,
    id: MoveId,
    now: DateTime<Utc>,
) -> Result<()> {
    sqlx::query("UPDATE moves SET used_at = $2 WHERE id = $1 AND state = 'open' AND used_at <= $3")
        .bind(id)
        .bind(now)
        .bind(now - USED_EVERY)
        .execute(&mut **tx)
        .await
        .context("cannot note the use of a pass")?;
    Ok(())
}

impl CurrentMove {
    /// The move of the pass with this hash, if that counts: the move goes on, the pass is
    /// neither too old nor unused for too long, the system still belongs to whom it did, and
    /// they are not blocked.
    pub(crate) async fn find(
        tx: &mut Transaction<'_, Postgres>,
        hash: &[u8],
        address: Option<IpAddr>,
        now: DateTime<Utc>,
    ) -> Result<Option<CurrentMove>> {
        #[derive(sqlx::FromRow)]
        struct Row {
            id: MoveId,
            system_id: SystemId,
            owner_id: Uuid,
            name: String,
            started_at: DateTime<Utc>,
            used_at: DateTime<Utc>,
            subject: String,
            email: Option<String>,
            display_name: Option<String>,
        }
        let row: Option<Row> = sqlx::query_as(
            "SELECT m.id, m.system_id, m.owner_id, s.name, m.started_at, m.used_at, u.subject,
                 u.email, u.display_name
             FROM moves m
                 JOIN systems s ON s.id = m.system_id AND s.owner_id = m.owner_id
                 JOIN users u ON u.id = m.owner_id
             WHERE m.pass_hash = $1 AND m.started_at > $2 AND m.used_at > $3 AND NOT u.blocked",
        )
        .bind(hash)
        .bind(now - LASTS)
        .bind(now - IDLE)
        .fetch_optional(&mut **tx)
        .await
        .context("cannot look up a pass")?;
        Ok(row.map(|row| CurrentMove {
            id: row.id,
            system: System {
                id: row.system_id,
                owner_id: row.owner_id,
                name: row.name,
            },
            owner_label: users::label(row.email, row.display_name, row.subject),
            until: until(row.started_at, row.used_at),
            address,
            hash: hash.to_vec(),
        }))
    }

    /// Whether the pass still counts, without holding anything: for before and after a system
    /// is asked.
    pub(crate) async fn is_good(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let found = CurrentMove::find(tx, &self.hash, self.address, now).await?;
        Ok(found.is_some())
    }

    /// The same move as it is now, in the transaction of a change that it makes: a request's
    /// body takes its time. Until `tx` ends, nobody can end the move or block its owner.
    pub async fn again(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        now: DateTime<Utc>,
    ) -> Result<CurrentMove, ApiError> {
        moves::hold(tx, self.system.owner_id, self.system.id).await?;
        let found = CurrentMove::find(tx, &self.hash, self.address, now).await?;
        found.ok_or(ApiError::Unauthenticated)
    }

    /// The owner of the system, who gave the app the code. An entry says beside it that the
    /// app did it.
    pub(crate) fn actor(&self) -> Actor {
        Actor {
            id: Some(self.system.owner_id),
            label: self.owner_label.clone(),
            address: self.address,
            token_of: None,
        }
    }
}

/// When a pass ends that was used then for the last time.
pub(crate) fn until(started_at: DateTime<Utc>, used_at: DateTime<Utc>) -> DateTime<Utc> {
    (used_at + IDLE).min(started_at + LASTS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bearer_secret_of_the_right_sort_is_read() {
        let (code, pass) = (MoveCode::random().unwrap(), MovePass::random().unwrap());
        let read_code = |given: &str| MoveCode::parse(given).map(|code| code.expose().to_owned());
        let read_pass = |given: &str| MovePass::parse(given).map(|pass| pass.expose().to_owned());
        for scheme in ["Bearer", "bearer", "BEARER"] {
            let [code, pass] = [code.expose(), pass.expose()];
            assert_eq!(
                read_code(&format!("{scheme} {code}")).as_deref(),
                Some(code)
            );
            assert_eq!(
                read_pass(&format!("{scheme} {pass}")).as_deref(),
                Some(pass)
            );
            // Neither is the other.
            assert_eq!(read_code(&format!("{scheme} {pass}")), None);
            assert_eq!(read_pass(&format!("{scheme} {code}")), None);
        }
        let random = "a".repeat(43);
        for refused in [
            format!("Bearer tcwp_{random}a"),
            format!("Bearer tcwp_{}", &random[1..]),
            format!("Bearer tcwp_{}=", &random[1..]),
            format!("Bearer tcwm_{random}"),
            format!("Bearer tcwt_{random}"),
            format!("Bearer {random}"),
            format!("Basic tcwp_{random}"),
            format!("Bearer  tcwp_{random}"),
            format!("tcwp_{random}"),
            String::new(),
        ] {
            assert_eq!(read_pass(&refused), None, "{refused}");
        }
        let shown = format!("{code:?} {pass:?}");
        assert_eq!(shown, "MoveCode(<redacted>) MovePass(<redacted>)");
    }

    #[test]
    fn a_pass_ends_a_day_after_its_last_use_and_after_a_week_at_most() {
        let start = Utc::now();
        for (used_after, ends_after) in [(0, 24), (24, 48), (143, 167), (144, 168), (150, 168)] {
            let until = until(start, start + TimeDelta::hours(used_after));
            assert_eq!(until - start, TimeDelta::hours(ends_after), "{used_after}");
        }
    }
}
