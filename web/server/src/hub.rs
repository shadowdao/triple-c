//! The live connections of systems. They are kept in memory only: there is one
//! running copy of the service.
//!
//! What the database says about a credential changes first, and then whoever
//! changed it tells the hub, once the change is committed. A connection that is
//! being made reads the database after it is registered. So one of the two
//! always sees the other.
//!
//! Each connection has a door, which is closed at first: see [`crate::updates::door`]. What
//! people do on a system goes through [`Hub::agent`], which refuses while it is closed.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{timeout, timeout_at, Instant};
use tokio_util::sync::{CancellationToken, DropGuard};
use triple_c_mux::Opener;
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError, AgentToken, Opening};
use crate::error::ApiError;
use crate::memory::{
    Each, FullLog, NoPlace, Places, Taken, UserPlaces, MOST_PLAIN, MOST_PORT_LASTING,
    MOST_PORT_LASTING_PER_USER, MOST_PORT_REQUESTS, MOST_PORT_REQUESTS_PER_USER, MOST_PORT_STREAMS,
    MOST_PORT_STREAMS_PER_USER, MOST_PORT_WAITING,
};
use crate::reports::Connected;
use crate::systems::{Caller, CredentialId, State, SystemId};
use crate::updates::door::{Leaf, Shut};

// Machines are their owners', and each can make the service hold as much as
// `triple_c_mux` allows. `crate::memory` has the sum of these bounds.

/// How many connections the systems of one user can have together.
pub const MOST_PER_USER: usize = 50;
/// How many connections there can be in all.
pub const MOST_CONNECTIONS: usize = 300;
/// How many streams for requests there can be in all, on all connections, with
/// those that were given up and that their connection has not forgotten yet.
pub const MOST_STREAMS: usize = 482;
/// How many of them can be on connections of one user.
pub const MOST_STREAMS_PER_USER: usize = 80;
/// How many of the streams can be for terminals, and for downloads, which are few. The
/// rest is kept for short
/// calls, without which nobody could even end a terminal. It is more than one
/// user can have.
pub const MOST_TERMINALS: usize = 400;
/// How many of one user's can be: 20 that are attached, and twice as many that
/// their connection has not forgotten yet.
pub const MOST_TERMINALS_PER_USER: usize = 60;

/// How many connections can be there that no machine has said hello on. They
/// count as connections of requests, of which half are left for people.
pub const MOST_WAITING: usize = 64;
/// How many of them can be for one user's systems.
pub const MOST_WAITING_PER_USER: usize = 8;
/// And with one credential: a machine has one, or two if it lost the first.
pub const MOST_WAITING_PER_CREDENTIAL: usize = 2;
/// How long a connection waits for the place of the one that it replaces.
const MAKES_ROOM: Duration = Duration::from_secs(1);

const _: () = assert!(MOST_WAITING * 2 <= MOST_PLAIN);
const _: () = assert!(MOST_STREAMS - MOST_TERMINALS > MOST_STREAMS_PER_USER);

#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<Connections>>);

struct Connections {
    /// The number of the last one.
    last: u64,
    /// There are few enough to look through them all.
    live: Vec<Connection>,
    /// Of each user too, for as long as anything uses them, which can be longer
    /// than the user has a connection.
    streams: Places,
    terminals: Places,
    /// Those who say nothing yet.
    waiting: Places,
    waiting_with: Each<CredentialId>,
    /// Of connections, until their sockets are closed: longer than in `live`.
    sockets: Places,
    ports: PortRooms,
    full: FullLog,
}

impl Default for Connections {
    fn default() -> Connections {
        let full = FullLog::default();
        Connections {
            last: 0,
            live: Vec::new(),
            streams: Places::new(MOST_STREAMS, MOST_STREAMS_PER_USER),
            terminals: Places::new(MOST_TERMINALS, MOST_TERMINALS_PER_USER),
            waiting: Places::new(MOST_WAITING, MOST_WAITING_PER_USER),
            waiting_with: Each::new(MOST_WAITING_PER_CREDENTIAL),
            sockets: Places::new(MOST_CONNECTIONS, MOST_PER_USER),
            ports: PortRooms::new(full.clone()),
            full,
        }
    }
}

