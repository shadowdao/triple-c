//! At which of a system's own addresses its programs listen.
//!
//! Only a command on the system can say so, and those are few at once: so there is one at a
//! time for each system, and one in 2 seconds, for all its ports together. What it says is
//! good until a program is not reached there.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::{sleep_until, Instant};

use super::MOST_PER_SYSTEM;
use crate::agent::{AgentClient, AgentError, Loopback};
use crate::finishing::listeners;
use crate::systems::SystemId;

/// How long there is no other listing.
const PAUSE: Duration = Duration::from_secs(2);
/// Of how many systems something is kept, beside those that somebody is just asking for.
const MOST_SYSTEMS: usize = 100;

/// What is known of the programs of all systems.
#[derive(Default)]
pub struct Programs(Mutex<HashMap<SystemId, Arc<System>>>);

#[derive(Default)]
struct System {
    /// The ports that somebody who was let in has asked for, the newest last.
    wanted: Mutex<VecDeque<u16>>,
    /// Held while a listing is made.
    listing: tokio::sync::Mutex<Listing>,
}

#[derive(Default)]
struct Listing {
    /// Which one it is, of those that said something.
    number: u64,
    /// When it was made.
    at: Option<Instant>,
    /// The ways to each port that was wanted, but for those that led nowhere since.
    ways: BTreeMap<u16, Vec<Loopback>>,
    /// Why the last one said nothing.
    error: Option<AgentError>,
}

/// Where to try a program.
#[derive(Clone, Copy)]
pub(super) struct Way {
    pub at: Loopback,
    listing: u64,
}

impl Programs {
    /// Where something listens on `port` of a system, if anything does. `failed` is where it
    /// was not reached just now.
    pub(super) async fn way(
        &self,
        agent: &AgentClient,
        system: SystemId,
        port: u16,
        failed: Option<Way>,
    ) -> Result<Option<Way>, AgentError> {
        let system = self.of(system);
        // Before it is this one's turn, so that whoever is asking asks for all.
        system.want(port);
        let mut listing = system.listing.lock().await;
        if let Some(failed) = failed.filter(|failed| failed.listing == listing.number) {
            let ways = listing.ways.get_mut(&port);
            let is_last = ways.is_some_and(|ways| {
                ways.retain(|way| *way != failed.at);
                ways.is_empty()
            });
            if is_last {
                listing.ways.remove(&port);
            }
        }
        if let Some(known) = listing.known(port) {
            return known;
        }
        if let Some(at) = listing.at {
            sleep_until(at + PAUSE).await;
        }
        // Whoever goes away meanwhile has asked all the same.
        listing.at = Some(Instant::now());
        listing.error = None;
        let found = listeners(agent).await;
        listing.at = Some(Instant::now());
        match found {
            Ok(found) => {
                listing.number += 1;
                listing.ways.clear();
                for port in system.wanted() {
                    let ways = found.get(&port).map(|reach| reach.ways().collect());
                    listing.ways.insert(port, ways.unwrap_or_default());
                }
            }
            Err(error) => listing.error = Some(error),
        }
        listing.known(port).unwrap_or(Ok(None))
    }

    fn of(&self, system: SystemId) -> Arc<System> {
        let mut systems = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if systems.len() >= MOST_SYSTEMS && !systems.contains_key(&system) {
            systems.retain(|_, system| Arc::strong_count(system) > 1);
        }
        systems.entry(system).or_default().clone()
    }
}

impl System {
    fn want(&self, port: u16) {
        let mut wanted = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        wanted.retain(|other| *other != port);
        wanted.push_back(port);
        if wanted.len() > MOST_PER_SYSTEM as usize {
            wanted.pop_front();
        }
    }

    fn wanted(&self) -> Vec<u16> {
        let wanted = self.wanted.lock().unwrap_or_else(PoisonError::into_inner);
        wanted.iter().copied().collect()
    }
}

impl Listing {
    /// What it says of `port`, unless it is time for another one.
    fn known(&self, port: u16) -> Option<Result<Option<Way>, AgentError>> {
        let is_new = self.at.is_some_and(|at| at.elapsed() < PAUSE);
        let Some(ways) = self.ways.get(&port) else {
            return self.error.filter(|_| is_new).map(Err);
        };
        let way = ways.first().map(|at| Way {
            at: *at,
            listing: self.number,
        });
        // That nothing listens can be over at any moment.
        (way.is_some() || is_new).then_some(Ok(way))
    }
}
