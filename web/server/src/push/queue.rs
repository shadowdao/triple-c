//! What waits to be sent. It holds no names, no texts and no addresses: whether
//! anything is still to be said, and what, is asked right before that.

use std::ops::RangeInclusive;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use uuid::Uuid;

use super::hosts::{Service, MOST_ADDED};

/// Those of the browsers' makers, and those that an admin added.
pub(super) const LANES: usize = 4 + MOST_ADDED;
/// How many can wait for one service. So one that is slow takes the room of no
/// other.
const MOST_WAITING: usize = 500;
/// How long after it was to be told something is still worth sending.
const LONGEST: Duration = Duration::from_secs(10 * 60);
/// The room that all take.
pub(super) const QUEUE: usize = LANES * MOST_WAITING * size_of::<Delivery>();

pub(super) fn lane(service: Service) -> usize {
    match service {
        Service::Google => 0,
        Service::Mozilla => 1,
        Service::Apple => 2,
        Service::Microsoft => 3,
        Service::Added(number) => 4 + number,
    }
}

/// How a service is called in the log.
pub(super) fn name(lane: usize) -> &'static str {
    ["Google", "Mozilla", "Apple", "Microsoft"]
        .get(lane)
        .unwrap_or(&"a host that an admin added")
}

/// One device is to be told of these batches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Delivery {
    pub(super) device: Uuid,
    pub(super) user: Uuid,
    pub(super) batches: RangeInclusive<u64>,
    /// How often it was tried.
    pub(super) tries: usize,
    since: Instant,
    ready: Instant,
}

impl Delivery {
    pub(super) fn new(device: Uuid, user: Uuid, batch: u64, now: Instant) -> Delivery {
        Delivery {
            device,
            user,
            batches: batch..=batch,
            tries: 0,
            since: now,
            ready: now,
        }
    }

    /// To be tried again after `wait`.
    pub(super) fn again(self, wait: Duration, now: Instant) -> Delivery {
        Delivery {
            tries: self.tries + 1,
            ready: now + wait,
            ..self
        }
    }
}

#[derive(Default)]
pub(super) struct Queue(Mutex<[Vec<Delivery>; LANES]>);

impl Queue {
    fn lock(&self) -> MutexGuard<'_, [Vec<Delivery>; LANES]> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether there was room.
    pub(super) fn add(&self, lane: usize, delivery: Delivery) -> bool {
        let waiting = &mut self.lock()[lane];
        let mut same = waiting.iter_mut();
        // It gets one that says all.
        if let Some(other) = same.find(|other| other.device == delivery.device) {
            let first = *other.batches.start().min(delivery.batches.start());
            let last = *other.batches.end().max(delivery.batches.end());
            other.batches = first..=last;
            other.since = other.since.max(delivery.since);
            // What is new keeps the place of what it goes with, or whoever hears of
            // most would never have a turn. What failed is not tried sooner because
            // of what came meanwhile.
            if delivery.tries > 0 {
                other.ready = other.ready.max(delivery.ready);
            }
            other.tries = other.tries.min(delivery.tries);
            return true;
        }
        let has_room = waiting.len() < MOST_WAITING;
        if has_room {
            waiting.push(delivery);
        }
        has_room
    }

    /// What is to be sent now, the first that was ready first.
    pub(super) fn next(&self, lane: usize, now: Instant) -> Option<Delivery> {
        let waiting = &mut self.lock()[lane];
        waiting.retain(|one| now.duration_since(one.since) < LONGEST);
        let ready = waiting
            .iter()
            .enumerate()
            .filter(|(_, one)| one.ready <= now);
        let (first, _) = ready.min_by_key(|(_, one)| one.ready)?;
        Some(waiting.remove(first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: usize) -> Uuid {
        Uuid::from_u128(n as u128)
    }

    #[test]
    fn a_device_waits_only_once_and_the_first_is_the_first() {
        let queue = Queue::default();
        let now = Instant::now();
        let after = |seconds| now + Duration::from_secs(seconds);
        assert!(queue.add(0, Delivery::new(id(1), id(9), 5, now)));
        assert!(queue.add(0, Delivery::new(id(2), id(9), 5, after(1))));
        assert!(queue.add(0, Delivery::new(id(1), id(9), 7, after(2))));
        // Another service's are of no concern.
        assert_eq!(queue.next(1, after(3)), None);
        let one = queue.next(0, after(2)).unwrap();
        assert_eq!((one.device, one.batches), (id(1), 5..=7));
        assert_eq!(queue.next(0, after(2)).unwrap().device, id(2));
        assert_eq!(queue.next(0, after(9)), None);
    }

    /// Whoever hears of most has a turn as others have.
    #[test]
    fn more_news_costs_nobody_their_place() {
        let queue = Queue::default();
        let now = Instant::now();
        let after = |seconds| now + Duration::from_secs(seconds);
        for n in 0..21 {
            queue.add(0, Delivery::new(id(n), id(9), 1, after(n as u64)));
        }
        // One is sent every 6 seconds, and the others have news all the time.
        let mut turns = Vec::new();
        for turn in 0..100 {
            let at = after(30 + turn * 6);
            let one = queue.next(0, at).unwrap();
            turns.push(one.device);
            for n in 0..21 {
                queue.add(0, Delivery::new(id(n), id(9), 2 + turn, at));
            }
        }
        for n in 0..21 {
            let count = turns.iter().filter(|one| **one == id(n)).count();
            assert!(count >= 4, "{n} had {count} turns");
        }
    }

    /// It is tried again when the service said, with all that came meanwhile.
    #[test]
    fn a_failure_waits_its_time_also_behind_what_is_new() {
        let queue = Queue::default();
        let now = Instant::now();
        let after = |seconds| now + Duration::from_secs(seconds);
        let failed = Delivery::new(id(1), id(9), 1, now);
        queue.add(0, Delivery::new(id(1), id(9), 2, after(5)));
        queue.add(0, failed.again(Duration::from_secs(60), after(10)));
        assert_eq!(queue.next(0, after(69)), None);
        assert_eq!(queue.next(0, after(70)).unwrap().batches, 1..=2);
    }

    #[test]
    fn what_failed_waits_and_what_is_old_is_dropped() {
        let queue = Queue::default();
        let now = Instant::now();
        let after = |seconds| now + Duration::from_secs(seconds);
        let again = Delivery::new(id(1), id(9), 1, now).again(Duration::from_secs(30), now);
        queue.add(0, again.clone());
        // What is new does not make it sooner.
        queue.add(0, Delivery::new(id(1), id(9), 2, after(5)));
        assert_eq!(queue.next(0, after(29)), None);
        assert_eq!(queue.next(0, after(30)).unwrap().batches, 1..=2);
        queue.add(0, again);
        assert_eq!(queue.next(0, after(600)), None);
    }

    #[test]
    fn the_queue_has_an_end() {
        let queue = Queue::default();
        let now = Instant::now();
        let add = |lane, n| queue.add(lane, Delivery::new(id(n), id(9), 1, now));
        assert!((0..MOST_WAITING).all(|n| add(0, n)));
        assert!(!add(0, MOST_WAITING));
        assert!(add(0, 5), "it waits already");
        assert!(add(1, MOST_WAITING));
        assert!(queue.next(0, now).is_some());
        assert!(add(0, MOST_WAITING));
    }
}
