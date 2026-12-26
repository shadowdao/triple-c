//! Credentials of AWS for terminals whose backend is Amazon Bedrock. A terminal asks for them
//! again and again, and each time the database says whether its owner may still use the
//! backend. What makes them, a key or a role, stays here.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgExecutor;
use tokio::time::timeout;
use uuid::Uuid;

use crate::auth::TerminalOnAws;
use crate::aws::{For, Refusal, Session};
use crate::backends::{self, Opened, Usable};
use crate::error::ApiError;
use crate::memory::{Each, Places};
use crate::terminals::TerminalId;
use crate::{notes, AppState};

/// How many terminals' credentials are kept.
const MOST_SESSIONS: usize = 400;
/// What all of them may take. One has about 2 KiB; nothing says how much AWS makes of it.
pub const MOST_OF_SESSIONS: usize = MOST_SESSIONS * 4 * 1024;
/// What each takes beside its texts.
const COST: usize = 256;
/// For how long kept ones have to be good to be given again.
const STILL_GOOD: TimeDelta = TimeDelta::minutes(30);
/// Who asks again so soon was refused with what they got. No terminal makes this service ask
/// AWS more often than that.
const AT_ONCE: TimeDelta = TimeDelta::minutes(1);

/// How many requests of terminals are worked on at once, and how many of one person's.
const MOST: usize = 32;
const MOST_PER_OWNER: usize = 8;
/// How long one waits for such a place, and how long for another of the same terminal.
const WAIT: Duration = Duration::from_secs(5);

const LATER: &str = "there are no credentials at the moment; try again in a few seconds";

/// What Claude Code runs in a terminal for credentials: `awsCredentialExport`. Everybody on the
/// system can read it, so it takes address and proof from the environment, and the proof goes
/// to `curl` through a pipe.
///
/// **It always prints exactly one whole object and ends well.** If it printed nothing, or two
/// things, or failed, Claude Code would use whatever else it finds there, such as the person's
/// own key. So it says at the end what AWS does not know. The tries again are for a restart of
/// this service, and for one that is asked too much; after a second one that takes too long,
/// or if it says no, there are none.
pub const COMMAND: &str = r#"for t in 0 1 2 4 8; do sleep $t; c=$(printf 'Authorization: %s' "$AWS_CONTAINER_AUTHORIZATION_TOKEN" | curl -qsf --max-time 20 -w ' %{http_code}' -H @- "$AWS_CONTAINER_CREDENTIALS_FULL_URI"); case $?$c in '0{'*'{'*) ;; '0{"AccessKeyId":"'*'"} 200') printf %s "${c% 200}"; exit;; '22 40'[13]) break;; 28*) [ $t = 0 ] || break;; esac; done; printf '{"AccessKeyId":"NOACCESSNOACCESS","SecretAccessKey":"none","SessionToken":"none"}'"#;

/// What terminals got last, in memory alone.
pub struct Sessions {
    kept: Mutex<HashMap<Vec<u8>, Kept>>,
    places: Places,
    /// So that a terminal that asks twice at once asks AWS once.
    turns: Each<Vec<u8>>,
}

struct Kept {
    session: Arc<Session>,
    ends: DateTime<Utc>,
    /// Of the backend, as it was.
    version: i32,
    made: DateTime<Utc>,
    given: DateTime<Utc>,
}

impl Kept {
    fn size(&self) -> usize {
        let Session {
            id, secret, token, ..
        } = &*self.session;
        COST + id.capacity() + secret.capacity() + token.capacity()
    }
}

impl Default for Sessions {
    fn default() -> Sessions {
        Sessions {
            kept: Mutex::default(),
            places: Places::new(MOST, MOST_PER_OWNER),
            turns: Each::new(1),
        }
    }
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, HashMap<Vec<u8>, Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Those that this terminal can be given again, and whether AWS should be asked for others
    /// first.
    fn find(&self, by: &[u8], version: i32, now: DateTime<Utc>) -> Option<(Arc<Session>, bool)> {
        let mut all = self.lock();
        let kept = all.get_mut(by)?;
        if kept.version != version || kept.ends - now < STILL_GOOD {
            return None;
        }
        let is_old = now - kept.given < AT_ONCE && now - kept.made > AT_ONCE;
        kept.given = now;
        Some((kept.session.clone(), is_old))
    }

