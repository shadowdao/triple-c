//! How many sign-ins, and how many connections from machines, the service
//! takes on. Anybody can start one, and each costs work here, and sign-ins at
//! the provider too. The limits are for everybody together. For sign-ins, one
//! for each address is the reverse proxy's part. Machines also have one here
//! for each credential, and for each address from which they fail to prove
//! which system they are.
//!
//! And how often agents ask for notes, and with which credentials, how often somebody can
//! come with a wrong API token, and how much a user or a token can add to the activity
//! log, which is kept for a year.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use super::sign_in;
use crate::auth::CurrentUser;
use crate::client_address::{customer, network};
use crate::error::ApiError;
use crate::memory::table;
use crate::ports::PortId;
use crate::systems::{CredentialKey, SystemId};
use crate::terminals::TerminalId;

/// The limit on sign-ins.
pub struct SignInLimit(Rate);

/// A token bucket, and a number of places for the requests in progress.
struct Rate {
    per_second: f64,
    burst: f64,
    bucket: Mutex<Bucket>,
    places: Arc<Semaphore>,
}

struct Bucket {
    tokens: f64,
    filled_at: Instant,
}

impl Default for SignInLimit {
    fn default() -> SignInLimit {
        SignInLimit::new(20, 60, 16)
    }
}

impl SignInLimit {
    /// Allows `per_second` requests a second, `burst` at once after a quiet
    /// time, and `in_progress` that have not been answered.
    pub fn new(per_second: u32, burst: u32, in_progress: usize) -> SignInLimit {
        SignInLimit(Rate::new(per_second, burst, in_progress))
    }

    /// See [`Rate::admit`].
    fn admit(&self, now: Instant) -> Option<OwnedSemaphorePermit> {
        self.0.admit(now)
    }
}

impl Rate {
    fn new(per_second: u32, burst: u32, in_progress: usize) -> Rate {
        Rate {
            per_second: per_second.into(),
            burst: burst.into(),
            bucket: Mutex::new(Bucket {
                tokens: burst.into(),
                filled_at: Instant::now(),
            }),
            places: Arc::new(Semaphore::new(in_progress)),
        }
    }

    /// A place for a request that arrives at `now`, which it has until this is
    /// dropped. `None` if there is no room.
    fn admit(&self, now: Instant) -> Option<OwnedSemaphorePermit> {
        let place = self.places.clone().try_acquire_owned().ok()?;
        let mut bucket = self.bucket.lock().unwrap_or_else(PoisonError::into_inner);
        // Zero if another request, with a later `now`, was first.
        let passed = now.saturating_duration_since(bucket.filled_at);
        bucket.tokens = (bucket.tokens + passed.as_secs_f64() * self.per_second).min(self.burst);
        bucket.filled_at = bucket.filled_at.max(now);
        if bucket.tokens < 1.0 {
            return None;
        }
        bucket.tokens -= 1.0;
        Some(place)
    }
}

const MINUTE: Duration = Duration::from_secs(60);
const TEN_MINUTES: Duration = Duration::from_secs(10 * 60);
/// How long a credential counts as good after it was last seen to be.
const GOOD_FOR: Duration = Duration::from_secs(60 * 60);
/// How many addresses, credentials or users each limit remembers.
const MOST_KEYS: usize = 10_000;

/// The limit on connections from machines.
pub struct ConnectLimit {
    everybody: Rate,
    /// The failures of each address: 30 in 10 minutes.
    failures: Mutex<Counts<Origin>>,
    /// The attempts with each credential, good or not: 10 a minute. The
    /// connector's own waits keep to that: see `web/connector/src/backoff.rs`.
    attempts: Mutex<Counts<CredentialKey>>,
    /// The credentials that were good lately, and when last.
    good: Mutex<HashMap<CredentialKey, Instant>>,
}

impl Default for ConnectLimit {
    fn default() -> ConnectLimit {
        ConnectLimit::new(20, 200, 32)
    }
}

impl ConnectLimit {
    /// As [`SignInLimit::new`]. The limits on an address and on a credential
    /// are always the same.
    pub fn new(per_second: u32, burst: u32, in_progress: usize) -> ConnectLimit {
        ConnectLimit {
            everybody: Rate::new(per_second, burst, in_progress),
            failures: Mutex::new(Counts::new(30, TEN_MINUTES)),
            attempts: Mutex::new(Counts::new(10, MINUTE)),
            good: Mutex::default(),
        }
    }

    /// A place for an attempt from `address`, which it has until this is
    /// dropped, or how long to wait. One that is refused uses up nothing, least
    /// of all what others need.
    ///
    /// An address that has failed too often is refused, but for a credential
    /// that was good lately: the failures are those of other machines there.
    pub(super) fn admit(
        &self,
        address: Option<IpAddr>,
        credential: Option<CredentialKey>,
        now: Instant,
    ) -> Result<OwnedSemaphorePermit, Duration> {
        if !credential.is_some_and(|key| self.was_good(key, now)) {
            if let Some(wait) = locked(&self.failures).wait(&origin(address), now) {
                return Err(wait);
            }
        }
        // Held to the end, or two at once could both be the tenth.
        let mut attempts = locked(&self.attempts);
        if let Some(wait) = credential.and_then(|key| attempts.wait(&key, now)) {
            return Err(wait);
        }
        let place = self.everybody.admit(now).ok_or(Duration::from_secs(1))?;
        if let Some(key) = credential {
            attempts.add(key, now);
        }
        Ok(place)
    }