impl Connections {
    fn streams(&self, owner: Uuid) -> Streams {
        Streams {
            all: self.streams.of(owner),
            terminals: self.terminals.of(owner),
            full: self.full.clone(),
        }
    }

    /// Moves the credential's connection, if there is one, to the active place.
    /// Another that has it was revoked.
    fn make_active(&mut self, system: SystemId, credential: CredentialId) {
        self.live.retain(|c| {
            c.caller.system != system
                || c.caller.credential == credential
                || c.caller.state != State::Active
        });
        for connection in &mut self.live {
            if connection.caller.credential == credential {
                connection.caller.state = State::Active;
            }
        }
    }
}

/// The streams that a user may still open.
#[derive(Clone)]
pub(crate) struct Streams {
    all: UserPlaces,
    terminals: UserPlaces,
    full: FullLog,
}

impl Streams {
    /// Room for a short call, until this is dropped.
    pub(crate) fn take(&self) -> Result<Taken, AgentError> {
        self.all.take(1).map_err(|why| self.refuse(why, "requests"))
    }

    /// Room for a terminal, until this and all its clones are dropped.
    pub(crate) fn take_terminal(&self) -> Result<TerminalRoom, AgentError> {
        let of_terminals = self.terminals.take(1);
        let of_terminals = of_terminals.map_err(|why| self.refuse(why, "terminals"))?;
        Ok(TerminalRoom(Arc::new([of_terminals, self.take()?])))
    }

    fn refuse(&self, why: NoPlace, what: &str) -> AgentError {
        match why {
            NoPlace::OfUser => AgentError::Busy,
            NoPlace::AtAll => {
                self.full.note(what);
                AgentError::Full
            }
        }
    }
}