    /// The oldest make room.
    fn keep(&self, by: Vec<u8>, version: i32, session: Arc<Session>, now: DateTime<Utc>) {
        let kept = Kept {
            ends: session.ends,
            session,
            version,
            made: now,
            given: now,
        };
        let mut all = self.lock();
        all.remove(&by);
        all.retain(|_, kept| kept.ends > now);
        let mut size = kept.size() + all.values().map(Kept::size).sum::<usize>();
        while all.len() >= MOST_SESSIONS || size > MOST_OF_SESSIONS {
            let oldest = all.iter().min_by_key(|(_, kept)| kept.made);
            let Some(gone) = oldest
                .map(|(by, _)| by.clone())
                .and_then(|by| all.remove(&by))
            else {
                break;
            };
            size -= gone.size();
        }
        all.insert(by, kept);
    }

    /// Only for tests: as if all of it had been that much earlier.
    #[doc(hidden)]
    pub fn age(&self, by: TimeDelta) {
        for kept in self.lock().values_mut() {
            kept.ends -= by;
            kept.made -= by;
            kept.given -= by;
        }
    }
}

/// Why there are no credentials.
#[derive(Debug)]
pub enum Problem {
    Refused(Refusal),
    /// The person's terminals asked too often, for so long.
    TooMany(Duration),
    /// What is stored for the backend cannot be used.
    Unreadable,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::Refused(refusal) => f.write_str(refusal.sentence()),
            Problem::TooMany(_) => f.write_str("its owner's terminals asked too often"),
            Problem::Unreadable => f.write_str("what is stored for the backend cannot be used"),
        }
    }
}

impl Problem {
    /// What the terminal is told: no more than whether to try again. The rest is in the log,
    /// and whoever opens a new terminal reads it.
    fn told(self) -> ApiError {
        match self {
            // Who the service is can be missing for a moment.
            Problem::Refused(Refusal::Unreachable | Refusal::NoIdentity) => {
                ApiError::Unavailable(LATER)
            }
            Problem::Refused(_) | Problem::Unreadable => ApiError::Forbidden,
            Problem::TooMany(wait) => ApiError::TooMany(wait),
        }
    }
}