    /// Counts a failed attempt from `address`.
    pub(super) fn failed(
        &self,
        address: Option<IpAddr>,
        credential: Option<CredentialKey>,
        now: Instant,
    ) {
        if let Some(key) = credential {
            locked(&self.good).remove(&key);
        }
        locked(&self.failures).add(origin(address), now);
    }

    /// Remembers that `credential` is good now.
    pub(super) fn is_good(&self, credential: CredentialKey, now: Instant) {
        remember(&mut locked(&self.good), credential, now, MOST_KEYS);
    }

    fn was_good(&self, credential: CredentialKey, now: Instant) -> bool {
        is_remembered(&locked(&self.good), credential, now)
    }
}

type Good = HashMap<CredentialKey, Instant>;

/// Of more than `most`, the one that was not seen for the longest is forgotten.
fn remember(good: &mut Good, credential: CredentialKey, now: Instant, most: usize) {
    if !good.contains_key(&credential) {
        good.retain(|_, at| now.saturating_duration_since(*at) < GOOD_FOR);
        if good.len() >= most {
            let oldest = good.iter().min_by_key(|(_, at)| **at);
            if let Some(oldest) = oldest.map(|(key, _)| *key) {
                good.remove(&oldest);
            }
        }
    }
    good.insert(credential, now);
}

fn is_remembered(good: &Good, credential: CredentialKey, now: Instant) -> bool {
    let at = good.get(&credential);
    at.is_some_and(|at| now.saturating_duration_since(*at) < GOOD_FOR)
}

/// The limit on wrong API tokens: 30 in 10 minutes for each address, and for
/// everybody together as [`SignInLimit`]. A token that was good within the hour is
/// not held up by others at its address, nor by strangers.
pub struct TokenLimit(ConnectLimit);

impl Default for TokenLimit {
    fn default() -> TokenLimit {
        TokenLimit(ConnectLimit::new(20, 60, 16))
    }
}

impl TokenLimit {
    /// As [`ConnectLimit::admit`], without a limit for each token, and with no
    /// place for one that was good lately. `token` is `None` if what was sent is
    /// none.
    pub(crate) fn admit(
        &self,
        address: Option<IpAddr>,
        token: Option<CredentialKey>,
        now: Instant,
    ) -> Result<Option<OwnedSemaphorePermit>, Duration> {
        if token.is_some_and(|key| self.0.was_good(key, now)) {
            return Ok(None);
        }
        self.0.admit(address, None, now).map(Some)
    }

    pub(crate) fn failed(
        &self,
        address: Option<IpAddr>,
        token: Option<CredentialKey>,
        now: Instant,
    ) {
        self.0.failed(address, token, now);
    }

    pub(crate) fn is_good(&self, token: CredentialKey, now: Instant) {
        self.0.is_good(token, now);
    }
}

/// The limit on looking up the credentials of agents at `/mcp`. It is apart from that on
/// API tokens, so that neither can shut out the other.
///
/// The Claude of a terminal that has ended goes on and asks again and again, and that is
/// no guessing. So a wrong credential counts once for its address, however often it
/// comes, and is held up by itself. One that was good within the hour is not held up by
/// others at its address, nor by strangers.
pub struct AgentLimit {
    /// For those that were not good lately: 20 a second, 60 at once, 16 in progress.
    everybody: Rate,
    /// The wrong ones of each address: 30 in 10 minutes.
    failures: Mutex<Counts<Origin>>,
    /// Those that were counted there.
    counted: Mutex<Counts<CredentialKey>>,
    /// How often each was wrong: 10 times a minute.
    wrong: Mutex<Counts<CredentialKey>>,
    /// How often each was asked for, good or not: 300 a minute, as many requests as a
    /// person has at `/mcp`.
    asked: Mutex<Counts<CredentialKey>>,
    good: Mutex<Good>,
    keys: usize,
    /// What `failures` has for an address.
    by: fn(IpAddr) -> IpAddr,
}

/// How many credentials and addresses each part of [`AgentLimit`] remembers: together at
/// most about 1 MiB. Whoever makes it forget some has gained a few more tries.
const MOST_OF_AGENTS: usize = 2_000;

impl Default for AgentLimit {
    fn default() -> AgentLimit {
        AgentLimit::of(300, MOST_OF_AGENTS)
    }
}

impl AgentLimit {
    /// Each credential can be asked for `most` times a minute, and `keys` are remembered.
    fn of(most: u32, keys: usize) -> AgentLimit {
        AgentLimit {
            everybody: Rate::new(20, 60, 16),
            failures: Mutex::new(Counts::of_few(30, TEN_MINUTES, keys)),
            counted: Mutex::new(Counts::of_few(1, TEN_MINUTES, keys)),
            wrong: Mutex::new(Counts::of_few(10, MINUTE, keys)),
            asked: Mutex::new(Counts::of_few(most, MINUTE, keys)),
            good: Mutex::default(),
            keys,
            by: network,
        }
    }
}

