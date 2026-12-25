//! The live connections of systems. They are kept in memory only: there is one
//! running copy of the service.
//!
//! What the database says about a credential changes first, and then whoever
//! changed it tells the hub, once the change is committed. A connection that is
//! being made reads the database after it is registered. So one of the two
//! always sees the other.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::OwnedSemaphorePermit;
use tokio::time::timeout;
use tokio_util::sync::{CancellationToken, DropGuard};
use triple_c_mux::Opener;
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError, AgentToken};
use crate::error::ApiError;
use crate::memory::{Each, FullLog, NoPlace, Places, Taken, UserPlaces, MOST_PLAIN};
use crate::reports::Connected;
use crate::systems::{Caller, CredentialId, State, SystemId};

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
/// How many of the streams can be for terminals. The rest is kept for short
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
    full: FullLog,
}

impl Default for Connections {
    fn default() -> Connections {
        Connections {
            last: 0,
            live: Vec::new(),
            streams: Places::new(MOST_STREAMS, MOST_STREAMS_PER_USER),
            terminals: Places::new(MOST_TERMINALS, MOST_TERMINALS_PER_USER),
            waiting: Places::new(MOST_WAITING, MOST_WAITING_PER_USER),
            waiting_with: Each::new(MOST_WAITING_PER_CREDENTIAL),
            sockets: Places::new(MOST_CONNECTIONS, MOST_PER_USER),
            full: FullLog::default(),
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
    /// Nobody else keeps it.
    _token: Arc<AgentToken>,
    _end: DropGuard,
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

impl Hub {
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

    /// Where it is noted that the service is full.
    pub fn full(&self) -> FullLog {
        self.lock().full.clone()
    }

    /// Every connection that the owner of its system can use.
    pub fn connected(&self) -> Vec<Connected> {
        let connections = self.lock();
        let active = connections.live.iter();
        let active = active.filter(|c| c.caller.state == State::Active);
        let each = active.map(|connection| Connected {
            owner: connection.caller.owner,
            system: connection.caller.system,
            connection: connection.number,
        });
        each.collect()
    }

    /// Whether the system has a connection its owner can use.
    pub fn is_connected(&self, system: SystemId) -> bool {
        self.find(system, State::Active).is_ok()
    }

    /// The agent of a system, through the connection of its active credential.
    /// Which system someone may ask for is the caller's to check.
    pub fn agent(&self, system: SystemId) -> Result<AgentClient, ApiError> {
        self.find(system, State::Active)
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
