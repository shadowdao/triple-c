//! Who may see what listens on a port.
//!
//! **[`find`] alone decides that**, from the session, the owner, the port and the settings as
//! they are at one moment. A good answer is used for [`FRESH`], or a page of 400 files would
//! ask 400 times, and only good ones are remembered, so nobody can push them out with wrong
//! ones.
//!
//! The database has 5 connections in all. **Who is let in is decided on one of them at a
//! time**, so whatever becomes of it, the others are there for everybody else. Who gets no
//! answer in time is told to come back, and not that the cookie is wrong. To open, close and
//! list ports, the service uses its connections as for everything else.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant as Moment};

use anyhow::{anyhow, Context, Result};
use axum::http::HeaderMap;
use chrono::Utc;
use sqlx::{Postgres, Transaction};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep_until, timeout, timeout_at, Instant};
use uuid::Uuid;

use super::{held_back, may_use, Code, HeldBack, Kind, PortId, PortToken, COOKIE};
use crate::auth::session::{hash, is_token, read_cookie, MAX_IDLE};
use crate::error::ApiError;
use crate::hosts::PortName;
use crate::notes;
use crate::routes::AgentLimit;
use crate::settings::{self, WebPorts};
use crate::systems::{CredentialKey, SystemId};
use crate::AppState;

/// How long an answer of the database is used.
const FRESH: Duration = Duration::from_secs(10);
/// How long it is known whose cookie one was.
const KNOWN: Duration = Duration::from_secs(60 * 60);
/// How many are remembered.
const MOST_GOOD: usize = 200;
/// How long whoever asks waits for the database.
const LONGEST: Duration = Duration::from_secs(5);
/// How long it may take to get a connection to it.
const CONNECT: Duration = Duration::from_secs(2);
/// How long the database may work on one statement, in ms.
const STATEMENT: &str = "2000";
/// How long something that is open goes on if nobody can say whether it may.
const UNSURE: Duration = Duration::from_secs(30);
/// How long it waits then before it asks again.
const AGAIN: Duration = Duration::from_secs(2);
/// How often a question is asked anew because a port was closed meanwhile.
const TRIES: u32 = 3;

const BUSY: &str = "the service is busy; try again in a few seconds";

/// Somebody who may see what listens on a port, for a few seconds.
#[derive(Clone)]
pub struct Admitted {
    pub port: PortId,
    pub number: u16,
    pub kind: Kind,
    pub system: SystemId,
    pub owner: Uuid,
    /// What the database knows their session by.
    pub session: Vec<u8>,
    pub held_back: Arc<HeldBack>,
    /// The cookie, to ask again.
    cookie: Arc<Cookie>,
    /// When that was so.
    at: Instant,
}

impl fmt::Debug for Admitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Admitted")
            .field("port", &self.port.0)
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

/// Why somebody is not let in. The first is the same for a wrong cookie and none, and for a
/// name that no port has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAdmitted {
    No,
    /// There were too many wrong ones from this address.
    TooMany(Duration),
    /// Nobody can say.
    NotNow,
}

impl From<NotAdmitted> for ApiError {
    fn from(why: NotAdmitted) -> ApiError {
        match why {
            NotAdmitted::No => ApiError::Unauthenticated,
            NotAdmitted::TooMany(wait) => ApiError::TooMany(wait),
            NotAdmitted::NotNow => ApiError::Busy(BUSY),
        }
    }
}

/// The cookie of a browser at the address of a port.
struct Cookie {
    name: PortName,
    hash: Vec<u8>,
    /// What it is known by here, together with the address.
    key: CredentialKey,
}

type Answer = Result<Admitted, NotAdmitted>;

/// What came of the cookies that browsers bring, and the limit on wrong ones.
pub struct Admissions {
    /// For cookies and codes, apart from the one for agents: neither can shut out the other.
    limit: AgentLimit,
    /// The one connection to the database.
    database: Arc<Semaphore>,
    memory: Mutex<Memory>,
    /// How often [`Admissions::forget`] was called. Only changed with `memory` locked.
    forgotten: watch::Sender<u64>,
}

#[derive(Default)]
struct Memory {
    good: HashMap<CredentialKey, Admitted>,
    /// What is just being asked, for all who want to know the same.
    asked: HashMap<CredentialKey, watch::Receiver<Option<Answer>>>,
}

impl Default for Admissions {
    fn default() -> Admissions {
        Admissions {
            limit: AgentLimit::default(),
            database: Arc::new(Semaphore::new(1)),
            memory: Mutex::default(),
            forgotten: watch::Sender::new(0),
        }
    }
}