impl AgentLimit {
    /// Lets a credential be looked up, or says how long to wait. What is returned is held
    /// until that is done; one that was good lately needs no place.
    pub(crate) fn admit(
        &self,
        address: Option<IpAddr>,
        credential: CredentialKey,
        now: Instant,
    ) -> Result<Option<OwnedSemaphorePermit>, Duration> {
        // Held to the end, or two at once could both be the last.
        let mut asked = locked(&self.asked);
        if let Some(wait) = asked.wait(&credential, now) {
            return Err(wait);
        }
        let place = if is_remembered(&locked(&self.good), credential, now) {
            None
        } else {
            // First what is its own, which says best how long to wait.
            let wait = locked(&self.wrong).wait(&credential, now);
            let wait = wait.or_else(|| locked(&self.failures).wait(&address.map(self.by), now));
            if let Some(wait) = wait {
                return Err(wait);
            }
            Some(self.everybody.admit(now).ok_or(Duration::from_secs(1))?)
        };
        asked.add(credential, now);
        Ok(place)
    }

    pub(crate) fn failed(&self, address: Option<IpAddr>, credential: CredentialKey, now: Instant) {
        locked(&self.good).remove(&credential);
        locked(&self.wrong).add(credential, now);
        if locked(&self.counted).spend(credential, now).is_ok() {
            locked(&self.failures).add(address.map(self.by), now);
        }
    }

    pub(crate) fn is_good(&self, credential: CredentialKey, now: Instant) {
        remember(&mut locked(&self.good), credential, now, self.keys);
    }
}

/// How many each part of [`MoveLimit`] remembers. Few, for the memory that is left, but more
/// than there are copies at once: passes that are good are only forgotten for others that
/// are. Strangers from many addresses are held up by the limit for everybody together.
const MOST_OF_MOVES: usize = 56;
/// How often the app of one move can ask in a minute.
pub(crate) const REQUESTS_OF_MOVE: u32 = 2400;
/// What all of it takes at most.
pub(crate) const MOVE_LIMIT: usize = of_credentials(MOST_OF_MOVES);

/// The limit on codes and passes of the desktop app, as for those at `/mcp` and apart from
/// them and from API tokens, so that none stops another. Each can ask 2400 times a minute:
/// that is 20 MiB a second in pieces of 512 KiB. Failures count for a [`customer`], who has more
/// networks than are remembered.
pub struct MoveLimit(AgentLimit);

impl Default for MoveLimit {
    fn default() -> MoveLimit {
        MoveLimit(AgentLimit {
            by: customer,
            ..AgentLimit::of(REQUESTS_OF_MOVE, MOST_OF_MOVES)
        })
    }
}

impl std::ops::Deref for MoveLimit {
    type Target = AgentLimit;

    fn deref(&self) -> &AgentLimit {
        &self.0
    }
}

/// The same for each part of [`AwsLimit`].
const MOST_OF_AWS: usize = 800;
/// What all of [`AwsLimit`] takes at most.
pub(crate) const AWS_LIMIT: usize = of_credentials(MOST_OF_AWS) + counts::<Uuid>(MOST_OF_AWS);

/// What an [`AgentLimit`] of so many takes.
const fn of_credentials(keys: usize) -> usize {
    counts::<Origin>(keys)
        + 3 * counts::<CredentialKey>(keys)
        + table::<CredentialKey, Instant>(keys)
}

/// What [`Counts`] of so many take.
const fn counts<K>(keys: usize) -> usize {
    table::<K, (u32, Instant)>(keys) + keys.next_power_of_two() * size_of::<K>()
}

/// The limits on asking for credentials of AWS. They are apart from those at `/mcp`, so that
/// neither stops the other.
pub struct AwsLimit {
    /// As at `/mcp`, but each terminal can ask 120 times a minute.
    pub(crate) terminals: Arc<AgentLimit>,
    /// How often AWS is asked for each person: 60 times a minute.
    people: Mutex<Counts<Uuid>>,
}

impl Default for AwsLimit {
    fn default() -> AwsLimit {
        AwsLimit {
            terminals: Arc::new(AgentLimit::of(120, MOST_OF_AWS)),
            people: Mutex::new(Counts::of_few(60, MINUTE, MOST_OF_AWS)),
        }
    }
}

impl AwsLimit {
    /// Counts a request to AWS, or says how long to wait.
    pub(crate) fn ask(&self, person: Uuid, now: Instant) -> Result<(), Duration> {
        locked(&self.people).spend(person, now)
    }
}

/// The limit on what a person's agents ask at `/mcp`, all of them together.
pub struct NotesLimit {
    /// Uses of a tool: 60 a minute, of which 20 can be changes.
    calls: Mutex<Counts<Uuid>>,
    changes: Mutex<Counts<Uuid>>,
    /// Requests of whatever sort: 300 a minute. Each terminal that opens sends about
    /// five before anything is asked for.
    requests: Mutex<Counts<Uuid>>,
}

impl Default for NotesLimit {
    fn default() -> NotesLimit {
        NotesLimit {
            requests: Mutex::new(Counts::new(300, MINUTE)),
            calls: Mutex::new(Counts::new(60, MINUTE)),
            changes: Mutex::new(Counts::new(20, MINUTE)),
        }
    }
}

impl NotesLimit {
    /// Counts a request, or says how long to wait.
    pub(super) fn request(&self, owner: Uuid, now: Instant) -> Result<(), Duration> {
        locked(&self.requests).spend(owner, now)
    }

    /// The same for the use of a tool. One that is refused does not count.
    pub(super) fn call(&self, owner: Uuid, is_change: bool, now: Instant) -> Result<(), Duration> {
        // Held to the end, or two at once could both be the last.
        let mut changes = locked(&self.changes);
        if let Some(wait) = changes.wait(&owner, now).filter(|_| is_change) {
            return Err(wait);
        }
        locked(&self.calls).spend(owner, now)?;
        if is_change {
            changes.add(owner, now);
        }
        Ok(())
    }
}

