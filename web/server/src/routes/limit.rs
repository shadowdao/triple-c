//! How many sign-ins, and how many connections from machines, the service
//! takes on. Anybody can start one, and each costs work here, and sign-ins at
//! the provider too. The limits are for everybody together. For sign-ins, one
//! for each address is the reverse proxy's part; machines that fail to prove
//! which system they are also have one here.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::sign_in;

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

/// How often an address may fail within [`FAILURES_FOR`].
const MOST_FAILURES: u32 = 30;
const FAILURES_FOR: Duration = Duration::from_secs(10 * 60);
/// How many addresses are remembered.
const MOST_ADDRESSES: usize = 10_000;

/// The limit on connections from machines.
pub struct ConnectLimit {
    everybody: Rate,
    failures: Mutex<Failures>,
}

impl Default for ConnectLimit {
    fn default() -> ConnectLimit {
        ConnectLimit::new(20, 200, 32)
    }
}

impl ConnectLimit {
    /// As [`SignInLimit::new`]. The limit on failures is always the same.
    pub fn new(per_second: u32, burst: u32, in_progress: usize) -> ConnectLimit {
        ConnectLimit {
            everybody: Rate::new(per_second, burst, in_progress),
            failures: Mutex::default(),
        }
    }

    /// A place for an attempt from `address`, which it has until this is
    /// dropped, or how long to wait. An address that has failed too often uses
    /// up nothing that others need.
    pub(super) fn admit(
        &self,
        address: Option<IpAddr>,
        now: Instant,
    ) -> Result<OwnedSemaphorePermit, Duration> {
        if let Some(wait) = self.failures().wait(origin(address), now) {
            return Err(wait);
        }
        self.everybody.admit(now).ok_or(Duration::from_secs(1))
    }

    /// Counts a failed attempt from `address`.
    pub(super) fn failed(&self, address: Option<IpAddr>, now: Instant) {
        self.failures().add(origin(address), now);
    }

    fn failures(&self) -> std::sync::MutexGuard<'_, Failures> {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What failures are counted by: the IPv4 address, or the /64 of an IPv6 one,
/// which is what one customer has at least. Requests without an address count
/// together.
type Origin = Option<IpAddr>;

fn origin(address: Option<IpAddr>) -> Origin {
    address.map(|address| match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() & !u128::from(u64::MAX)).into(),
    })
}

/// The origins that failed lately. Each is remembered for [`FAILURES_FOR`]
/// from its first failure, and then starts afresh.
#[derive(Default)]
struct Failures {
    /// How many there were, and when the first was.
    counts: HashMap<Origin, (u32, Instant)>,
    /// The keys of `counts` in the order they came, which is also that in
    /// which they expire: only the front needs looking at.
    order: VecDeque<Origin>,
}

impl Failures {
    fn forget_expired(&mut self, now: Instant) {
        while let Some(oldest) = self.order.front() {
            let (_, since) = self.counts[oldest];
            if now.saturating_duration_since(since) < FAILURES_FOR {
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

    /// How long `origin` must wait, if it has failed too often.
    fn wait(&mut self, origin: Origin, now: Instant) -> Option<Duration> {
        self.forget_expired(now);
        let (count, since) = self.counts.get(&origin)?;
        let passed = now.saturating_duration_since(*since);
        (*count >= MOST_FAILURES).then(|| FAILURES_FOR.saturating_sub(passed))
    }

    fn add(&mut self, origin: Origin, now: Instant) {
        self.forget_expired(now);
        if let Some((count, _)) = self.counts.get_mut(&origin) {
            *count = count.saturating_add(1);
            return;
        }
        if self.order.len() >= MOST_ADDRESSES {
            self.forget_oldest();
        }
        self.counts.insert(origin, (1, now));
        self.order.push_back(origin);
    }
}

/// Lets a request through to its handler if there is room for it.
pub(super) async fn sign_ins(
    State(limit): State<Arc<SignInLimit>>,
    request: Request,
    next: Next,
) -> Response {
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
        limit.admit(Some(address.parse().unwrap()), now).is_ok()
    }

    fn fail(limit: &ConnectLimit, address: &str, times: usize, now: Instant) {
        for _ in 0..times {
            limit.failed(Some(address.parse().unwrap()), now);
        }
    }

    #[test]
    fn machines_have_a_burst_of_200_then_20_a_second_and_32_places() {
        let limit = ConnectLimit::default();
        let start = Instant::now();
        let places: Vec<_> = (0..100).map(|_| limit.admit(None, start)).collect();
        assert_eq!(places.iter().filter(|place| place.is_ok()).count(), 32);
        drop(places);
        let admitted = |now| {
            let places = (0..1000).filter(|_| limit.admit(None, now).is_ok());
            places.count()
        };
        assert_eq!(admitted(start), 200 - 32);
        assert_eq!(admitted(start + Duration::from_secs(1)), 20);
    }

    #[test]
    fn an_address_may_fail_30_times_in_10_minutes() {
        let limit = ConnectLimit::default();
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);

        fail(&limit, "192.0.2.7", 29, start);
        assert!(allows(&limit, "192.0.2.7", after(1)));
        fail(&limit, "192.0.2.7", 1, after(1));
        let wait = limit.admit(Some("192.0.2.7".parse().unwrap()), after(60));
        assert_eq!(wait.err(), Some(Duration::from_secs(540)));
        assert!(allows(&limit, "192.0.2.8", after(60)));
        assert!(!allows(&limit, "192.0.2.7", after(599)));
        assert!(allows(&limit, "192.0.2.7", after(600)));
        assert!(limit.failures().counts.is_empty());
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
        for number in 0..MOST_ADDRESSES as u32 - 2 {
            limit.failed(Some(IpAddr::V4((0x0a00_0000 + number).into())), now);
        }
        assert!(!allows(&limit, "192.0.2.7", now));

        // One more, and the oldest makes room.
        fail(&limit, "198.51.100.1", 1, now);

        assert!(allows(&limit, "192.0.2.7", now));
        assert!(!allows(&limit, "192.0.2.8", now));
        let failures = limit.failures();
        assert_eq!(failures.counts.len(), MOST_ADDRESSES);
        assert_eq!(failures.order.len(), MOST_ADDRESSES);
    }
}
