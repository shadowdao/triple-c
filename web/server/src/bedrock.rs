//! Credentials of AWS for terminals whose backend is Amazon Bedrock. A terminal asks for them
//! again and again, and each time the database says whether its owner may still use the
//! backend. What makes them, a key or a role, stays here.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgExecutor;
use tokio::time::{timeout_at, Instant};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::auth::{terminal, TerminalOnAws};
use crate::aws::{For, Places, Refusal, Session};
use crate::backends::{self, Backend, Opened, Usable};
use crate::error::ApiError;
use crate::injection::{pair, size_of, why_not_usable, Injected, UNREADABLE_BACKEND};
use crate::memory::{table, Each};
use crate::platforms::{self, Platform};
use crate::systems::{System, SystemId};
use crate::terminals::{Kind, TerminalId};
use crate::{notes, AppState};

/// How many terminals' credentials are kept. The others ask AWS each time that they need some,
/// which is about once an hour.
const MOST_SESSIONS: usize = 100;
/// What all of them may take. One has about 2 KiB; nothing says how much AWS makes of it.
pub const MOST_OF_SESSIONS: usize = MOST_SESSIONS * 4 * 1024;
/// What each takes beside its texts.
const COST: usize = 256;
/// For how long kept ones have to be good to be given again.
const STILL_GOOD: TimeDelta = TimeDelta::minutes(30);
/// Who asks again so soon was refused with what they got. No terminal makes this service ask
/// AWS more often than that.
const AT_ONCE: TimeDelta = TimeDelta::minutes(1);

/// For how long AWS is not asked again after it has refused something for a backend, unless the
/// backend is changed. Otherwise a loop in one terminal would use up what its owner may ask.
const REFUSED: TimeDelta = TimeDelta::seconds(60);
/// The same if there was no answer, which can be different at any moment.
const AWAY: TimeDelta = TimeDelta::seconds(5);
/// Of how many backends that is known.
const MOST_REFUSED: usize = 400;
/// And what that takes.
pub(crate) const REFUSALS: usize = table::<Uuid, Refused>(MOST_REFUSED);

/// How many can wait for AWS at once, how many of them for one person and for one backend, and
/// how many for both. Each has a connection to this service meanwhile. Whoever gets what is
/// known already needs no such place.
const MOST: usize = 32;
const MOST_FOR_ONE: usize = 8;
const MOST_FOR_BOTH: usize = 4;
/// How long one waits for such a place and for another request of the same terminal, together.
/// With the 15 seconds that AWS may take it is less than what [`COMMAND`] waits.
const WAIT: Duration = Duration::from_secs(4);

/// Holds what a terminal proves itself with, as the whole `Authorization`: whatever asks for
/// credentials sends it as it is, the programs of AWS too.
const PROOF: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN";
const BEARER: &str = "Bearer ";
const OWN_AUTHORITY: &str = "the system reaches this service with a certificate of a private \
                             authority, which nothing there knows, so it gets no credentials of \
                             AWS: choose another backend";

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
///
/// It cannot help against being killed itself: Claude Code then does use that key. README.md
/// says so.
pub const COMMAND: &str = r#"for t in 0 1 2 4 8; do sleep $t; c=$(printf 'Authorization: %s' "$AWS_CONTAINER_AUTHORIZATION_TOKEN" | curl -qsf --max-time 20 -w ' %{http_code}' -H @- "$AWS_CONTAINER_CREDENTIALS_FULL_URI"); case $?$c in '0{'*'{'*) ;; '0{"AccessKeyId":"'*'"} 200') printf %s "${c% 200}"; exit;; '22 40'[13]) break;; 28*) [ $t = 0 ] || break;; esac; done; printf '{"AccessKeyId":"NOACCESSNOACCESS","SecretAccessKey":"none","SessionToken":"none"}'"#;

/// What terminals got last, and what AWS refused, in memory alone.
pub struct Sessions {
    kept: Mutex<HashMap<Vec<u8>, Kept>>,
    /// By backend.
    refused: Mutex<HashMap<Uuid, Refused>>,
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

struct Refused {
    why: Refusal,
    /// Of the backend, as it was.
    version: i32,
    until: DateTime<Utc>,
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
            refused: Mutex::default(),
            places: Places::new(MOST_FOR_BOTH, MOST_FOR_ONE, MOST),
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

    fn refused(&self) -> MutexGuard<'_, HashMap<Uuid, Refused>> {
        self.refused.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What AWS said lately about this backend, if it was no.
    fn refusal(&self, backend: &Backend, now: DateTime<Utc>) -> Option<Refusal> {
        let all = self.refused();
        let one = all.get(&backend.id)?;
        (one.version == backend.version && now < one.until).then_some(one.why)
    }