/// Who attaches to what. The machine chooses which terminals it says it has, so
/// the same one on two systems is not the same; and somebody elsewhere may be
/// somebody else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Attaching {
    user: Uuid,
    system: SystemId,
    terminal: TerminalId,
    from: Origin,
}

impl Attaching {
    pub(super) fn new(user: &CurrentUser, system: SystemId, terminal: TerminalId) -> Attaching {
        Attaching {
            user: user.id,
            system,
            terminal,
            from: origin(user.address),
        }
    }
}

/// Whose browser is let in at which port, and from where.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Entering {
    user: Uuid,
    port: PortId,
    from: Origin,
}

impl Entering {
    pub(super) fn new(user: &CurrentUser, port: PortId) -> Entering {
        Entering {
            user: user.id,
            port,
            from: origin(user.address),
        }
    }
}

/// Who looks at the files of which system, and from where.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Browsing {
    user: Uuid,
    system: SystemId,
    from: Origin,
}

impl Browsing {
    pub(super) fn new(user: &CurrentUser, system: SystemId) -> Browsing {
        Browsing {
            user: user.id,
            system,
            from: origin(user.address),
        }
    }
}

/// Who has the computer of which backend woken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Waking {
    pub user: Uuid,
    pub backend: Uuid,
}

/// The limit on what users do that is recorded, and that costs them nothing.
pub struct ActivityLimit {
    /// Everything that is changed: 30 a minute, for each user and each API token. A
    /// route spends it once they are known to be allowed to, so that asking for
    /// what is not theirs is none.
    changes: Mutex<Counts<Uuid>>,
    /// Entries about attaching: 30 a minute. A system can claim to have any
    /// terminal, so that one entry for each is no limit by itself.
    attaching: Mutex<Counts<Uuid>>,
    /// Who was recorded to attach to what: once in 10 minutes.
    attached: Mutex<Counts<Attaching>>,
    /// Sign-ins on systems that are finished, or tried to be: 10 a minute.
    finishing: Mutex<Counts<Uuid>>,
    /// Parts of an export of notes: 600 a minute, about 60 MiB. The page waits when it has
    /// had those, so that the largest gets through.
    exports: Mutex<Counts<Uuid>>,
    /// Recordings that are written down: 20 a minute.
    dictating: Mutex<Counts<Uuid>>,
    /// Answers and announcements that are read aloud: 60 a minute. A page asks for the
    /// latter by itself.
    speaking: Mutex<Counts<Uuid>>,
    /// Codes for ports: 60 a minute. A page asks for them by itself.
    entering: Mutex<Counts<Uuid>>,
    /// Who was recorded to enter which port: once in 10 minutes.
    entered: Mutex<Counts<Entering>>,
    /// Looks at a backend that may sleep: 60 a minute. A page that waits for one asks about
    /// every five seconds.
    waking: Mutex<Counts<Uuid>>,
    /// Who was recorded to wake which: once in 10 minutes.
    woken: Mutex<Counts<Waking>>,
    /// SSH keys that are read: 20 a minute. One with a passphrase keeps a processor busy for a
    /// second or two, also if the passphrase is wrong.
    unlocking: Mutex<Counts<Uuid>>,
    /// What is asked about files: 120 a minute. That is a folder every half second, or 20,000
    /// entries in 40 requests.
    browsing: Mutex<Counts<Uuid>>,
    /// Pieces of uploads: 2400 a minute, as those of a move.
    uploading: Mutex<Counts<Uuid>>,
    /// Who was recorded to look at which: once in 10 minutes.
    browsed: Mutex<Counts<Browsing>>,
}

impl Default for ActivityLimit {
    fn default() -> ActivityLimit {
        ActivityLimit::with_exports(600)
    }
}

impl ActivityLimit {
    /// The usual one, but with so many changes in a minute.
    pub fn with_changes(most: u32) -> ActivityLimit {
        ActivityLimit {
            changes: Mutex::new(Counts::new(most, MINUTE)),
            ..ActivityLimit::default()
        }
    }

    /// The usual one, but with so many parts of an export in a minute.
    pub fn with_exports(most: u32) -> ActivityLimit {
        ActivityLimit {
            changes: Mutex::new(Counts::new(30, MINUTE)),
            attaching: Mutex::new(Counts::new(30, MINUTE)),
            attached: Mutex::new(Counts::new(1, TEN_MINUTES)),
            finishing: Mutex::new(Counts::new(10, MINUTE)),
            exports: Mutex::new(Counts::new(most, MINUTE)),
            dictating: Mutex::new(Counts::new(20, MINUTE)),
            speaking: Mutex::new(Counts::new(60, MINUTE)),
            entering: Mutex::new(Counts::new(60, MINUTE)),
            entered: Mutex::new(Counts::new(1, TEN_MINUTES)),
            waking: Mutex::new(Counts::new(60, MINUTE)),
            woken: Mutex::new(Counts::new(1, TEN_MINUTES)),
            unlocking: Mutex::new(Counts::new(20, MINUTE)),
            browsing: Mutex::new(Counts::new(120, MINUTE)),
            uploading: Mutex::new(Counts::new(REQUESTS_OF_MOVE, MINUTE)),
            browsed: Mutex::new(Counts::new(1, TEN_MINUTES)),
        }
    }
}

