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

use crate::aws::{CALL, MOST_CALLS};
use crate::bedrock::{MOST_OF_SESSIONS, REFUSALS};
use crate::dictation::{MOST_BYTES, PIECE};
use crate::files::MOST_UPLOADS;
use crate::hub::{MOST_CONNECTIONS, MOST_STREAMS, MOST_TERMINALS};
use crate::push::{MOST_SENT, SENT, WAITING};
use crate::reports::{JUST_OPENED, KEPT, LOOK, MOST_KEPT, MOST_LOOKS};
use crate::routes::{AWS_LIMIT, MOVE_LIMIT};
use crate::systems::SystemId;
use crate::voice::services::MOST as MOST_VOICE_SERVICES;

/// What a `HashMap` with so many entries takes: a power of two, of which it fills seven
/// eighths, and a byte for each.
pub(crate) const fn table<K, V>(entries: usize) -> usize {
    let places = (entries * 8).div_ceil(7).next_power_of_two();
    places * (size_of::<(K, V)>() + 1) + 16
}

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

/// `mem_limit` in `compose.example.yml`.
pub const LIMIT: usize = 2560 * MIB;
/// And before there were addresses for ports. It is still enough for whoever sets neither
/// `TCW_PORTS_DOMAIN` nor `TCW_DICTATION_URL`.
const LIMIT_WITHOUT_PORTS: usize = 2048 * MIB;

