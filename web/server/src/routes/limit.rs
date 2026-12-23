//! How many sign-ins the service takes on. Anybody can start one, and each
//! costs work here and at the provider. The limit is for everybody together:
//! one for each address is the reverse proxy's part, which knows the addresses.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use tokio::sync::{Semaphore, SemaphorePermit};

use super::sign_in;

/// A token bucket, and a number of places for the requests in progress.
pub struct SignInLimit {
    per_second: f64,
    burst: f64,
    bucket: Mutex<Bucket>,
    places: Semaphore,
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
        SignInLimit {
            per_second: per_second.into(),
            burst: burst.into(),
            bucket: Mutex::new(Bucket {
                tokens: burst.into(),
                filled_at: Instant::now(),
            }),
            places: Semaphore::new(in_progress),
        }
    }

    /// A place for a request that arrives at `now`, which it has until this is
    /// dropped. `None` if there is no room.
    fn admit(&self, now: Instant) -> Option<SemaphorePermit<'_>> {
        let place = self.places.try_acquire().ok()?;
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
}