impl ActivityLimit {
    /// Counts a change that `user`, or the token with this ID, is about to make, if
    /// they may.
    pub(super) fn change(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.changes).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Counts a part of an export of notes, if `user` may have one more.
    pub(super) fn export(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.exports).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Counts a recording that is to be written down, if `user` may have one more.
    pub(super) fn dictate(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.dictating).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Counts something that is to be read aloud, if `user` may have one more.
    pub(super) fn speak(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.speaking).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Counts a sign-in that `user` is about to finish on a system, if they may.
    /// It is a change too, since it is recorded.
    pub(super) fn finish(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        // Held to the end, or two at once could both be the tenth.
        let mut finishing = locked(&self.finishing);
        if let Some(wait) = finishing.wait(&user, now) {
            return Err(ApiError::TooMany(wait));
        }
        self.change(user, now)?;
        finishing.add(user, now);
        Ok(())
    }

    /// Whether to record this, which counts, or that the user may not do it.
    /// Once it is recorded, say so with [`ActivityLimit::attached`]: until then
    /// two at once are both recorded.
    pub(super) fn attach(&self, what: Attaching, now: Instant) -> Result<bool, ApiError> {
        if locked(&self.attached).wait(&what, now).is_some() {
            return Ok(false);
        }
        let spent = locked(&self.attaching).spend(what.user, now);
        spent.map(|()| true).map_err(ApiError::TooMany)
    }

    pub(super) fn attached(&self, what: Attaching, now: Instant) {
        locked(&self.attached).add(what, now);
    }

    /// Counts a code for a port that `user` asks for, if they may have one more.
    pub(super) fn enter(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.entering).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Whether to record this. Once it is recorded, say so with
    /// [`ActivityLimit::entered`].
    pub(super) fn is_first_entry(&self, what: Entering, now: Instant) -> bool {
        locked(&self.entered).wait(&what, now).is_none()
    }

    pub(super) fn entered(&self, what: Entering, now: Instant) {
        locked(&self.entered).add(what, now);
    }

    /// Counts what `user` asks about files, if they may ask once more.
    pub(super) fn browse(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.browsing).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Counts a piece of an upload in the same way.
    pub(super) fn upload(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.uploading).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Whether to record this. Once it is recorded, say so with
    /// [`ActivityLimit::browsed`].
    pub(super) fn is_first_look(&self, what: Browsing, now: Instant) -> bool {
        locked(&self.browsed).wait(&what, now).is_none()
    }

    pub(super) fn browsed(&self, what: Browsing, now: Instant) {
        locked(&self.browsed).add(what, now);
    }

    /// Counts an SSH key that is to be read, if `user`, or the token with this ID, may have
    /// one more read.
    pub(super) fn unlock(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.unlocking).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Counts a look at a backend that may sleep, if `user` may have one more.
    pub(super) fn wake(&self, user: Uuid, now: Instant) -> Result<(), ApiError> {
        let spent = locked(&self.waking).spend(user, now);
        spent.map_err(ApiError::TooMany)
    }