/// What a stream may take: see `triple_c_mux`.
pub const STREAM: usize = 960 * KIB;
/// What a request on a stream takes on top of that: a terminal or a file on its way to
/// the browser, or a command until its answer is read.
pub const REQUEST: usize = 640 * KIB;
const _: () = assert!(
    crate::finishing::HELD <= REQUEST,
    "finishing a sign-in may take more than a request has"
);
const _: () = assert!(
    crate::calls::HELD <= REQUEST,
    "a voice call may take more than a terminal has"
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
// Whoever needs credentials of AWS gets an answer of a few KiB, and not before AWS has answered.
const _: () = assert!(
    CALL <= ANSWER,
    "asking AWS may take more than the answer to a request has"
);

/// How much of request bodies there can be in all, counted by the most that
/// each may have, from before the first byte is read to the answer.
pub const MOST_OF_BODIES: usize = 8 * MIB;
/// How much of that one user can have.
pub const MOST_OF_BODIES_PER_USER: usize = MIB;
/// How much there can be of bodies that come without a session, which no route
/// needs. Apart from the others, so that they are in nobody's way.
pub const MOST_OF_BODIES_OF_NOBODY: usize = 64 * KIB;
/// The largest piece of a bundle from the desktop app. It is a request's body, and goes on
/// from there without being copied: so its memory is in the room for bodies, and in that of
/// the stream that carries it. The room is counted for the move: see [`Bodies::take_of_move`].
pub const MOVE_PIECE: usize = 512 * KIB;
const _: () = assert!(2 * MOVE_PIECE <= MOST_OF_BODIES_PER_USER);
/// How many of the moves can talk to their systems at once, for what their apps ask.
const MOST_MOVES: usize = 4;
/// How many pieces of one user can be on their way to systems at once, and so how many of a
/// bundle: with the second, a line of 40 ms carries twice as much. Each takes a [`REQUEST`] on
/// a [`STREAM`], which are among those of everything that is asked of systems.
pub const PIECES_AT_ONCE: usize = 2;
const _: () = assert!(PIECES_AT_ONCE * MOVE_PIECE <= MOST_OF_BODIES_PER_USER);
/// How many times its size a body takes at most, with what is made of it.
pub const BODY: usize = 4;

/// How many terminals can be on their way to a system with more than 16 KiB of
/// secrets.
const MOST_LARGE: usize = 4;
/// What each takes beside its stream: up to 256 KiB of secrets, as they are
/// read, in the command, and twice as its JSON is made, which may have grown.
/// 1300 KiB were measured.
const LARGE: usize = (5 * 256 + 64) * KIB;

/// How many requests to ports there can be, with those that wait for a stream, until
/// their sockets are closed. They are none of [`MOST_PLAIN`].
pub const MOST_PORT_REQUESTS: usize = 200;
/// How many of them can be to ports of one user: a browser sends 100 at once, and
/// 12 last.
pub const MOST_PORT_REQUESTS_PER_USER: usize = 112;
/// How many can wait until it is known whose they are, or for one of those places. They
/// are among [`MOST_PLAIN`], so there is nothing to add for them.
pub const MOST_PORT_WAITING: usize = 32;
/// How many streams to programs on systems there can be, with those that were given up
/// and that their connection has not forgotten yet. They are none of [`MOST_STREAMS`].
pub const MOST_PORT_STREAMS: usize = 64;
/// How many of one user's can be for ordinary requests. Each that sends delays the terminals
/// of its system: in most rounds a key was echoed after 353 ms with 12 of them over 2 MiB
/// a second, and after 270 with 6. Much of the rest waits in the connector's send buffer.
pub const MOST_PORT_STREAMS_PER_USER: usize = 6;
/// How many of all streams can be for what lasts: WebSockets, and events. The others are
/// kept for ordinary requests, which are short.
pub const MOST_PORT_LASTING: usize = 36;
/// How many of one user's can be, beside those for ordinary requests.
pub const MOST_PORT_LASTING_PER_USER: usize = 12;
/// What a request to a port takes beside its socket: its connection, and its head. 134 KiB
/// were measured.
pub const PORT_REQUEST: usize = PLAIN + 64 * KIB;
/// What it takes on top of that once it has a stream: the stream, its WebSocket and pipes,
/// both sides of HTTP, and the head of the answer. 1120 KiB were measured, with the request.
pub const PORT_STREAM: usize = STREAM + 448 * KIB;
/// What is remembered of who may see ports: 200 cookies with the names held back, for which
/// 2240 KiB were measured, and the wrong ones.
pub const ADMISSIONS: usize = 4 * MIB;
const _: () = assert!(MOST_PORT_WAITING * 4 <= MOST_PLAIN);
const _: () = assert!(MOST_PORT_STREAMS - MOST_PORT_LASTING > 2 * MOST_PORT_STREAMS_PER_USER);
// Those on one connection are all of one user, and leave room for terminals and calls.
const _: () = assert!(
    MOST_PORT_STREAMS_PER_USER + MOST_PORT_LASTING_PER_USER + 40 <= triple_c_mux::MAX_STREAMS,
    "ports may leave a system too few streams for its terminals"
);

/// How many recordings can be on their way to the speech container, or be written down there.
/// It works on one at a time; those of others wait before anything of them is read.
pub const MOST_DICTATIONS: usize = 4;
/// What each takes beside the browser's connection: a piece that waits and one on its way,
/// 416 KiB that the client collects for its socket, its task, and the answer in both forms.
pub const DICTATION: usize = MIB;
const _: () = assert!(DICTATION >= 3 * PIECE + 416 * KIB + 256 * KIB);
/// What the kernel holds of a recording for a container that does not read: at most all of
/// it, since the size of this socket's buffers is the kernel's to choose.
pub const DICTATION_SOCKET: usize = 4 * MIB;
const _: () = assert!(DICTATION_SOCKET >= MOST_BYTES as usize + 256 * KIB);

/// What reading the answers to commands takes: 2 MiB for each processor, up to
/// 16 of them.
const ANSWERS: usize = 32 * MIB;
/// The program itself, its connections to the database and its jobs, and the
/// answers to requests before they are sent.
const REST: usize = 64 * MIB + MOST_PLAIN * ANSWER;

/// What is allocated for requests to ports.
const PORTS: usize =
    MOST_PORT_REQUESTS * PORT_REQUEST + MOST_PORT_STREAMS * PORT_STREAM + ADMISSIONS;
/// Credentials of AWS, what AWS refused, and who asked for them how often.
const OF_AWS: usize = MOST_OF_SESSIONS + REFUSALS + AWS_LIMIT + VOICES_ON_AWS;
/// The credentials of voice services there, as large as those of a terminal.
const VOICES_ON_AWS: usize = MOST_VOICE_SERVICES * 4 * KIB;
/// What is allocated for users and their systems beside that.
const HEAP: usize = MOST_STREAMS * (STREAM + REQUEST)
    + MOST_CONNECTIONS * (CONNECTION + WEBSOCKET)
    + BODY * (MOST_OF_BODIES + MOST_OF_BODIES_OF_NOBODY)
    + MOST_LARGE * LARGE
    + (MOST_PLAIN + MORE_FROM_HERE) * PLAIN
    + MOST_KEPT * KEPT
    + OF_AWS
    + MOVE_LIMIT
    + JUST_OPENED
    + MOST_LOOKS * LOOK
    + MOST_SENT * SENT
    + WAITING
    + MOST_READINGS * READING
    + ANSWERS;
/// What the allocator cannot give back or use again, because something small is
/// still in use between what is free. No bound follows from anything: this is a
/// reserve.
const fn fragmentation(heap: usize) -> usize {
    heap / 4
}
/// What the kernel holds for the network. It counts too.
const SOCKETS: usize =
    (MOST_CONNECTIONS + MOST_TERMINALS + MOST_PLAIN + MORE_FROM_HERE + MOST_SENT + MOST_CALLS)
        * SOCKET;

/// All of it without addresses for ports.
const WITHOUT_PORTS: usize = HEAP + fragmentation(HEAP) + SOCKETS + REST;
/// And what they add.
const OF_PORTS: usize = PORTS + fragmentation(PORTS) + MOST_PORT_REQUESTS * SOCKET;

/// And what dictation and voice services add.
const VOICE: usize = MOST_DICTATIONS * DICTATION
    + MOST_KEPT_READINGS * KEPT_READING
    + (MOST_SPEAKING + MOST_OWN_SPEAKING) * SPEAKING;
const OF_VOICE: usize = VOICE + fragmentation(VOICE) + MOST_DICTATIONS * DICTATION_SOCKET;

const _: () = assert!(
    WITHOUT_PORTS + OF_PORTS + OF_VOICE <= LIMIT,
    "the service may take more memory than it has"
);
const _: () = assert!(
    WITHOUT_PORTS <= LIMIT_WITHOUT_PORTS,
    "an installation without addresses for ports needs more memory than before"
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
pub enum NoPlace {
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

    /// Why there are not so many now, if so. Takes none, not even for a moment.
    pub(crate) fn lacks(&self, count: usize) -> Option<NoPlace> {
        let has = |places: &Semaphore| places.available_permits() >= count;
        match (has(&self.of_user), has(&self.of_all)) {
            (false, _) => Some(NoPlace::OfUser),
            (true, false) => Some(NoPlace::AtAll),
            (true, true) => None,
        }
    }

    /// One place, as soon as there is one.
    pub(crate) async fn wait(&self) -> Option<Taken> {
        let of_user = self.of_user.clone().acquire_owned().await.ok()?;
        let of_all = self.of_all.clone().acquire_owned().await.ok()?;
        Some([of_user, of_all])
    }

    /// The same, and why there was none in time.
    pub(crate) async fn wait_until(&self, end: Instant) -> Result<Taken, NoPlace> {
        let wait = async |places: &Arc<Semaphore>| {
            let place = tokio::time::timeout_at(end, places.clone().acquire_owned());
            place.await.ok()?.ok()
        };
        let of_user = wait(&self.of_user).await.ok_or(NoPlace::OfUser)?;
        let of_all = wait(&self.of_all).await.ok_or(NoPlace::AtAll)?;
        Ok([of_user, of_all])
    }

    /// The same, and why there was none within `time`. Each of the two is waited for
    /// so long.
    pub(crate) async fn wait_for(&self, time: Duration) -> Result<Taken, NoPlace> {
        self.wait_for_many(1, time).await
    }

    /// The same for so many places together.
    pub(crate) async fn wait_for_many(&self, count: u32, time: Duration) -> Result<Taken, NoPlace> {
        let wait = async |places: &Arc<Semaphore>| {
            let place = tokio::time::timeout(time, places.clone().acquire_many_owned(count));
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

/// The room for what the apps of moves ask of systems: for each user one question at a time,
/// or [`PIECES_AT_ONCE`] pieces.
pub struct Moves(Places);

impl Default for Moves {
    fn default() -> Moves {
        Moves(Places::new(MOST_MOVES * PIECES_AT_ONCE, PIECES_AT_ONCE))
    }
}

impl Moves {
    /// All the room that one user has, so that nothing else of theirs goes on meanwhile.
    pub(crate) async fn alone(&self, user: Uuid, wait: Duration) -> Result<Taken, NoPlace> {
        self.0
            .of(user)
            .wait_for_many(PIECES_AT_ONCE as u32, wait)
            .await
    }

    /// For a piece, which waits for nobody: it is in memory. `is_alone` as [`Moves::alone`].
    pub(crate) fn for_piece(&self, user: Uuid, is_alone: bool) -> Result<Taken, NoPlace> {
        self.0
            .of(user)
            .take(if is_alone { PIECES_AT_ONCE as u32 } else { 1 })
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
    /// Of the owner of moves, for all of them together.
    of_movers: Each<Uuid>,
    /// Of pieces of uploads, for everybody.
    of_uploads: Places,
    of_nobody: Arc<Semaphore>,
}

impl Default for Bodies {
    fn default() -> Bodies {
        Bodies {
            of_users: Places::new(MOST_OF_BODIES / KIB, MOST_OF_BODIES_PER_USER / KIB),
            of_movers: Each::new(2 * MOST_OF_BODIES_PER_USER / KIB),
            of_uploads: Places::new(MOST_UPLOADS, 1),
            of_nobody: Arc::new(Semaphore::new(MOST_OF_BODIES_OF_NOBODY / KIB)),
        }
    }
}

impl Bodies {
    /// The same for a body that comes with the pass of a move. Each move has as much room as
    /// a user, apart from its owner's, but all of one owner no more than twice as much: with
    /// many systems they could else take all that there is.
    pub(crate) fn take_of_move(
        &self,
        owner: Uuid,
        of: Uuid,
        most: usize,
    ) -> Result<Vec<OwnedSemaphorePermit>, NoPlace> {
        let count = u32::try_from(most.div_ceil(KIB)).unwrap_or(u32::MAX);
        let of_owner = self.of_movers.of(owner).try_acquire_many_owned(count);
        let of_owner = of_owner.map_err(|_| NoPlace::OfUser)?;
        let mut taken = self.take(Some(of), most)?;
        taken.push(of_owner);
        Ok(taken)
    }

    /// The same for a piece of an upload, which is nearly as large as all that a user may have.
    /// It has room apart from that, or all else that they do meanwhile would be refused. Each
    /// has one, and together they leave room for others.
    pub(crate) fn take_of_upload(
        &self,
        user: Uuid,
        most: usize,
    ) -> Result<Vec<OwnedSemaphorePermit>, NoPlace> {
        let count = u32::try_from(most.div_ceil(KIB)).unwrap_or(u32::MAX);
        let mut taken = Vec::from(self.of_uploads.of(user).take(1)?);
        let of_all = self.of_users.of_all.clone().try_acquire_many_owned(count);
        taken.push(of_all.map_err(|_| NoPlace::AtAll)?);
        Ok(taken)
    }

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

/// How many answers are made into sentences at once: that takes milliseconds.
pub const MOST_READINGS: usize = 2;
/// What each takes: the answer, of up to 60,000 bytes, a few times, and the pieces of it.
pub const READING: usize = 512 * KIB;
/// The room for them: one at a time for each user.
pub struct Readings(Places);

impl Default for Readings {
    fn default() -> Readings {
        Readings(Places::new(MOST_READINGS, 1))
    }
}

impl Readings {
    pub(crate) fn of(&self, user: Uuid) -> UserPlaces {
        self.0.of(user)
    }
}

/// How many readings by voice services are kept, for ten minutes at most.
pub const MOST_KEPT_READINGS: usize = 16;
/// What each takes: an answer in pieces.
pub const KEPT_READING: usize = 64 * KIB;
/// How many pieces of sound can be on their way from voice services. One takes some seconds,
/// and is heard for most of a minute.
pub const MOST_SPEAKING: usize = 3;
/// The same from this installation's own server, which works on one or a few at a time.
pub const MOST_OWN_SPEAKING: usize = 4;
/// The most of a piece: two minutes with 64 kbit/s.
pub const MOST_SOUND: usize = MIB;
/// What each takes, with what the kernel holds of it: the sound, wherever that is on its way,
/// and its connection with TLS. A list of voices takes no more.
pub const SPEAKING: usize = MOST_SOUND + 256 * KIB;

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

    /// The table under "Memory" in the README, and the example, say what is compiled.
    #[test]
    fn what_people_read_is_what_holds() {
        let readme = include_str!("../../README.md");
        let start = readme.find("| Requests to systems, among").unwrap();
        let table = readme[start..].lines().take_while(|l| l.starts_with('|'));
        let rows: Vec<Vec<&str>> = table
            .map(|line| line.split('|').map(str::trim).collect())
            .collect();
        let sockets = MOST_CONNECTIONS
            + MOST_TERMINALS
            + MOST_PLAIN
            + MORE_FROM_HERE
            + MOST_SENT
            + MOST_CALLS
            + MOST_PORT_REQUESTS;
        let bodies = MOST_OF_BODIES + MOST_OF_BODIES_OF_NOBODY;
        // What each row begins with, how many of it there can be, how much each takes if
        // that is a number of KiB, and all of them together.
        let expected = [
            ("Requests to systems", MOST_STREAMS, STREAM + REQUEST),
            ("Connections of", MOST_CONNECTIONS, CONNECTION + WEBSOCKET),
            ("Bodies", 8, BODY * bodies / 8),
            ("Terminals that are given", MOST_LARGE, LARGE),
            ("Other connections", MOST_PLAIN, 0),
            ("Answers to commands", 0, 0),
            ("What is known of", MOST_KEPT, 0),
            ("Looks at them", MOST_LOOKS, LOOK),
            ("Credentials of AWS", 100, 0),
            ("[Notifications]", MOST_SENT, SENT),
            ("Notifications that wait", 0, 0),
            ("Answers that are", MOST_READINGS, READING),
            ("Requests to [ports]", MOST_PORT_REQUESTS, PORT_REQUEST),
            ("Streams to programs", MOST_PORT_STREAMS, PORT_STREAM),
            ("What is remembered", 200, 0),
            ("[Dictation]", MOST_DICTATIONS, DICTATION),
            ("Answers that voice", MOST_KEPT_READINGS, KEPT_READING),
            ("Sound of", MOST_SPEAKING + MOST_OWN_SPEAKING, SPEAKING),
            ("Reserve", 0, 0),
            ("What the kernel", sockets, SOCKET),
            (
                "What it holds of recordings",
                MOST_DICTATIONS,
                DICTATION_SOCKET,
            ),
            ("Answers to other", MOST_PLAIN, ANSWER),
            ("The program itself", 0, 0),
            ("**All**", 0, 0),
        ];
        assert_eq!(rows.len(), expected.len());
        let together = |row: &[&str]| -> usize {
            let number = row[4].trim_matches('*').strip_suffix(" MiB").unwrap();
            number.parse().unwrap()
        };
        let in_mib = |bytes: usize| (bytes + MIB / 2) / MIB;
        for (row, (begins, count, each)) in rows.iter().zip(expected) {
            assert!(row[1].starts_with(begins), "{begins}: {row:?}");
            if count > 0 {
                let is_there = row[2].split([' ', ',']).next() == Some(&count.to_string());
                assert!(is_there, "not {count}: {row:?}");
            }
            if each > 0 {
                assert_eq!(together(row), in_mib(count * each), "{row:?}");
                let is_there = row[3].starts_with(&format!("{} KiB", each / KIB));
                assert!(is_there || begins == "Bodies", "{row:?}");
            }
        }
        let of = |begins: &str| {
            let row = rows.iter().find(|row| row[1].starts_with(begins));
            together(row.unwrap())
        };
        let others = (MOST_PLAIN + MORE_FROM_HERE) * PLAIN;
        assert_eq!(of("Other connections"), in_mib(others));
        assert_eq!(of("Answers to commands"), in_mib(ANSWERS));
        assert_eq!(
            of("What is known of"),
            in_mib(MOST_KEPT * KEPT + JUST_OPENED)
        );
        assert_eq!(of("Credentials of AWS"), in_mib(OF_AWS));
        assert_eq!(of("Notifications that wait"), in_mib(WAITING));
        assert_eq!(of("What is remembered"), in_mib(ADMISSIONS));
        assert_eq!(of("Reserve"), in_mib(fragmentation(HEAP + PORTS + VOICE)));
        assert_eq!(of("The program"), in_mib(REST - MOST_PLAIN * ANSWER));
        assert_eq!(of("**All**"), in_mib(WITHOUT_PORTS + OF_PORTS + OF_VOICE));

        let of_ports = format!("**{} MiB of it are for", in_mib(OF_PORTS));
        assert!(readme.contains(&of_ports), "{of_ports}");
        let of_voice = format!("and {} MiB for", in_mib(OF_VOICE));
        assert!(readme.contains(&of_voice), "{of_voice}");
        let limit = format!("That is below the {} MiB to which", LIMIT / MIB);
        assert!(readme.contains(&limit), "{limit}");
        let compose = include_str!("../../compose.example.yml");
        let limits: Vec<_> = compose
            .lines()
            .filter(|l| l.trim().starts_with("mem_limit:"))
            .collect();
        assert_eq!(limits, [format!("    mem_limit: {}m", LIMIT / MIB)]);
    }

    #[test]
    fn the_moves_of_one_owner_take_no_more_than_twice_the_room_of_a_user() {
        let bodies = Bodies::default();
        let [ann, bob] = [Uuid::from_u128(1), Uuid::from_u128(2)];
        let mut taken = Vec::new();
        for of in [10, 10, 11, 11] {
            let of = Uuid::from_u128(of);
            taken.push(bodies.take_of_move(ann, of, MOVE_PIECE).unwrap());
            assert!(bodies.take(Some(ann), MOST_OF_BODIES_PER_USER).is_ok());
        }
        let more = |owner, of| bodies.take_of_move(owner, Uuid::from_u128(of), MOVE_PIECE);
        assert_eq!(more(ann, 12).unwrap_err(), NoPlace::OfUser);
        assert!(more(bob, 13).is_ok());
        taken.pop();
        assert!(more(ann, 12).is_ok());
        taken.truncate(2);
        // One move has no more than a user, whatever else there is.
        assert_eq!(more(ann, 10).unwrap_err(), NoPlace::OfUser);
    }
}
