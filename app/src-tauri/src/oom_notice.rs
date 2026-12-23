//! When to tell the user that a process in a running container was killed for
//! memory. Pure bookkeeping over Docker's `oom` events; `container_watch`
//! feeds it and confirms each notice with an inspect before showing it.
//!
//! Two things make "one event, one notice" wrong. A job that forks can lose
//! many processes in seconds. And when the container itself is dying of it,
//! the same `oom` event comes first: measured on Engine 29.10 (cgroup v2),
//! `die` followed 70-125 ms later in 9 of 9 containers, and never before. So a
//! notice waits [`SETTLE`], a death in that time cancels it, and the "stopped
//! after running out of memory" message is the only one shown.

use std::collections::HashMap;
use std::time::Duration;

use tokio::time::Instant;

/// How long a container has to die of an out-of-memory kill before it counts
/// as having survived it. Far above the measured ~0.1 s, for a busy machine;
/// one that dies later still ends with only the exit message, because the UI
/// replaces the notice with it.
pub const SETTLE: Duration = Duration::from_secs(3);

/// Kills closer together than this are one burst and get one notice. Measured
/// from the latest kill, so a job that keeps failing stays one notice until it
/// has been quiet this long.
pub const QUIET: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Default)]
pub struct OomNotices {
    containers: HashMap<String, Seen>,
}

#[derive(Debug, Default)]
struct Seen {
    /// Docker's own timestamp of the newest event taken, so one replayed after
    /// a reconnect is recognised whatever the two clocks say.
    newest_ns: i64,
    /// The latest kill of the current burst; `None` once the container died.
    last_kill: Option<Instant>,
    /// When the pending notice is due.
    due: Option<Instant>,
}

impl OomNotices {
    /// An `oom` event for `container`, stamped `at_ns` by Docker.
    pub fn killed(&mut self, container: &str, at_ns: i64, now: Instant) {
        let seen = self.containers.entry(container.to_string()).or_default();
        if at_ns <= seen.newest_ns {
            return;
        }
        seen.newest_ns = at_ns;
        let new_burst = seen.last_kill.is_none_or(|last| now.duration_since(last) >= QUIET);
        seen.last_kill = Some(now);
        if new_burst {
            seen.due = Some(now + SETTLE);
        }
    }

    /// `container` died: nothing pending survives, and its next run starts a
    /// new burst.
    pub fn died(&mut self, container: &str) {
        if let Some(seen) = self.containers.get_mut(container) {
            seen.last_kill = None;
            seen.due = None;
        }
    }

    /// When [`Self::take_due`] next has something.
    pub fn next_due(&self) -> Option<Instant> {
        self.containers.values().filter_map(|s| s.due).min()
    }

    /// The containers whose notice is due, each returned once.
    pub fn take_due(&mut self, now: Instant) -> Vec<String> {
        self.containers
            .iter_mut()
            .filter(|(_, s)| s.due.is_some_and(|due| due <= now))
            .map(|(id, s)| {
                s.due = None;
                id.clone()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const SEC: Duration = Duration::from_secs(1);

    #[test]
    fn a_container_that_survives_gets_one_notice_after_the_settle_time() {
        let (mut n, t) = (OomNotices::default(), Instant::now());
        assert_eq!(n.next_due(), None);
        n.killed("a", 1, t);
        assert_eq!(n.next_due(), Some(t + SETTLE));
        assert!(n.take_due(t + SETTLE - MS).is_empty());
        assert_eq!(n.take_due(t + SETTLE), vec!["a"]);
        assert!(n.take_due(t + SETTLE).is_empty(), "once");
        assert_eq!(n.next_due(), None);
    }

    #[test]
    fn a_container_that_dies_of_it_gets_none() {
        let (mut n, t) = (OomNotices::default(), Instant::now());
        n.killed("a", 1, t);
        n.died("a");
        assert_eq!(n.next_due(), None);
        assert!(n.take_due(t + QUIET).is_empty());
        n.died("never seen");
    }

    #[test]
    fn a_burst_is_one_notice_and_does_not_postpone_it() {
        let (mut n, t) = (OomNotices::default(), Instant::now());
        for i in 0..100 {
            n.killed("a", 1 + i as i64, t + i * 100 * MS);
        }
        assert_eq!(n.next_due(), Some(t + SETTLE));
        assert_eq!(n.take_due(t + 10 * SEC), vec!["a"]);
        n.killed("a", 500, t + 11 * SEC);
        assert_eq!(n.next_due(), None, "same burst");
    }

    #[test]
    fn quiet_is_measured_from_the_latest_kill() {
        let (mut n, t) = (OomNotices::default(), Instant::now());
        n.killed("a", 1, t);
        n.take_due(t + SETTLE);
        n.killed("a", 2, t + QUIET - SEC);
        assert_eq!(n.next_due(), None);
        n.killed("a", 3, t + QUIET + 60 * SEC);
        assert_eq!(n.next_due(), None, "61 s after the last one");
        let later = t + QUIET + 60 * SEC + QUIET;
        n.killed("a", 4, later);
        assert_eq!(n.next_due(), Some(later + SETTLE));
    }

    #[test]
    fn a_restarted_container_starts_a_new_burst() {
        let (mut n, t) = (OomNotices::default(), Instant::now());
        n.killed("a", 1, t);
        n.take_due(t + SETTLE);
        n.died("a");
        n.killed("a", 2, t + 20 * SEC);
        assert_eq!(n.take_due(t + 20 * SEC + SETTLE), vec!["a"]);
    }

    #[test]
    fn an_event_replayed_after_a_reconnect_is_ignored_however_late() {
        let (mut n, t) = (OomNotices::default(), Instant::now());
        n.killed("a", 10, t);
        n.take_due(t + SETTLE);
        for old in [10, 9] {
            n.killed("a", old, t + 2 * QUIET);
            assert_eq!(n.next_due(), None);
        }
        // A replayed kill of a run that has ended is as old.
        n.died("a");
        n.killed("a", 10, t + 2 * QUIET);
        assert_eq!(n.next_due(), None);
    }

    #[test]
    fn containers_do_not_share_a_burst() {
        let (mut n, t) = (OomNotices::default(), Instant::now());
        n.killed("a", 1, t);
        n.killed("b", 1, t + SEC);
        assert_eq!(n.take_due(t + SETTLE), vec!["a"]);
        assert_eq!(n.next_due(), Some(t + SEC + SETTLE));
        assert_eq!(n.take_due(t + SEC + SETTLE), vec!["b"]);
    }
}