    /// Whether to record this. Of two at once only the first is.
    pub(super) fn is_first_waking(&self, what: Waking, now: Instant) -> bool {
        locked(&self.woken).spend(what, now).is_ok()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What failures are counted by: [`network`]. Requests without an address count
/// together.
type Origin = Option<IpAddr>;

fn origin(address: Option<IpAddr>) -> Origin {
    address.map(network)
}

/// How often each of many did something lately. Each is remembered for
/// `period` from its first time, and then starts afresh. Of more than
/// `most_keys`, the oldest is forgotten.
struct Counts<K> {
    /// How often each may within `period`.
    most: u32,
    period: Duration,
    most_keys: usize,
    /// How many times there were, and when the first was.
    counts: HashMap<K, (u32, Instant)>,
    /// The keys of `counts` in the order they came, which is also that in
    /// which they expire: only the front needs looking at.
    order: VecDeque<K>,
}

impl<K: Copy + Eq + Hash> Counts<K> {
    fn new(most: u32, period: Duration) -> Counts<K> {
        Counts {
            most,
            period,
            most_keys: MOST_KEYS,
            counts: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn of_few(most: u32, period: Duration, most_keys: usize) -> Counts<K> {
        Counts {
            most_keys,
            ..Counts::new(most, period)
        }
    }

    fn forget_expired(&mut self, now: Instant) {
        while let Some(oldest) = self.order.front() {
            let (_, since) = self.counts[oldest];
            if now.saturating_duration_since(since) < self.period {
                break;
            }
            self.forget_oldest();
        }
    }

    fn forget_oldest(&mut self) {
        if let Some(oldest) = self.order.pop_front() {
            self.counts.remove(&oldest);
        }
    }

    /// How long `key` must wait, if that was too often.
    fn wait(&mut self, key: &K, now: Instant) -> Option<Duration> {
        self.forget_expired(now);
        let (count, since) = self.counts.get(key)?;
        let passed = now.saturating_duration_since(*since);
        (*count >= self.most).then(|| self.period.saturating_sub(passed))
    }

    fn add(&mut self, key: K, now: Instant) {
        self.forget_expired(now);
        if let Some((count, _)) = self.counts.get_mut(&key) {
            *count = count.saturating_add(1);
            return;
        }
        if self.order.len() >= self.most_keys {
            self.forget_oldest();
        }
        self.counts.insert(key, (1, now));
        self.order.push_back(key);
    }

    /// Counts one more time, or says how long to wait and does not.
    fn spend(&mut self, key: K, now: Instant) -> Result<(), Duration> {
        match self.wait(&key, now) {
            Some(wait) => Err(wait),
            None => {
                self.add(key, now);
                Ok(())
            }
        }
    }
}

/// Lets a request through to its handler if there is room for it.
pub(super) async fn sign_ins(
    State(limit): State<Arc<SignInLimit>>,
    request: Request,
    next: Next,
) -> Response {
    // Any page can have pictures and frames, and would use up everybody's places with
    // them. People get here by a link or from the provider.
    let mut kinds = request.headers().get_all("sec-fetch-dest").iter();
    if kinds.any(|kind| kind != "document") {
        return ApiError::Forbidden.into_response();
    }
    let Some(_place) = limit.admit(Instant::now()) else {
        return sign_in::busy();
    };
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// How many of 1000 requests at `now` are let through, one after another.
    fn admitted(limit: &SignInLimit, now: Instant) -> usize {
        (0..1000).filter(|_| limit.admit(now).is_some()).count()
    }

    #[test]
    fn a_burst_then_so_many_a_second() {
        let limit = SignInLimit::default();
        let start = Instant::now();
        let after = |millis| start + Duration::from_millis(millis);

        assert_eq!(admitted(&limit, start), 60);
        assert_eq!(admitted(&limit, after(49)), 0);
        assert_eq!(admitted(&limit, after(500)), 10);
        // A clock read before the last request's gives nothing.
        assert_eq!(admitted(&limit, start), 0);
        assert_eq!(admitted(&limit, after(1500)), 20);
        // A long quiet time gives no more than a burst.
        assert_eq!(admitted(&limit, after(3_600_000)), 60);
    }

    #[test]
    fn sixteen_at_a_time() {
        let limit = SignInLimit::default();
        let now = Instant::now();
        let mut places: Vec<_> = (0..16).map(|_| limit.admit(now).unwrap()).collect();
        assert!(limit.admit(now).is_none());
        places.pop();
        assert!(limit.admit(now).is_some());
        // The refused request used nothing up: 60 - 16 - 1 are left.
        drop(places);
        assert_eq!(admitted(&limit, now), 43);
    }

    /// Whether an attempt from `address` is let through.
    fn allows(limit: &ConnectLimit, address: &str, now: Instant) -> bool {
        limit
            .admit(Some(address.parse().unwrap()), None, now)
            .is_ok()
    }

    fn fail(limit: &ConnectLimit, address: &str, times: usize, now: Instant) {
        for _ in 0..times {
            limit.failed(Some(address.parse().unwrap()), None, now);
        }
    }

    #[test]
    fn machines_have_a_burst_of_200_then_20_a_second_and_32_places() {
        let limit = ConnectLimit::default();
        let start = Instant::now();
        let places: Vec<_> = (0..100).map(|_| limit.admit(None, None, start)).collect();
        assert_eq!(places.iter().filter(|place| place.is_ok()).count(), 32);
        drop(places);
        let admitted = |now| {
            let places = (0..1000).filter(|_| limit.admit(None, None, now).is_ok());
            places.count()
        };
        assert_eq!(admitted(start), 200 - 32);
        assert_eq!(admitted(start + Duration::from_secs(1)), 20);
    }

    #[test]
    fn a_person_sends_2400_pieces_a_minute_and_asks_as_often_as_before() {
        let limit = ActivityLimit::default();
        let (user, now) = (Uuid::new_v4(), Instant::now());
        assert!((0..2400).all(|_| limit.upload(user, now).is_ok()));
        assert!(limit.upload(user, now).is_err());
        assert!(limit.upload(Uuid::new_v4(), now).is_ok());
        assert!(limit.browse(user, now).is_ok());
        assert!(limit.upload(user, now + MINUTE).is_ok());
    }

    #[test]
    fn an_address_may_fail_30_times_in_10_minutes() {
        let limit = ConnectLimit::default();
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);

        fail(&limit, "192.0.2.7", 29, start);
        assert!(allows(&limit, "192.0.2.7", after(1)));
        fail(&limit, "192.0.2.7", 1, after(1));
        let wait = limit.admit(Some("192.0.2.7".parse().unwrap()), None, after(60));
        assert_eq!(wait.err(), Some(Duration::from_secs(540)));
        assert!(allows(&limit, "192.0.2.8", after(60)));
        assert!(!allows(&limit, "192.0.2.7", after(599)));
        assert!(allows(&limit, "192.0.2.7", after(600)));
        assert!(locked(&limit.failures).counts.is_empty());
        // What it was refused in between used up nothing.
        assert_eq!(admitted(&SignInLimit(limit.everybody), after(600)), 199);
    }

    #[test]
    fn an_ipv6_address_counts_by_its_64() {
        let limit = ConnectLimit::default();
        let now = Instant::now();
        fail(&limit, "2001:db8:0:1::1", 15, now);
        fail(&limit, "2001:db8:0:1:ffff:ffff:ffff:ffff", 15, now);
        assert!(!allows(&limit, "2001:db8:0:1:8000::", now));
        assert!(allows(&limit, "2001:db8:0:2::1", now));
        assert!(allows(&limit, "2001:db8::1", now));
    }

    #[test]
    fn only_so_many_addresses_are_remembered() {
        let limit = ConnectLimit::default();
        let now = Instant::now();
        fail(&limit, "192.0.2.7", 30, now);
        fail(&limit, "192.0.2.8", 30, now);
        for number in 0..MOST_KEYS as u32 - 2 {
            limit.failed(Some(IpAddr::V4((0x0a00_0000 + number).into())), None, now);
        }
        assert!(!allows(&limit, "192.0.2.7", now));

        // One more, and the oldest makes room.
        fail(&limit, "198.51.100.1", 1, now);

        assert!(allows(&limit, "192.0.2.7", now));
        assert!(!allows(&limit, "192.0.2.8", now));
        let failures = locked(&limit.failures);
        assert_eq!(failures.counts.len(), MOST_KEYS);
        assert_eq!(failures.order.len(), MOST_KEYS);
    }

    fn key(number: u32) -> CredentialKey {
        CredentialKey::of(&number.to_string())
    }

    #[test]
    fn a_credential_has_10_attempts_a_minute_and_uses_up_no_more() {
        let limit = ConnectLimit::default();
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let with = |number, now| limit.admit(None, Some(key(number)), now).err();

        for second in 0..10 {
            assert_eq!(with(1, after(second)), None);
        }
        for _ in 0..1000 {
            assert_eq!(with(1, after(10)), Some(Duration::from_secs(50)));
        }
        assert_eq!(with(2, after(10)), None);
        assert_eq!(with(1, after(59)), Some(Duration::from_secs(1)));
        assert_eq!(with(1, after(60)), None);
        // The others still have what 1000 refused attempts did not use.
        let others = (0..1000).filter(|n| with(100 + n, after(60)).is_none());
        assert_eq!(others.count(), 199);
    }

    #[test]
    fn what_everybody_used_up_is_no_attempt_of_a_credential() {
        let limit = ConnectLimit::new(1, 1, 32);
        let start = Instant::now();
        let with = |number, now| limit.admit(None, Some(key(number)), now).err();
        assert_eq!(with(1, start), None);
        for _ in 0..20 {
            assert_eq!(with(2, start), Some(Duration::from_secs(1)));
        }
        assert_eq!(with(2, start + Duration::from_secs(1)), None);
    }

    #[test]
    fn a_credential_that_was_good_within_the_hour_does_not_pay_for_its_neighbours() {
        let limit = ConnectLimit::default();
        let start = Instant::now();
        let hour = Duration::from_secs(3600);
        let home: Option<IpAddr> = Some("192.0.2.7".parse().unwrap());
        let lets_in = |number, now| limit.admit(home, Some(key(number)), now).is_ok();

        limit.is_good(key(1), start);
        limit.is_good(key(2), start);
        let late = start + hour - Duration::from_secs(1);
        fail(&limit, "192.0.2.7", 30, late);
        assert!(lets_in(1, late) && lets_in(2, late));
        assert!(!lets_in(3, late));
        // It was good for the last time an hour ago.
        assert!(!lets_in(1, start + hour));
        // Seen again meanwhile, and then revoked.
        limit.is_good(key(2), late);
        assert!(lets_in(2, start + hour));
        limit.failed(home, Some(key(2)), start + hour);
        assert!(!lets_in(2, start + hour));
    }

    #[test]
    fn only_so_many_credentials_are_remembered_and_only_for_so_long() {
        let limit = ConnectLimit::new(0, u32::MAX, 32);
        let start = Instant::now();
        let most = MOST_KEYS as u32;
        let second = Duration::from_secs(1);
        limit.is_good(key(0), start);
        for number in 1..=most {
            limit.is_good(key(number), start + second);
        }
        for number in 0..=most {
            assert!(limit.admit(None, Some(key(number)), start).is_ok());
        }
        assert_eq!(locked(&limit.good).len(), MOST_KEYS);
        assert!(!limit.was_good(key(0), start + second));
        assert!(limit.was_good(key(1), start + second));
        assert_eq!(locked(&limit.attempts).counts.len(), MOST_KEYS);

        let later = start + second + GOOD_FOR;
        limit.is_good(key(0), later);
        assert!(limit.admit(None, Some(key(0)), later).is_ok());
        assert_eq!(locked(&limit.good).len(), 1);
        assert_eq!(locked(&limit.attempts).counts.len(), 1);
    }

    #[test]
    fn wrong_tokens_have_a_burst_of_60_then_20_a_second_and_16_places() {
        let limit = TokenLimit::default();
        let start = Instant::now();
        let places: Vec<_> = (0..100).map(|_| limit.admit(None, None, start)).collect();
        assert_eq!(places.iter().filter(|place| place.is_ok()).count(), 16);
        drop(places);
        let admitted = |now| {
            let places = (0..1000).filter(|_| limit.admit(None, Some(key(1)), now).is_ok());
            places.count()
        };
        assert_eq!(admitted(start), 60 - 16);
        assert_eq!(admitted(start + Duration::from_secs(1)), 20);
        // One that was good lately has a place all the same.
        limit.is_good(key(2), start);
        assert!(limit.admit(None, Some(key(2)), start).is_ok());
    }

    #[test]
    fn a_wrong_credential_of_an_agent_counts_once_for_its_address() {
        let limit = AgentLimit::default();
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let [here, there] = [[192, 0, 2, 1], [198, 51, 100, 1]].map(|ip| Some(ip.into()));
        let ask = |address, number, now| limit.admit(address, key(number), now).map(drop);
        limit.is_good(key(100), start);
        for minute in 0..5 {
            for _ in 0..10 {
                assert_eq!(ask(here, 0, after(minute * 60)), Ok(()));
                limit.failed(here, key(0), after(minute * 60));
            }
            // It waits for a minute, and nobody else does.
            let wait = Duration::from_secs(50);
            assert_eq!(ask(here, 0, after(minute * 60 + 10)), Err(wait));
            assert_eq!(ask(here, 1, after(minute * 60 + 10)), Ok(()));
        }
        // 30 different ones are guessing.
        for number in 1..30 {
            limit.failed(here, key(number), after(300));
        }
        assert_eq!(ask(here, 99, after(300)), Err(Duration::from_secs(300)));
        assert_eq!(ask(there, 99, after(300)), Ok(()));
        assert_eq!(ask(here, 100, after(300)), Ok(()));
        // It is wrong now.
        limit.failed(here, key(100), after(300));
        assert!(ask(here, 100, after(300)).is_err());
        assert_eq!(ask(here, 99, after(600)), Ok(()));
    }

    /// Else whoever has more networks than are remembered uses up what is for everybody.
    #[test]
    fn a_customer_with_many_networks_keeps_nobody_from_their_move() {
        let limit = MoveLimit::default();
        let start = Instant::now();
        let mut looked_up = 0;
        for number in 0..3_000 {
            let now = start + Duration::from_millis(u64::from(number) * 10);
            let from = format!("2001:db8:0:1{:02x}::1", number % 256);
            let from = Some(from.parse().unwrap());
            if limit.admit(from, key(number), now).is_ok() {
                limit.failed(from, key(number), now);
                looked_up += 1;
            }
        }
        assert_eq!(looked_up, 30);
        let end = start + Duration::from_secs(30);
        for (from, is_let_in) in [
            ("2001:db8:0:1ff::2", false),
            ("2001:db8:0:200::1", true),
            ("192.0.2.1", true),
        ] {
            let place = limit.admit(Some(from.parse().unwrap()), key(5_000), end);
            assert_eq!(place.is_ok(), is_let_in, "{from}");
        }
    }

    #[test]
    fn a_credential_of_an_agent_is_looked_up_300_times_a_minute() {
        let limit = AgentLimit::default();
        let start = Instant::now();
        limit.is_good(key(1), start);
        // Good ones take no place, and the others 16.
        let ask = |number| limit.admit(None, key(number), start);
        assert!((0..300).all(|_| matches!(ask(1), Ok(None))));
        assert_eq!(ask(1).map(drop), Err(MINUTE));
        let places: Vec<_> = (100..200).filter_map(|number| ask(number).ok()).collect();
        assert_eq!(places.len(), 16);
    }

    #[test]
    fn what_is_remembered_of_agents_is_bounded() {
        let limit = AgentLimit::default();
        let start = Instant::now();
        for number in 0..MOST_OF_AGENTS as u32 + 10 {
            let now = start + Duration::from_millis(u64::from(number) * 50);
            let address = Some(IpAddr::from(number.to_be_bytes()));
            limit.is_good(key(number), now);
            assert!(limit.admit(address, key(number), now).is_ok());
            limit.failed(address, key(number), now);
            limit.is_good(key(number), now);
        }
        assert_eq!(locked(&limit.good).len(), MOST_OF_AGENTS);
        for counts in [&limit.counted, &limit.wrong, &limit.asked] {
            let counts = locked(counts);
            let kept = (counts.counts.len(), counts.order.len());
            assert!(kept.0 <= MOST_OF_AGENTS && kept.0 == kept.1, "{kept:?}");
        }
        assert_eq!(locked(&limit.failures).counts.len(), MOST_OF_AGENTS);
    }

    #[test]
    fn a_user_has_30_changes_a_minute_and_one_entry_for_a_terminal_in_10() {
        let limit = ActivityLimit::default();
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let [ann, bob] = [1, 2].map(Uuid::from_u128);
        let wait = |result: Result<(), ApiError>| match result {
            Ok(()) => 0,
            Err(ApiError::TooMany(wait)) => wait.as_secs(),
            Err(other) => panic!("{other:?}"),
        };
        let changes = |now| (0..30).map(|_| wait(limit.change(ann, now))).sum::<u64>();
        assert_eq!(changes(start), 0);
        assert_eq!(wait(limit.change(ann, after(20))), 40);
        assert_eq!(wait(limit.change(bob, after(20))), 0);
        assert_eq!(changes(after(60)), 0);

        let what = |user, number| Attaching {
            user,
            system: SystemId(Uuid::from_u128(1)),
            terminal: TerminalId(Uuid::from_u128(number)),
            from: origin(Some([192, 0, 2, 1].into())),
        };
        let attach = |user, number, now| limit.attach(what(user, number), now);
        // Until it is recorded, it is to be.
        assert!(attach(ann, 1, start).unwrap() && attach(ann, 1, start).unwrap());
        limit.attached(what(ann, 1), start);
        let on_another_system = Attaching {
            system: SystemId(Uuid::from_u128(2)),
            ..what(ann, 1)
        };
        assert!(limit.attach(on_another_system, start).unwrap());
        let from_elsewhere = Attaching {
            from: origin(Some([192, 0, 2, 2].into())),
            ..what(ann, 1)
        };
        assert!(limit.attach(from_elsewhere, start).unwrap());
        assert!(!attach(ann, 1, after(599)).unwrap());
        assert!(attach(bob, 1, after(599)).unwrap());
        assert!(attach(ann, 1, after(600)).unwrap());
        for number in 2..=30 {
            assert!(attach(ann, number, after(600)).unwrap());
        }
        let refused = attach(ann, 31, after(610)).map(|_| ());
        assert_eq!(wait(refused), 50);
    }
}