impl Admissions {
    /// Whether the browser that sent `headers` from `address` to the port `name` may see it:
    /// from memory for 10 seconds, else from the database, once for all who ask at the same
    /// time.
    pub async fn admit(
        &self,
        state: &AppState,
        name: &PortName,
        headers: &HeaderMap,
        address: Option<IpAddr>,
    ) -> Answer {
        let value = read_cookie(COOKIE, headers, &state.config.public_url);
        // What has another form was made by nobody here, so there is nothing to look up.
        let value = value
            .filter(|value| is_token(value))
            .ok_or(NotAdmitted::No)?;
        let cookie = Cookie {
            name: name.clone(),
            hash: hash(&value),
            key: key(name, &value),
        };
        self.ask(state, Arc::new(cookie), address).await
    }

    /// Whose cookie it was when it was last good, if that was within the hour. It says who
    /// has to wait, and **never who may see something**. Asks nobody.
    pub fn knows(&self, state: &AppState, name: &PortName, headers: &HeaderMap) -> Option<Uuid> {
        let value = read_cookie(COOKIE, headers, &state.config.public_url)?;
        let memory = self.memory();
        let known = memory.good.get(&key(name, &value))?;
        (known.at.elapsed() < KNOWN).then_some(known.owner)
    }

    /// Call it once it is committed that a port is closed. Nobody is let in by what was asked
    /// before, also if the answer is still on its way, and what is open ends.
    pub fn forget(&self, port: PortId) {
        let mut memory = self.memory();
        memory.good.retain(|_, admitted| admitted.port != port);
        self.forgotten.send_modify(|times| *times += 1);
    }

    /// Returns when somebody who was admitted may not see the port any more, or if nobody
    /// could say so for 30 seconds.
    pub async fn ended(&self, state: &AppState, admitted: &Admitted) {
        let mut forgotten = self.forgotten.subscribe();
        let mut at = admitted.at;
        loop {
            // Marks it as seen, so that whatever is closed from now on wakes this.
            forgotten.borrow_and_update();
            let give_up = at + UNSURE;
            // Also the first time: the port may have been closed since.
            let look = self.ask(state, admitted.cookie.clone(), None);
            let next = match timeout_at(give_up, look).await {
                Ok(Ok(now)) => {
                    at = now.at;
                    at + FRESH
                }
                Ok(Err(NotAdmitted::No)) | Err(_) => return,
                Ok(Err(_)) => Instant::now() + AGAIN,
            };
            if Instant::now() >= at + UNSURE {
                return;
            }
            tokio::select! {
                () = sleep_until(next.min(at + UNSURE)) => {}
                // The sender is in `self`.
                _ = forgotten.changed() => {}
            }
        }
    }

    async fn ask(&self, state: &AppState, cookie: Arc<Cookie>, address: Option<IpAddr>) -> Answer {
        let key = cookie.key;
        let mut answer = {
            let mut memory = self.memory();
            if let Some(admitted) = memory.good.get(&key) {
                if admitted.at.elapsed() < FRESH {
                    return Ok(admitted.clone());
                }
            }
            // One whose sender is gone will never say anything.
            let asked = memory.asked.get(&key);
            match asked.filter(|asked| asked.has_changed().is_ok()) {
                Some(asked) => asked.clone(),
                None => {
                    let place = self.limit.admit(address, key, Moment::now());
                    let place = place.map_err(NotAdmitted::TooMany)?;
                    let (sender, answer) = watch::channel(None);
                    memory.asked.insert(key, answer.clone());
                    let state = state.clone();
                    // To its end, whoever still waits for it: what was wrong has to count, and
                    // the connection is in use until then.
                    state.sockets.clone().spawn(async move {
                        let found = state.ports.find_out(&state, &cookie).await;
                        let limit = &state.ports.limit;
                        match &found {
                            Ok(_) => limit.is_good(key, Moment::now()),
                            Err(NotAdmitted::No) => limit.failed(address, key, Moment::now()),
                            Err(_) => {}
                        }
                        sender.send_replace(Some(found));
                        drop(place);
                    });
                    answer
                }
            }
        };
        let answer = timeout(LONGEST, answer.wait_for(Option::is_some)).await;
        match answer {
            Ok(Ok(answer)) => answer.clone().unwrap_or(Err(NotAdmitted::NotNow)),
            _ => Err(NotAdmitted::NotNow),
        }
    }

