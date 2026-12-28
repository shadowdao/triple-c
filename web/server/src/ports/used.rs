//! When something passed last between browsers and the ports of each system. In memory only:
//! an update asks it before it ends what somebody looks at. The editor counts for itself, as
//! people have opened no port for it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use super::Kind;
use crate::systems::SystemId;

/// After that nobody asks any more.
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// A moment that moves on.
#[derive(Clone)]
pub(super) struct Last(Arc<Mutex<Instant>>);

impl Last {
    pub(super) fn now() -> Last {
        Last(Arc::new(Mutex::new(Instant::now())))
    }

    pub(super) fn get(&self) -> Instant {
        *lock(&self.0)
    }

    pub(super) fn is_now(&self) {
        *lock(&self.0) = Instant::now();
    }
}

/// Whether the ports of one kind of a system were used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Yes,
    No,
    /// The service has not been there for long enough to know.
    Unknown,
}

pub struct Used {
    /// Nothing is known of the time before.
    since: Instant,
    systems: Mutex<HashMap<(SystemId, Kind), Last>>,
}

impl Default for Used {
    fn default() -> Used {
        Used {
            since: Instant::now(),
            systems: Mutex::default(),
        }
    }
}

impl Used {
    /// Whoever holds this says so as long as something passes.
    pub(super) fn by(&self, system: SystemId, kind: Kind) -> Last {
        let mut systems = lock(&self.systems);
        if let Some(last) = systems.get(&(system, kind)) {
            last.is_now();
            return last.clone();
        }
        // One that is held may still move on.
        systems.retain(|_, last| Arc::strong_count(&last.0) > 1 || last.get().elapsed() < KEPT);
        let last = Last::now();
        systems.insert((system, kind), last.clone());
        last
    }

    /// Whether that was within `time`.
    pub fn within(&self, system: SystemId, kind: Kind, time: Duration) -> Use {
        let last = lock(&self.systems).get(&(system, kind)).map(Last::get);
        if last.is_some_and(|last| last.elapsed() < time) {
            return Use::Yes;
        }
        match self.since.elapsed() < time {
            true => Use::Unknown,
            false => Use::No,
        }
    }
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn it_knows_only_what_it_has_seen() {
        const HALF: Duration = Duration::from_secs(30 * 60);
        let used = Used::default();
        let [one, other] = [1, 2].map(|id| SystemId(Uuid::from_u128(id)));
        assert_eq!(used.within(one, Kind::Program, HALF), Use::Unknown);
        let last = used.by(one, Kind::Program);
        assert_eq!(used.within(one, Kind::Program, HALF), Use::Yes);
        assert_eq!(used.within(other, Kind::Program, HALF), Use::Unknown);
        tokio::time::advance(HALF).await;
        assert_eq!(used.within(one, Kind::Program, HALF), Use::No);
        assert_eq!(used.within(other, Kind::Program, HALF), Use::No);
        assert_eq!(used.within(one, Kind::Editor, HALF), Use::No);
        // A WebSocket that is still open.
        last.is_now();
        assert_eq!(used.within(one, Kind::Program, HALF), Use::Yes);
        assert_eq!(used.within(other, Kind::Program, HALF), Use::No);
    }

    #[tokio::test(start_paused = true)]
    async fn it_forgets_what_nobody_asks_for() {
        let used = Used::default();
        let ids = [1, 2, 3].map(|id| SystemId(Uuid::from_u128(id)));
        let _held = used.by(ids[0], Kind::Program);
        drop(used.by(ids[1], Kind::Program));
        tokio::time::advance(KEPT).await;
        used.by(ids[2], Kind::Program);
        let systems = lock(&used.systems);
        assert!(
            systems.contains_key(&(ids[0], Kind::Program))
                && !systems.contains_key(&(ids[1], Kind::Program))
        );
    }
}
