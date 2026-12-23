//! The live connections of systems. They are kept in memory only: there is one
//! running copy of the service.
//!
//! What the database says about a credential changes first, and then whoever
//! changed it tells the hub, once the change is committed. A connection that is
//! being made reads the database after it is registered. So one of the two
//! always sees the other.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio_util::sync::{CancellationToken, DropGuard};
use triple_c_mux::Opener;
use uuid::Uuid;

use crate::agent::{AgentClient, AgentError, AgentToken};
use crate::error::ApiError;
use crate::systems::{Caller, CredentialId, State, SystemId};

/// How many connections the systems of one user can have together. The machines
/// are theirs, and each can make its connection take as much memory as
/// `triple_c_mux` allows.
const MOST_PER_USER: usize = 50;

#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<Connections>>);

#[derive(Default)]
struct Connections {
    /// The number of the last one.
    last: u64,
    /// There are few enough to look through them all.
    live: Vec<Connection>,
}

impl Connections {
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
        connections
            .live
            .retain(|c| c.caller.credential != caller.credential);
        connections.last += 1;
        let number = connections.last;
        let end = CancellationToken::new();
        let token = Arc::new(token);
        connections.live.push(Connection {
            number,
            caller,
            agent: AgentClient::new(opener, &token),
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

    fn find(&self, system: SystemId, state: State) -> Result<AgentClient, ApiError> {
        let connections = self.lock();
        let mut live = connections.live.iter();
        let found = live.find(|c| c.caller.system == system && c.caller.state == state);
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