    fn remember(&self, backend: &Backend, why: Refusal, now: DateTime<Utc>) {
        let lasts = match why {
            Refusal::Unreachable | Refusal::NoIdentity => AWAY,
            _ => REFUSED,
        };
        let one = Refused {
            why,
            version: backend.version,
            until: now + lasts,
        };
        let mut all = self.refused();
        all.retain(|_, one| now < one.until);
        if all.len() < MOST_REFUSED {
            all.insert(backend.id, one);
        }
    }

    /// Only for tests: as if all of it had been that much earlier.
    #[doc(hidden)]
    pub fn age(&self, by: TimeDelta) {
        for kept in self.lock().values_mut() {
            kept.ends -= by;
            kept.made -= by;
            kept.given -= by;
        }
        for one in self.refused().values_mut() {
            one.until -= by;
        }
    }
}

/// Why there are no credentials.
#[derive(Debug)]
pub enum Problem {
    Refused(Refusal),
    /// Too many wait for AWS already, for this backend or this person.
    Busy,
    /// The person's terminals asked too often, for so long.
    TooMany(Duration),
    /// What is stored for the backend cannot be used.
    Unreadable,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.sentence())
    }
}

impl Problem {
    /// For the log, and for whoever opens a terminal.
    fn sentence(&self) -> &'static str {
        match self {
            Problem::Refused(refusal) => refusal.sentence(),
            Problem::Busy => "too many terminals wait for AWS at the moment: try again later",
            Problem::TooMany(_) => {
                "the terminals of the system's owner asked AWS too often: try again in a minute"
            }
            Problem::Unreadable => UNREADABLE_BACKEND,
        }
    }

    /// What the terminal is told: no more than whether to try again. The rest is in the log,
    /// and whoever opens a new terminal reads it.
    fn told(self) -> ApiError {
        match self {
            // Who the service is can be missing for a moment.
            Problem::Refused(Refusal::Unreachable | Refusal::NoIdentity) | Problem::Busy => {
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

/// Where the terminals of a system get credentials, or why they cannot.
pub(crate) async fn place(
    state: &AppState,
    system: SystemId,
) -> Result<Result<Url, &'static str>, ApiError> {
    let platform = platforms::of_system(&state.pool, system).await?;
    let has_own_authority = |platform: &Platform| platform.connect_ca.is_some();
    if platform.as_ref().is_some_and(has_own_authority) {
        return Ok(Err(OWN_AUTHORITY));
    }
    Ok(Ok(platforms::aws_credentials_url(state, platform.as_ref())))
}

/// What a terminal gets in its environment, but for its proof.
fn variables(usable: &Usable, url: &Url) -> Vec<(&'static str, Zeroizing<String>)> {
    let region = usable.backend.region.as_deref().unwrap_or_default();
    let plain = |text: &str| Zeroizing::new(text.to_owned());
    let mut variables = vec![
        ("CLAUDE_CODE_USE_BEDROCK", plain("1")),
        ("AWS_REGION", plain(region)),
    ];
    variables.extend(usable.backend.models());
    variables.push(("AWS_CONTAINER_CREDENTIALS_FULL_URI", plain(url.as_str())));
    variables
}

/// Where Bedrock is, for Claude Code alone. Without them it asks for the list of profiles
/// wherever `~/.aws/config` says.
fn endpoints(usable: &Usable) -> [(&'static str, String); 2] {
    let region = usable.backend.region.as_deref().unwrap_or_default();
    let control = format!("https://bedrock.{region}.amazonaws.com");
    [
        ("AWS_ENDPOINT_URL_BEDROCK", control),
        (
            "AWS_ENDPOINT_URL_BEDROCK_RUNTIME",
            usable.backend.address.clone(),
        ),
    ]
}

/// How much of the room for all values it takes.
pub(crate) fn size(usable: &Usable, url: &Url) -> usize {
    size_of(&variables(usable, url)) + PROOF.len() + 1 + BEARER.len() + terminal::LENGTH
}

/// Gives `given` what is needed for the backend that it names, if that is on Bedrock, right
/// before `terminal` starts. All is looked up again, and AWS is asked: so whoever opens it
/// reads what is wrong, and not Claude Code an hour later.
///
/// A refusal is an error if it is to run Claude, for which nothing takes the backend's place,
/// and otherwise [`Injected::backend_problem`]. After an error, or if the terminal does not
/// start, its credential has to be withdrawn.
pub(crate) async fn give(
    state: &AppState,
    system: &System,
    terminal: TerminalId,
    kind: Kind,
    given: &mut Injected,
) -> Result<(), ApiError> {
    let Some(backend) = given.bedrock else {
        return Ok(());
    };
    let Err(reason) = try_give(state, system, terminal, backend, given).await? else {
        return Ok(());
    };
    terminal::ended(&state.pool, system.id, terminal).await;
    if kind == Kind::Claude {
        return Err(ApiError::BackendUnavailable(reason));
    }
    given.backend_problem = Some(reason);
    Ok(())
}

async fn try_give(
    state: &AppState,
    system: &System,
    terminal: TerminalId,
    backend: Uuid,
    given: &mut Injected,
) -> Result<Result<(), &'static str>, ApiError> {
    let (owner, now) = (system.owner_id, Utc::now());
    let Some(usable) = may_use(&state.pool, owner, backend, now).await? else {
        return Ok(Err(why_not_usable(state, owner, backend).await?));
    };
    let url = match place(state, system.id).await? {
        Ok(url) => url,
        Err(reason) => return Ok(Err(reason)),
    };
    let whose = (owner, system.id);
    let made = terminal::create_on_aws(&state.pool, whose, terminal, backend, now).await;
    let (proof, by) = made?;
    // What comes is kept for the terminal, which asks for it as soon as it starts.
    let until = Instant::now() + WAIT;
    if let Err(problem) = issue(state, &by, &usable, now, until).await {
        return Ok(Err(problem.sentence()));
    }
    let variables = variables(&usable, &url);
    let pairs = variables.iter().map(|(name, value)| pair(name, value));
    given.env.extend(pairs);
    given.env.push(pair(
        PROOF,
        &Zeroizing::new([BEARER, proof.expose()].concat()),
    ));
    let in_settings = variables.iter();
    let mut in_settings: Vec<_> = in_settings
        .map(|(name, value)| (*name, value.to_string()))
        .collect();
    in_settings.extend(endpoints(&usable));
    given.settings.start.aws = Some(in_settings);
    given.backend = Some(usable.backend.name);
    Ok(Ok(()))
}

/// What a terminal that was let in gets. AWS is asked with no connection to the database.
pub(crate) async fn for_terminal(
    state: &AppState,
    terminal: TerminalOnAws,
) -> Result<Arc<Session>, ApiError> {
    let until = Instant::now() + WAIT;
    let turn = state.sessions.turns.of(terminal.hash.clone());
    let Ok(_turn) = timeout_at(until, turn.acquire_owned()).await else {
        return Err(ApiError::Unavailable(LATER));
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
    issue(state, &terminal, &usable, now, until)
        .await
        .map_err(|problem| {
            let TerminalId(id) = terminal.terminal;
            tracing::warn!("terminal {id} gets no credentials of AWS: {problem}");
            problem.told()
        })
}

/// Credentials for a terminal that may have them: those that it had last, or new ones. **It
/// asks nobody's rights.** Until `until` it waits for others that ask AWS too.
pub(crate) async fn issue(
    state: &AppState,
    by: &TerminalOnAws,
    usable: &Usable,
    now: DateTime<Utc>,
    until: Instant,
) -> Result<Arc<Session>, Problem> {
    let version = usable.backend.version;
    let kept = match state.sessions.find(&by.hash, version, now) {
        Some((session, false)) => return Ok(session),
        Some((session, true)) => Some(session),
        None => None,
    };
    match new(state, by, usable, until).await {
        Ok(session) => {
            state
                .sessions
                .keep(by.hash.clone(), version, session.clone(), now);
            Ok(session)
        }
        // Then what it has may still be good, and nothing is better.
        Err(
            problem
            @ (Problem::Refused(Refusal::Unreachable) | Problem::Busy | Problem::TooMany(_)),
        ) => kept.ok_or(problem),
        Err(problem) => Err(problem),
    }
}

async fn new(
    state: &AppState,
    by: &TerminalOnAws,
    usable: &Usable,
    until: Instant,
) -> Result<Arc<Session>, Problem> {
    let (sessions, backend) = (&state.sessions, &usable.backend);
    // What is known costs neither a place nor a request.
    let known = || match sessions.refusal(backend, Utc::now()) {
        Some(why) => Err(Problem::Refused(why)),
        None => Ok(()),
    };
    known()?;
    let on_aws = match usable.open(&state.sealer) {
        Ok(Opened::Aws(on_aws)) => on_aws,
        Ok(Opened::Variables(_)) => return Err(Problem::Unreadable),
        Err(error) => {
            tracing::warn!("a backend on AWS cannot be used: {error:#}");
            return Err(Problem::Unreadable);
        }
    };
    let whose = For {
        person: by.owner,
        backend: backend.id,
    };
    let Ok(_place) = timeout_at(until, sessions.places.wait(whose)).await else {
        return Err(Problem::Busy);
    };
    // Somebody before may have been refused.
    known()?;
    let asked = state.aws_limit.ask(by.owner, Instant::now().into());
    asked.map_err(Problem::TooMany)?;
    let (region, policy) = (&on_aws.region, on_aws.policy());
    let session = state.sts.issue(region, on_aws.way(), &policy, whose).await;
    let session = session.map_err(|why| {
        sessions.remember(backend, why, Utc::now());
        Problem::Refused(why)
    })?;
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
