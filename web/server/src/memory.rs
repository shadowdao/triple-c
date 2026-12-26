//! How much memory the service may take, and what of it is for what. "Memory"
//! in README.md explains it for people: change both.
//!
//! Machines are their owners', and anybody can send requests. So whatever one
//! of them can make the service hold is bounded, for each user and in all, and
//! the sum of the bounds stays below the limit in `compose.example.yml`: above
//! it the kernel ends the service, for everybody.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use triple_c_mux::MAX_MESSAGE;
use uuid::Uuid;

use crate::hub::{MOST_CONNECTIONS, MOST_STREAMS, MOST_TERMINALS};
use crate::push::{MOST_SENT, SENT, WAITING};
use crate::reports::{JUST_OPENED, KEPT, LOOK, MOST_KEPT, MOST_LOOKS};
use crate::systems::SystemId;

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

/// `mem_limit` in `compose.example.yml`.
pub const LIMIT: usize = 2048 * MIB;

/// What a stream may take: see `triple_c_mux`.
pub const STREAM: usize = 960 * KIB;
/// What a request on a stream takes on top of that: a terminal on its way to
/// the browser, or a command until its answer is read.
pub const REQUEST: usize = 640 * KIB;
const _: () = assert!(
    crate::finishing::HELD <= REQUEST,
    "finishing a sign-in may take more than a request has"
);
/// What a system's connection may take beside its streams: see `triple_c_mux`.
pub const CONNECTION: usize = 1104 * KIB;
/// And its WebSocket.
pub const WEBSOCKET: usize = 464 * KIB;

/// What is asked for as a socket's buffer, in each direction. A link where an
/// answer takes 50 ms still carries more than 1 MiB a second with it.
pub const SOCKET_BUFFER: usize = 64 * KIB;
/// What the kernel may then hold for a socket: it doubles what it is asked for,
/// and takes up to 64 KiB more to send as long as it is below that.
pub const SOCKET: usize = 2 * 2 * SOCKET_BUFFER + 64 * KIB;

/// How many connections there can be that are no WebSocket, or not yet one that
/// has its own room: those of requests, and of whoever only connects.
pub const MOST_PLAIN: usize = 128;
/// How many of them one address can have.
pub const MOST_PLAIN_PER_ADDRESS: usize = 32;
/// How many more there can be from this machine itself, for the health check.
pub const MORE_FROM_HERE: usize = 4;
/// The most of an answer that waits to be sent, and how much of a request may be
/// there before more is read: twice as much at most, also of headers.
pub const HTTP_BUFFER: usize = 32 * KIB;
/// What such a connection takes beside its socket. As one of requests that is
/// three of these buffers. More is held by a WebSocket on which nothing was
/// understood yet or which is being closed: a message in two parts, of which
/// the second is not all there, and its read buffer. 145 KiB were measured.
pub const PLAIN: usize = 2 * MAX_MESSAGE + 16 * KIB + 32 * KIB;
const _: () = assert!(PLAIN >= 3 * HTTP_BUFFER + 32 * KIB);
/// The largest answer to a request, as an estimate. A list of secrets could be
/// larger and is sent in pieces: see `routes/secrets.rs`.
const ANSWER: usize = 512 * KIB;

/// How much of request bodies there can be in all, counted by the most that
/// each may have, from before the first byte is read to the answer.
pub const MOST_OF_BODIES: usize = 8 * MIB;
/// How much of that one user can have.
pub const MOST_OF_BODIES_PER_USER: usize = MIB;
/// How much there can be of bodies that come without a session, which no route
/// needs. Apart from the others, so that they are in nobody's way.
pub const MOST_OF_BODIES_OF_NOBODY: usize = 64 * KIB;
/// How many times its size a body takes at most, with what is made of it.
pub const BODY: usize = 4;

/// How many terminals can be on their way to a system with more than 16 KiB of
/// secrets.
const MOST_LARGE: usize = 4;
/// What each takes beside its stream: up to 256 KiB of secrets, as they are
/// read, in the command, and twice as its JSON is made, which may have grown.
/// 1300 KiB were measured.
const LARGE: usize = (5 * 256 + 64) * KIB;

/// What reading the answers to commands takes: 2 MiB for each processor, up to
/// 16 of them.
const ANSWERS: usize = 32 * MIB;
/// The program itself, its connections to the database and its jobs, and the
/// answers to requests before they are sent.
const REST: usize = 64 * MIB + MOST_PLAIN * ANSWER;