    /// Asks the database, and remembers what is good.
    async fn find_out(&self, state: &AppState, cookie: &Arc<Cookie>) -> Answer {
        for _ in 0..TRIES {
            let before = *self.forgotten.borrow();
            let at = Instant::now();
            let found = self.look(state, cookie, at).await;
            let mut memory = self.memory();
            if found.is_ok() && *self.forgotten.borrow() != before {
                // It may be about a port that was closed since.
                continue;
            }
            memory.asked.remove(&cookie.key);
            match &found {
                Ok(admitted) => memory.remember(cookie.key, admitted.clone()),
                Err(NotAdmitted::No) => drop(memory.good.remove(&cookie.key)),
                // What it was is still known, but too old to let anybody in.
                Err(_) => {}
            }
            return found;
        }
        self.memory().asked.remove(&cookie.key);
        Err(NotAdmitted::NotNow)
    }

    async fn look(&self, state: &AppState, cookie: &Arc<Cookie>, at: Instant) -> Answer {
        let found = async {
            let mut work = self.begin(state, Reads::Only).await?;
            let found = find(&mut work.tx, state, cookie, at).await?;
            work.tx.commit().await.context("cannot look up a port")?;
            Ok(found)
        };
        match found.await {
            Ok(Some(admitted)) => Ok(admitted),
            Ok(None) => Err(NotAdmitted::No),
            Err(ApiError::Busy(_)) => Err(NotAdmitted::NotNow),
            Err(ApiError::Internal(cause)) => {
                tracing::warn!("nobody can say who may see a port: {cause:#}");
                Err(NotAdmitted::NotNow)
            }
            Err(_) => Err(NotAdmitted::NotNow),
        }
    }

    /// The one connection that ports use. Whatever has it goes on to its end, or the
    /// database would still be busy with it when the next one begins.
    async fn begin(&self, state: &AppState, reads: Reads) -> Result<Work, ApiError> {
        let place = timeout(LONGEST, self.database.clone().acquire_owned()).await;
        let place = place.map_err(|_| ApiError::Busy(BUSY))?;
        let place = place.context("nobody closes this")?;
        let begin = match reads {
            // All of it as of one moment.
            Reads::Only => "BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY",
            Reads::AndWrites => "BEGIN",
        };
        let begin = timeout(CONNECT, state.pool.begin_with(begin)).await;
        let begin = begin.map_err(|_| ApiError::Busy(BUSY))?;
        let mut tx = begin.context("cannot begin with a port")?;
        sqlx::query("SELECT set_config('statement_timeout', $1, true)")
            .bind(STATEMENT)
            .execute(&mut *tx)
            .await
            .context("cannot limit the time for a port")?;
        Ok(Work { tx, _place: place })
    }