/// The backend, if `owner` may use it at `now` and it is on AWS. **Nothing else decides who
/// gets credentials.** Agents that work while nobody is signed in will need a rule of their own
/// beside this one.
pub async fn may_use(
    db: impl PgExecutor<'_>,
    owner: Uuid,
    backend: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<Usable>> {
    let found = backends::usable_by(db, owner, now, Some(backend))
        .await?
        .pop();
    Ok(found.filter(|usable| usable.backend.kind == backends::Kind::Bedrock))
}

/// What a terminal that was let in gets. AWS is asked with no connection to the database.
pub(crate) async fn for_terminal(
    state: &AppState,
    terminal: TerminalOnAws,
) -> Result<Arc<Session>, ApiError> {
    let sessions = &state.sessions;
    let later = ApiError::Unavailable(LATER);
    let Ok(_place) = sessions.places.of(terminal.owner).wait_for(WAIT).await else {
        return Err(later);
    };
    let turn = sessions.turns.of(terminal.hash.clone());
    let Ok(_turn) = timeout(WAIT, turn.acquire_owned()).await else {
        return Err(later);
    };
    let (asked, now) = (terminal.clone(), Utc::now());
    let (room, pool) = (state.notes_room.clone(), state.pool.clone());
    // After the wait, or something could have changed meanwhile.
    let usable = notes::to_the_end(&state.sockets, async move {
        let mut work = room.begin(&pool, None).await?;
        if !asked
            .counts(&mut work.tx, now)
            .await
            .map_err(notes::busy_or)?
        {
            return Err(ApiError::Unauthenticated);
        }
        let usable = may_use(&mut *work.tx, asked.owner, asked.backend, now).await;
        usable.map_err(notes::busy_or)?.ok_or(ApiError::Forbidden)
    });
    let usable = usable.await?;
    issue(state, &terminal, &usable, now)
        .await
        .map_err(|problem| {
            let TerminalId(id) = terminal.terminal;
            tracing::warn!("terminal {id} gets no credentials of AWS: {problem}");
            problem.told()
        })
}

/// Credentials for a terminal that may have them: those that it had last, or new ones. **It
/// asks nobody's rights.**
pub(crate) async fn issue(
    state: &AppState,
    by: &TerminalOnAws,
    usable: &Usable,
    now: DateTime<Utc>,
) -> Result<Arc<Session>, Problem> {
    let version = usable.backend.version;
    let kept = match state.sessions.find(&by.hash, version, now) {
        Some((session, false)) => return Ok(session),
        Some((session, true)) => Some(session),
        None => None,
    };
    match new(state, by, usable).await {
        Ok(session) => {
            state
                .sessions
                .keep(by.hash.clone(), version, session.clone(), now);
            Ok(session)
        }
        // Then what it has may still be good, and nothing is better.
        Err(problem @ (Problem::Refused(Refusal::Unreachable) | Problem::TooMany(_))) => {
            kept.ok_or(problem)
        }
        Err(problem) => Err(problem),
    }
}

async fn new(
    state: &AppState,
    by: &TerminalOnAws,
    usable: &Usable,
) -> Result<Arc<Session>, Problem> {
    let on_aws = match usable.open(&state.sealer) {
        Ok(Opened::Aws(on_aws)) => on_aws,
        Ok(Opened::Variables(_)) => return Err(Problem::Unreadable),
        Err(error) => {
            tracing::warn!("a backend on AWS cannot be used: {error:#}");
            return Err(Problem::Unreadable);
        }
    };
    let asked = state.aws_limit.ask(by.owner, Instant::now());
    asked.map_err(Problem::TooMany)?;
    let whose = For {
        person: by.owner,
        backend: usable.backend.id,
    };
    let (region, policy) = (&on_aws.region, on_aws.policy());
    let session = state.sts.issue(region, on_aws.way(), &policy, whose).await;
    let session = session.map_err(Problem::Refused)?;
    // AWS writes the ID into its logs too, so this says from where something came.
    tracing::info!(
        "terminal {} on system {} has credentials {} of AWS until {}",
        by.terminal.0,
        by.system.0,
        session.id,
        session.ends
    );
    Ok(Arc::new(session))
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;

    fn session(id: usize, length: usize, ends: DateTime<Utc>) -> Arc<Session> {
        Arc::new(Session {
            id: id.to_string(),
            secret: Zeroizing::new("fake".into()),
            token: Zeroizing::new("a".repeat(length)),
            ends,
        })
    }

    #[test]
    fn the_oldest_make_room() {
        let (sessions, now) = (Sessions::default(), Utc::now());
        let at = |n: usize| now + TimeDelta::milliseconds(n as i64);
        let ends = now + TimeDelta::hours(1);
        let is_there = |n: usize| {
            let found = sessions.find(&n.to_be_bytes(), 1, at(2_000));
            found.is_some_and(|(found, _)| found.id == n.to_string())
        };
        let keep = |n: usize, length: usize| {
            sessions.keep(n.to_be_bytes().into(), 1, session(n, length, ends), at(n));
        };
        for n in 0..MOST_SESSIONS {
            keep(n, 2_000);
        }
        // Another one for the same terminal takes nobody's room, and being asked for none.
        keep(7, 2_000);
        assert!(is_there(0));
        keep(MOST_SESSIONS, 2_000);
        assert!(!is_there(0) && is_there(1) && is_there(MOST_SESSIONS));
        assert_eq!(sessions.lock().len(), MOST_SESSIONS);

        // However large they are.
        for n in 1_000..1_100 {
            keep(n, 60_000);
        }
        let size: usize = sessions.lock().values().map(Kept::size).sum();
        assert!(size <= MOST_OF_SESSIONS && size > MOST_OF_SESSIONS - 61_000);
        assert!(is_there(1_099) && !is_there(1_000));
    }

    #[test]
    fn what_has_ended_is_not_kept() {
        let (sessions, now) = (Sessions::default(), Utc::now());
        let ends = now + TimeDelta::hours(1);
        sessions.keep(vec![1], 1, session(1, 10, ends), now);
        sessions.keep(vec![2], 1, session(2, 10, ends + TimeDelta::hours(1)), ends);
        assert_eq!(sessions.lock().len(), 1);
    }
}