/// What is allocated for users and their systems.
const HEAP: usize = MOST_STREAMS * (STREAM + REQUEST)
    + MOST_CONNECTIONS * (CONNECTION + WEBSOCKET)
    + BODY * (MOST_OF_BODIES + MOST_OF_BODIES_OF_NOBODY)
    + MOST_LARGE * LARGE
    + (MOST_PLAIN + MORE_FROM_HERE) * PLAIN
    + MOST_KEPT * KEPT
    + JUST_OPENED
    + MOST_LOOKS * LOOK
    + MOST_SENT * SENT
    + WAITING
    + ANSWERS;
/// What the allocator cannot give back or use again, because something small is
/// still in use between what is free. No bound follows from anything: this is a
/// reserve.
const FRAGMENTATION: usize = HEAP / 4;
/// What the kernel holds for the network. It counts too.
const SOCKETS: usize =
    (MOST_CONNECTIONS + MOST_TERMINALS + MOST_PLAIN + MORE_FROM_HERE + MOST_SENT) * SOCKET;

const _: () = assert!(
    HEAP + FRAGMENTATION + SOCKETS + REST <= LIMIT,
    "the service may take more memory than it has"
);

/// The same number of places for each user, or each of whatever `K` names.
pub(crate) struct Each<K> {
    most: usize,
    /// An entry is good for as long as anything uses it.
    places: Mutex<HashMap<K, Weak<Semaphore>>>,
}

impl<K: Eq + Hash> Each<K> {
    pub(crate) fn new(most: usize) -> Each<K> {
        Each {
            most,
            places: Mutex::default(),
        }
    }

    pub(crate) fn of(&self, key: K) -> Arc<Semaphore> {
        let mut all = self.places.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, places| places.strong_count() > 0);
        all.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let places = Arc::new(Semaphore::new(self.most));
            all.insert(key, Arc::downgrade(&places));
            places
        })
    }
}

/// A number of places for everybody, of which each user can have only some.
pub(crate) struct Places {
    of_all: Arc<Semaphore>,
    of_users: Each<Uuid>,
}

/// Why there is no place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoPlace {
    /// The user has as many as one can.
    OfUser,
    /// All are taken.
    AtAll,
}

/// Has its places until it is dropped.
pub(crate) type Taken = [OwnedSemaphorePermit; 2];

impl Places {
    pub(crate) fn new(all: usize, each: usize) -> Places {
        Places {
            of_all: Arc::new(Semaphore::new(all)),
            of_users: Each::new(each),
        }
    }

    pub(crate) fn of(&self, user: Uuid) -> UserPlaces {
        UserPlaces {
            of_user: self.of_users.of(user),
            of_all: self.of_all.clone(),
        }
    }

    /// One place for whoever it is, if there is one within `time`.
    pub(crate) async fn wait_for_any(
        &self,
        time: Duration,
    ) -> Result<OwnedSemaphorePermit, NoPlace> {
        let place = tokio::time::timeout(time, self.of_all.clone().acquire_owned());
        let place = place.await.ok().and_then(Result::ok);
        place.ok_or(NoPlace::AtAll)
    }
}

/// The places that one user may still take.
#[derive(Clone)]
pub(crate) struct UserPlaces {
    of_user: Arc<Semaphore>,
    of_all: Arc<Semaphore>,
}

impl UserPlaces {
    /// Never waits. The user's own come first, so that whoever has too many
    /// takes nothing from the others, not even for a moment.
    pub(crate) fn take(&self, count: u32) -> Result<Taken, NoPlace> {
        let take = |places: &Arc<Semaphore>| places.clone().try_acquire_many_owned(count);
        let of_user = take(&self.of_user).map_err(|_| NoPlace::OfUser)?;
        let of_all = take(&self.of_all).map_err(|_| NoPlace::AtAll)?;
        Ok([of_user, of_all])
    }

    /// One place, as soon as there is one.
    pub(crate) async fn wait(&self) -> Option<Taken> {
        let of_user = self.of_user.clone().acquire_owned().await.ok()?;
        let of_all = self.of_all.clone().acquire_owned().await.ok()?;
        Some([of_user, of_all])
    }

    /// The same, and why there was none within `time`. Each of the two is waited for
    /// so long.
    pub(crate) async fn wait_for(&self, time: Duration) -> Result<Taken, NoPlace> {
        let wait = async |places: &Arc<Semaphore>| {
            let place = tokio::time::timeout(time, places.clone().acquire_owned());
            place.await.ok()?.ok()
        };
        let of_user = wait(&self.of_user).await.ok_or(NoPlace::OfUser)?;
        let of_all = wait(&self.of_all).await.ok_or(NoPlace::AtAll)?;
        Ok([of_user, of_all])
    }