/// Room for one attached terminal: its stream, and what is on the way from it to
/// the browser. Taken until all clones of it are dropped.
#[derive(Clone)]
pub struct TerminalRoom(#[allow(dead_code)] Arc<[Taken; 2]>);

/// The room for requests to ports of systems, and for their streams.
///
/// Each is counted by its owner, whichever of their systems it is for. A stream counts
/// from before it is opened until its connection has forgotten it: see
/// [`crate::agent::AgentClient::dial_in`].
#[derive(Clone)]
pub struct PortRooms(Arc<Rooms>);

struct Rooms {
    requests: Places,
    waiting: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    /// Of the streams, those that are for ordinary requests. How many there are of them in
    /// all follows from the two others.
    ordinary: Each<Uuid>,
    /// And those that last.
    lasting: Places,
    full: FullLog,
}

/// A request to a port waits, for as long as this is there.
pub struct Waiting(#[allow(dead_code)] OwnedSemaphorePermit);

/// Room for one request to a port, until this is dropped: see
/// [`crate::serve::Place::lasts`].
pub struct PortRequestRoom(#[allow(dead_code)] Taken);

/// Room for one stream to a program. Taken until all clones of it are dropped.
#[derive(Clone)]
pub struct PortRoom(Arc<StreamRoom>);

struct StreamRoom {
    kind: Mutex<StreamKind>,
    lasting: UserPlaces,
    _of_all: OwnedSemaphorePermit,
}

enum StreamKind {
    Ordinary(#[allow(dead_code)] OwnedSemaphorePermit),
    Lasting(#[allow(dead_code)] Taken),
}

impl PortRooms {
    fn new(full: FullLog) -> PortRooms {
        PortRooms(Arc::new(Rooms {
            requests: Places::new(MOST_PORT_REQUESTS, MOST_PORT_REQUESTS_PER_USER),
            waiting: Arc::new(Semaphore::new(MOST_PORT_WAITING)),
            streams: Arc::new(Semaphore::new(MOST_PORT_STREAMS)),
            ordinary: Each::new(MOST_PORT_STREAMS_PER_USER),
            lasting: Places::new(MOST_PORT_LASTING, MOST_PORT_LASTING_PER_USER),
            full,
        }))
    }

    /// Room for a request to a port of `owner`, if there is some now. Whoever waits already
    /// comes first.
    pub fn request(&self, owner: Uuid) -> Result<PortRequestRoom, NoPlace> {
        let room = self.0.requests.of(owner).take(1);
        let room = room.map_err(|why| self.refuse(why, "requests to ports"))?;
        Ok(PortRequestRoom(room))
    }

    /// The same, as soon as there is some, but not after `time`.
    pub async fn request_soon(
        &self,
        _waiting: &Waiting,
        owner: Uuid,
        time: Duration,
    ) -> Result<PortRequestRoom, NoPlace> {
        let places = self.0.requests.of(owner);
        let room = places.wait_until(Instant::now() + time).await;
        let room = room.map_err(|why| self.refuse(why, "requests to ports"))?;
        Ok(PortRequestRoom(room))
    }

    /// For a request that has no room yet. It is still one of the connections that are
    /// there for everybody, so there are only few of these.
    pub fn waiting(&self) -> Result<Waiting, NoPlace> {
        let place = self.0.waiting.clone().try_acquire_owned();
        let place = place.map_err(|_| self.refuse(NoPlace::AtAll, "requests that wait for ports"));
        Ok(Waiting(place?))
    }

    /// Room for a stream to a port of `owner`, as soon as there is some, but not after
    /// `time`: first come, first served. Nobody waits for a lasting one of which there are
    /// too many, since they do not end.
    pub async fn stream(
        &self,
        owner: Uuid,
        lasts: bool,
        time: Duration,
    ) -> Result<PortRoom, NoPlace> {
        let until = Instant::now() + time;
        let lasting = self.0.lasting.of(owner);
        // The user's own comes first, so that nobody takes anything from the others by
        // waiting.
        let kind = match lasts {
            true => {
                let place = lasting.take(1);
                StreamKind::Lasting(place.map_err(|why| self.refuse(why, "lasting streams"))?)
            }
            false => {
                let place = self.0.ordinary.of(owner).acquire_owned();
                let place = timeout_at(until, place).await.ok().and_then(Result::ok);
                StreamKind::Ordinary(place.ok_or(NoPlace::OfUser)?)
            }
        };
        let of_all = timeout_at(until, self.0.streams.clone().acquire_owned()).await;
        let of_all = of_all.ok().and_then(Result::ok);
        let of_all = of_all.ok_or_else(|| self.refuse(NoPlace::AtAll, "streams to ports"))?;
        Ok(PortRoom(Arc::new(StreamRoom {
            kind: Mutex::new(kind),
            lasting,
            _of_all: of_all,
        })))
    }

    /// Why `owner` cannot have `count` more lasting streams now, if so.
    pub fn no_lasting(&self, owner: Uuid, count: usize) -> Option<NoPlace> {
        let why = self.0.lasting.of(owner).lacks(count)?;
        Some(self.refuse(why, "lasting streams"))
    }

    fn refuse(&self, why: NoPlace, what: &str) -> NoPlace {
        if why == NoPlace::AtAll {
            self.0.full.note(what);
        }
        why
    }
}

impl PortRoom {
    /// Its stream counts as a lasting one from now on, and its ordinary place is free. If
    /// there is no room, nothing changes, and the stream must end. For an answer that turns
    /// out to be events.
    pub fn lasts(&self) -> Result<(), NoPlace> {
        let mut kind = self.0.kind.lock().unwrap_or_else(PoisonError::into_inner);
        if let StreamKind::Ordinary(_) = *kind {
            *kind = StreamKind::Lasting(self.0.lasting.take(1)?);
        }
        Ok(())
    }
}

/// Room for one connection on which nothing has been said yet.
pub(crate) struct WaitingRoom(
    #[allow(dead_code)] OwnedSemaphorePermit,
    #[allow(dead_code)] Taken,
);

/// Taking this out of the hub ends the connection.
struct Connection {
    number: u64,
    caller: Caller,
    agent: AgentClient,
    door: Door,
    /// Nobody else keeps it.
    _token: Arc<AgentToken>,
    _end: DropGuard,
}

struct Door {
    /// Why nobody gets in, if so.
    shut: Option<Shut>,
    /// What was opened and may go on.
    opening: Option<Opening>,
    /// How often it was moved.
    moved: u64,
}

impl Door {
    fn moves(&mut self, to: Leaf) {
        self.moved += 1;
        self.shut = match to {
            Leaf::Open => None,
            Leaf::Barred(why) | Leaf::Closed(why) => Some(why),
        };
        match to {
            Leaf::Open => drop(self.opening.get_or_insert_default()),
            Leaf::Barred(_) => {}
            Leaf::Closed(why) => {
                if let Some(opening) = self.opening.take() {
                    opening.ends(why);
                }
            }
        }
    }
}

/// A door as somebody saw it, to be moved only if nobody else has moved it since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenDoor {
    pub system: SystemId,
    connection: u64,
    moved: u64,
}

/// There are as many connections as there may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// Keeps a connection in the hub until this is dropped.
pub struct Registration {
    hub: Hub,
    number: u64,
    end: CancellationToken,
}

impl Registration {
    /// Completes when the hub has given the connection up. It must then end at
    /// once.
    pub async fn ended(&self) {
        self.end.cancelled().await;
    }

    /// Its door as it is now. `None` if the hub has given the connection up.
    pub fn door(&self) -> Option<SeenDoor> {
        let connections = self.hub.lock();
        let mut live = connections.live.iter();
        live.find(|one| one.number == self.number)
            .map(Connection::seen)
    }

    /// Corrects the state, which may have changed before the connection was
    /// registered. It never goes from active back to pending: then `state` is
    /// what is out of date.
    pub fn confirm(&self, state: State) {
        let mut connections = self.hub.lock();
        let found = connections.live.iter().find(|c| c.number == self.number);
        if let (Some(caller), State::Active) = (found.map(|c| c.caller), state) {
            connections.make_active(caller.system, caller.credential);
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.hub.end(|connection| connection.number == self.number);
    }
}

impl Connection {
    fn counts(&self) -> bool {
        self.caller.state == State::Active && self.door.shut != Some(Shut::Unknown)
    }

    fn seen(&self) -> SeenDoor {
        SeenDoor {
            system: self.caller.system,
            connection: self.number,
            moved: self.door.moved,
        }
    }
}

impl Hub {
    /// Whether a file of `system` has to leave room on the lines that it goes over: somebody types
    /// in a terminal of any of `owner`'s systems, or there is a voice call on this one, whoever
    /// the file is for.
    pub fn is_busy(&self, owner: Uuid, system: SystemId) -> bool {
        let connections = self.lock();
        connections.live.iter().any(|one| {
            let is_typed_in = one.caller.owner == owner && one.agent.is_typed_in();
            is_typed_in || (one.caller.system == system && one.agent.has_call())
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connections> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Room for a connection on which nothing has been said yet.
    pub(crate) fn waiting(&self, caller: &Caller) -> Option<WaitingRoom> {
        let connections = self.lock();
        let with = connections.waiting_with.of(caller.credential);
        let with = with.try_acquire_owned().ok()?;
        match connections.waiting.of(caller.owner).take(1) {
            Ok(taken) => Some(WaitingRoom(with, taken)),
            Err(NoPlace::OfUser) => None,
            Err(NoPlace::AtAll) => {
                connections.full.note("connections without a hello");
                None
            }
        }
    }

    /// Room for the socket of a connection to a system. If there is none, the
    /// one that it replaces makes room, which it does at once: see
    /// [`Hub::has_room`].
    pub(crate) async fn room(&self, caller: &Caller) -> Option<Taken> {
        let places = self.lock().sockets.of(caller.owner);
        let why = match places.take(1) {
            Ok(taken) => return Some(taken),
            Err(why) => why,
        };
        if let Ok(taken) = timeout(MAKES_ROOM, async {
            self.disconnect(caller.credential);
            places.wait().await
        })
        .await
        {
            return taken;
        }
        if why == NoPlace::AtAll {
            self.lock().full.note("connections of systems");
        }
        None
    }

    /// Whether another system of this user could connect. If not, nobody may
    /// take the time to close a connection well.
    pub(crate) fn has_room(&self, owner: Uuid) -> bool {
        self.lock().sockets.of(owner).is_any_left()
    }

    /// Adds a connection. An earlier one with the same credential is ended: the
    /// machine would not call again if it still had it.
    ///
    /// A system can have one active and one pending connection. If another
    /// credential has the place, that is an error: a second pending one must
    /// wait, and a second active one was revoked just now.
    pub fn register(
        &self,
        caller: Caller,
        opener: Opener,
        token: AgentToken,
    ) -> Result<Registration, Full> {
        let mut connections = self.lock();
        let others = || {
            let live = connections.live.iter().map(|c| c.caller);
            live.filter(|other| other.credential != caller.credential)
        };
        let is_taken =
            others().any(|other| other.system == caller.system && other.state == caller.state);
        let of_user = others().filter(|other| other.owner == caller.owner).count();
        if is_taken || of_user >= MOST_PER_USER {
            return Err(Full);
        }
        if others().count() >= MOST_CONNECTIONS {
            connections.full.note("connections of systems");
            return Err(Full);
        }
        connections
            .live
            .retain(|c| c.caller.credential != caller.credential);
        connections.last += 1;
        let number = connections.last;
        let end = CancellationToken::new();
        let token = Arc::new(token);
        let streams = connections.streams(caller.owner);
        connections.live.push(Connection {
            number,
            caller,
            agent: AgentClient::new(opener, &token, streams),
            door: Door {
                shut: Some(Shut::Unknown),
                opening: None,
                moved: 0,
            },
            _token: token,
            _end: end.clone().drop_guard(),
        });
        drop(connections);
        Ok(Registration {
            hub: self.clone(),
            number,
            end,
        })
    }

    /// The room for what is passed on to ports. None of it is that of anything else.
    pub fn ports(&self) -> PortRooms {
        self.lock().ports.clone()
    }

    /// Where it is noted that the service is full.
    pub fn full(&self) -> FullLog {
        self.lock().full.clone()
    }

    /// Every connection of a system's own machine, once it is known who gets in.
    pub fn connected(&self) -> Vec<Connected> {
        let connections = self.lock();
        let active = connections.live.iter();
        let active = active.filter(|c| c.counts());
        let each = active.map(|connection| Connected {
            owner: connection.caller.owner,
            system: connection.caller.system,
            connection: connection.number,
        });
        each.collect()
    }

    /// Whether the system has a connection of its own machine, and it is known who gets in.
    pub fn is_connected(&self, system: SystemId) -> bool {
        let connections = self.lock();
        let mut live = connections.live.iter();
        live.any(|one| one.caller.system == system && one.counts())
    }

    /// The agent of a system, for what people do there: through the connection of its
    /// active credential, and only while its door is open. All that is begun with it ends
    /// when the door closes. Which system someone may ask for is the caller's to check.
    pub fn agent(&self, system: SystemId) -> Result<AgentClient, ApiError> {
        let connections = self.lock();
        let mut live = connections.live.iter();
        let found = live.find(|one| {
            let caller = &one.caller;
            caller.system == system && caller.state == State::Active
        });
        let found = found.ok_or(AgentError::NotConnected)?;
        match (found.door.shut, &found.door.opening) {
            (None, Some(opening)) => Ok(found.agent.within(opening)),
            (why, _) => Err(AgentError::Shut(why.unwrap_or(Shut::Unknown)).into()),
        }
    }

    /// The same whatever its door is, for the service's own work. **Never for what a person
    /// or a program of theirs asks for.**
    pub fn agent_behind(&self, system: SystemId) -> Result<AgentClient, ApiError> {
        self.find(system, State::Active)
    }

    /// Why nobody gets into a system that is connected, if so.
    pub fn shut(&self, system: SystemId) -> Option<Shut> {
        let connections = self.lock();
        let mut live = connections.live.iter();
        let found = live.find(|one| {
            let caller = &one.caller;
            caller.system == system && caller.state == State::Active
        });
        found.and_then(|one| one.door.shut)
    }

    /// The doors of all connections that count. Of one that has just come, whoever has
    /// registered it decides first: only they know whether it is a new start.
    pub fn doors(&self) -> Vec<SeenDoor> {
        let connections = self.lock();
        let active = connections.live.iter();
        let active = active.filter(|one| one.counts());
        active.map(Connection::seen).collect()
    }

    /// Moves a door, unless it is another connection's by now, or somebody else has moved it
    /// since: they knew more.
    pub fn settle(&self, seen: SeenDoor, to: Leaf) {
        let mut connections = self.lock();
        let mut live = connections.live.iter_mut();
        let found = live.find(|one| one.number == seen.connection);
        if let Some(one) = found.filter(|one| one.door.moved == seen.moved) {
            one.door.moves(to);
        }
    }

    /// Moves the door of a system, on each connection that it has.
    pub fn move_door(&self, system: SystemId, to: Leaf) {
        let mut connections = self.lock();
        let live = connections.live.iter_mut();
        for one in live.filter(|one| one.caller.system == system) {
            one.door.moves(to);
        }
    }

    /// The agent on a machine that is to become this system, but is not yet.
    /// Never for what the owner asks for.
    pub fn pending_agent(&self, system: SystemId) -> Result<AgentClient, ApiError> {
        self.find(system, State::Pending)
    }

    /// The agent on the machine with this credential, whether that is the active
    /// one or not. Never for what the owner asks for.
    pub fn agent_with(&self, credential: CredentialId) -> Result<AgentClient, ApiError> {
        self.find_by(|caller| caller.credential == credential)
    }

    fn find(&self, system: SystemId, state: State) -> Result<AgentClient, ApiError> {
        self.find_by(|caller| caller.system == system && caller.state == state)
    }

    fn find_by(&self, is_it: impl Fn(&Caller) -> bool) -> Result<AgentClient, ApiError> {
        let connections = self.lock();
        let mut live = connections.live.iter();
        let found = live.find(|connection| is_it(&connection.caller));
        Ok(found.ok_or(AgentError::NotConnected)?.agent.clone())
    }

    /// Call after [`crate::systems::activate`] is committed: moves the
    /// credential's connection over, if there is one, and ends the others.
    pub fn activate(&self, system: SystemId, credential: CredentialId) {
        let mut connections = self.lock();
        connections
            .live
            .retain(|c| c.caller.system != system || c.caller.credential == credential);
        connections.make_active(system, credential);
    }

    /// Call after a credential's revocation is committed.
    pub fn disconnect(&self, credential: CredentialId) {
        self.end(|connection| connection.caller.credential == credential);
    }

    /// Call after [`crate::systems::revoke_all`] is committed.
    pub fn disconnect_system(&self, system: SystemId) {
        self.end(|connection| connection.caller.system == system);
    }

    /// Call after a user was blocked and that is committed.
    pub fn disconnect_user(&self, owner: Uuid) {
        self.end(|connection| connection.caller.owner == owner);
    }

    fn end(&self, which: impl Fn(&Connection) -> bool) {
        self.lock().live.retain(|connection| !which(connection));
    }
}