    /// Does `work` in a transaction, saves it, and says `then` what came of it before
    /// anything else of ports is done. Also if whoever waits for it goes away.
    pub(crate) async fn change<T, F>(
        &self,
        state: &AppState,
        work: impl FnOnce(Transaction<'static, Postgres>) -> F + Send + 'static,
        then: impl FnOnce(&AppState, &T) + Send + 'static,
    ) -> Result<T, ApiError>
    where
        T: Send + 'static,
        F: Future<Output = Result<(T, Transaction<'static, Postgres>), ApiError>> + Send,
    {
        let of = state.clone();
        let done = notes::to_the_end(&state.sockets, async move {
            let Work { tx, _place } = of.ports.begin(&of, Reads::AndWrites).await?;
            let (done, tx) = work(tx).await?;
            tx.commit().await.context("cannot save what a port needs")?;
            then(&of, &done);
            Ok(done)
        });
        let done = timeout(LONGEST + CONNECT, done).await;
        match done.unwrap_or(Err(ApiError::Busy(BUSY))) {
            Err(ApiError::Internal(cause)) if notes::is_passing(&cause) => {
                tracing::warn!("a port could not be opened now: {cause:#}");
                Err(ApiError::Busy(BUSY))
            }
            done => done,
        }
    }

    /// The code was made for whoever asked: strangers at the same address hold it up no more.
    pub(crate) fn handed_out(&self, name: &PortName, code: &Code) {
        self.limit.is_good(key(name, code.expose()), Moment::now());
    }

    /// Lets somebody try a code, or says how long to wait. What is returned is held until
    /// that is done.
    pub(super) fn may_try(
        &self,
        name: &PortName,
        code: &Code,
        address: Option<IpAddr>,
    ) -> Result<Option<OwnedSemaphorePermit>, ApiError> {
        let key = key(name, code.expose());
        let place = self.limit.admit(address, key, Moment::now());
        place.map_err(ApiError::TooMany)
    }

    /// What came of it.
    pub(super) fn tried(
        &self,
        name: &PortName,
        code: &Code,
        address: Option<IpAddr>,
        token: Option<&PortToken>,
    ) {
        match token {
            Some(token) => self.limit.is_good(key(name, token.expose()), Moment::now()),
            None => self
                .limit
                .failed(address, key(name, code.expose()), Moment::now()),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Memory {
    fn remember(&mut self, key: CredentialKey, admitted: Admitted) {
        self.good.insert(key, admitted);
        if self.good.len() > MOST_GOOD {
            let oldest = self.good.iter().min_by_key(|(_, one)| one.at);
            if let Some(oldest) = oldest.map(|(key, _)| *key) {
                self.good.remove(&oldest);
            }
        }
    }
}

enum Reads {
    Only,
    AndWrites,
}

struct Work {
    tx: Transaction<'static, Postgres>,
    // After the transaction, which is dropped first.
    _place: OwnedSemaphorePermit,
}

/// What a cookie or code is known by here. With the name: the same at another address is
/// another one, and says nothing about the first.
fn key(name: &PortName, secret: &str) -> CredentialKey {
    CredentialKey::of(&format!("{}.{secret}", name.as_str()))
}

/// Whether whoever has `cookie` may see the port now, and what is to be known of it. **This
/// alone decides that**: they still have the session it was made for, they own the system and
/// did when the port was opened, it is still open, they are not blocked, and the settings
/// and rules allow it. `tx` shows all of that as of one moment.
async fn find(
    tx: &mut Transaction<'_, Postgres>,
    state: &AppState,
    cookie: &Arc<Cookie>,
    at: Instant,
) -> Result<Option<Admitted>, ApiError> {
    #[derive(sqlx::FromRow)]
    struct Found {
        id: PortId,
        port: i32,
        kind: Kind,
        system_id: SystemId,
        owner_id: Uuid,
        session_hash: Vec<u8>,
        held_back: Vec<String>,
    }
    let now = Utc::now();
    let found: Option<Found> = sqlx::query_as(
        "SELECT p.id, p.port, p.kind, p.system_id, p.owner_id, c.session_hash, c.held_back
         FROM port_sessions c
             JOIN ports p ON p.id = c.port_id
             JOIN systems s ON s.id = p.system_id AND s.owner_id = p.owner_id
             JOIN sessions n ON n.token_hash = c.session_hash AND n.user_id = p.owner_id
             JOIN users u ON u.id = p.owner_id
         WHERE c.token_hash = $1 AND p.name = $2 AND NOT u.blocked
             AND n.last_seen_at > $3 AND n.created_at > $4",
    )
    .bind(&cookie.hash)
    .bind(cookie.name.as_str())
    .bind(now - MAX_IDLE)
    .bind(now - state.config.session_max_age)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up who may see a port")?;
    let Some(found) = found else {
        return Ok(None);
    };
    let levels = settings::find(&mut **tx, Some(found.owner_id), Some(found.system_id)).await?;
    if levels.effective().web_ports() == WebPorts::Off {
        return Ok(None);
    }
    if !may_use(tx, found.owner_id, found.kind).await? {
        return Ok(None);
    }
    let number = u16::try_from(found.port);
    Ok(Some(Admitted {
        port: found.id,
        number: number.map_err(|_| anyhow!("a port has a number that is none"))?,
        kind: found.kind,
        system: found.system_id,
        owner: found.owner_id,
        session: found.session_hash,
        held_back: held_back(found.held_back),
        cookie: cookie.clone(),
        at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_oldest_makes_room_for_the_newest() {
        let mut memory = Memory::default();
        let name = PortName::random().unwrap();
        let mut keys = Vec::new();
        for number in 0..=MOST_GOOD {
            let key = key(&name, &number.to_string());
            keys.push(key);
            let hash = Vec::new();
            let cookie = Cookie {
                name: name.clone(),
                hash,
                key,
            };
            let admitted = Admitted {
                port: PortId(Uuid::nil()),
                number: 3000,
                kind: Kind::Program,
                system: SystemId(Uuid::nil()),
                owner: Uuid::nil(),
                session: Vec::new(),
                held_back: held_back(Vec::new()),
                cookie: Arc::new(cookie),
                at: Instant::now(),
            };
            memory.remember(key, admitted);
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(memory.good.len(), MOST_GOOD);
        assert!(!memory.good.contains_key(&keys[0]));
        assert!(memory.good.contains_key(&keys[1]));
        assert!(memory.good.contains_key(&keys[MOST_GOOD]));
    }
}