    pub(crate) fn is_any_left(&self) -> bool {
        self.of_user.available_permits() > 0 && self.of_all.available_permits() > 0
    }
}

const MINUTE: Duration = Duration::from_secs(60);

/// For what is logged at most once a minute.
#[derive(Clone, Default)]
pub(crate) struct Minutely(Arc<Mutex<Option<Instant>>>);

impl Minutely {
    /// Whether it may be said now. If so, it is not for another minute.
    pub(crate) fn may_say(&self) -> bool {
        let now = Instant::now();
        let mut said = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let is_due = said.is_none_or(|at| now.duration_since(at) >= MINUTE);
        if is_due {
            *said = Some(now);
        }
        is_due
    }
}

/// Says in the log that the service is full.
#[derive(Clone, Default)]
pub struct FullLog(Minutely);

impl FullLog {
    /// `what` there are too many of.
    pub(crate) fn note(&self, what: &str) {
        if self.0.may_say() {
            tracing::warn!("the service is full, and refuses more: too many {what}");
        }
    }
}

/// The room for request bodies.
pub struct Bodies {
    of_users: Places,
    of_nobody: Arc<Semaphore>,
}

impl Default for Bodies {
    fn default() -> Bodies {
        Bodies {
            of_users: Places::new(MOST_OF_BODIES / KIB, MOST_OF_BODIES_PER_USER / KIB),
            of_nobody: Arc::new(Semaphore::new(MOST_OF_BODIES_OF_NOBODY / KIB)),
        }
    }
}

impl Bodies {
    /// Room for a body of at most `most` bytes, until this is dropped.
    pub(crate) fn take(
        &self,
        user: Option<Uuid>,
        most: usize,
    ) -> Result<Vec<OwnedSemaphorePermit>, NoPlace> {
        let count = u32::try_from(most.div_ceil(KIB)).unwrap_or(u32::MAX);
        match user {
            Some(user) => self.of_users.of(user).take(count).map(Vec::from),
            None => {
                let taken = self.of_nobody.clone().try_acquire_many_owned(count);
                taken.map(|taken| vec![taken]).map_err(|_| NoPlace::OfUser)
            }
        }
    }
}

/// The room for terminals with more than 16 KiB of secrets: one at a time for
/// each user.
pub struct Large(Places);

impl Default for Large {
    fn default() -> Large {
        Large(Places::new(MOST_LARGE, 1))
    }
}

impl Large {
    pub(crate) fn take(&self, user: Uuid) -> Result<Taken, NoPlace> {
        self.0.of(user).take(1)
    }
}

/// How many sign-ins can be finished at once on a system. They are requests like
/// others: this keeps one that hangs from being tried again and again.
const MOST_FINISHING: usize = 2;

/// The room for them.
pub struct Finishing(Each<SystemId>);

impl Default for Finishing {
    fn default() -> Finishing {
        Finishing(Each::new(MOST_FINISHING))
    }
}

impl Finishing {
    /// Room for one, until this is dropped.
    pub(crate) fn take(&self, system: SystemId) -> Option<OwnedSemaphorePermit> {
        self.0.of(system).try_acquire_owned().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Or the table would grow with everybody who was ever here.
    #[test]
    fn users_who_use_nothing_are_forgotten() {
        let places = Places::new(10, 2);
        let ann = Uuid::new_v4();
        let anns = places.of(ann).take(1).unwrap();
        for _ in 0..100 {
            drop(places.of(Uuid::new_v4()).take(1).unwrap());
        }
        assert!(places.of_users.places.lock().unwrap().len() <= 2);
        // But not what somebody still has.
        let _second = places.of(ann).take(1).unwrap();
        assert_eq!(places.of(ann).take(1).err(), Some(NoPlace::OfUser));
        drop(anns);
        assert!(places.of(ann).take(1).is_ok());
    }

    #[test]
    fn who_has_too_many_takes_nothing_from_the_others() {
        let places = Places::new(3, 2);
        let (ann, bob) = (places.of(Uuid::new_v4()), places.of(Uuid::new_v4()));
        let _anns = ann.take(2).unwrap();
        assert_eq!(ann.take(1).err(), Some(NoPlace::OfUser));
        // Neither does a refusal use up what is left.
        assert_eq!(bob.take(2).err(), Some(NoPlace::AtAll));
        assert!(bob.take(1).is_ok());
    }
}
