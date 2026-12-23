//! How long to wait before the next attempt. The service lets a credential try
//! 10 times a minute (`web/server/src/routes/limit.rs`), and these waits never
//! lead to more.

use std::time::Duration;

/// Why there is no connection, as far as that decides about the next attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The network, or anything else that may be better in a moment.
    Lost,
    /// The answer was 401: the credential is not good, or a proxy on the way
    /// dropped what makes the request a WebSocket. The two look alike.
    Refused,
    /// The answer was 429, and how long the service said to wait.
    TooMany(Option<Duration>),
    /// Closed with 1001: the service will be back in a moment.
    Stopping,
    /// Closed with 4001: the service does not know this connector's version.
    Outdated,
}

/// The first wait of a series and the longest. Each is twice the one before.
pub type Series = (Duration, Duration);

#[derive(Debug, Clone, Copy)]
pub struct Delays {
    pub lost: Series,
    pub refused: Series,
    pub outdated: Duration,
    /// Every series begins again after a connection that lasted this long.
    pub settled: Duration,
}

impl Default for Delays {
    fn default() -> Delays {
        let seconds = Duration::from_secs;
        Delays {
            lost: (seconds(1), seconds(30)),
            refused: (seconds(30), seconds(5 * 60)),
            outdated: seconds(5 * 60),
            settled: seconds(30),
        }
    }
}

/// What `Retry-After` can ask for. The service's longest is ten minutes.
const LEAST_ASKED: Duration = Duration::from_secs(1);
const MOST_ASKED: Duration = Duration::from_secs(60 * 60);

pub struct Backoff {
    delays: Delays,
    /// The next wait of each series.
    lost: Duration,
    refused: Duration,
    /// Whether the service has stopped since the series began.
    stopped: bool,
}

impl Backoff {
    pub fn new(delays: Delays) -> Backoff {
        Backoff {
            delays,
            lost: delays.lost.0,
            refused: delays.refused.0,
            stopped: false,
        }
    }

    /// How long to wait, before [`jittered`], after an attempt that ended like
    /// this and had been connected for so long.
    pub fn after(&mut self, ended: Ended, connected: Duration) -> Duration {
        if connected >= self.delays.settled {
            *self = Backoff::new(self.delays);
        }
        if ended == Ended::Stopping && !self.stopped {
            // Between two others, and only once, or it could be too often.
            self.stopped = true;
            return self.delays.lost.0;
        }
        match ended {
            Ended::Lost | Ended::Stopping => step(&mut self.lost, self.delays.lost.1),
            Ended::Refused | Ended::TooMany(None) => step(&mut self.refused, self.delays.refused.1),
            Ended::TooMany(Some(asked)) => asked.clamp(LEAST_ASKED, MOST_ASKED),
            Ended::Outdated => self.delays.outdated,
        }
    }
}

fn step(next: &mut Duration, most: Duration) -> Duration {
    let wait = *next;
    *next = (wait * 2).min(most);
    wait
}

/// `wait`, give or take up to half of it, so that systems which lost the
/// service together do not come back together. What the service asked for only
/// gets longer: before that it is sure to refuse again.
pub fn jittered(wait: Duration, ended: Ended) -> Duration {
    // Without random numbers it is just not spread.
    let random = getrandom::u32().unwrap_or(u32::MAX / 2);
    match ended {
        Ended::TooMany(Some(_)) => wait + (spread(wait, random) - wait / 2) / 2,
        _ => spread(wait, random),
    }
}

fn spread(wait: Duration, random: u32) -> Duration {
    wait.mul_f64(0.5 + f64::from(random) / f64::from(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEVER: Duration = Duration::ZERO;

    /// The next `N` waits in seconds, if every attempt ends like this.
    fn waits<const N: usize>(backoff: &mut Backoff, ended: Ended) -> [u64; N] {
        [(); N].map(|()| backoff.after(ended, NEVER).as_secs())
    }

    fn backoff() -> Backoff {
        Backoff::new(Delays::default())
    }

    #[test]
    fn waits_double_up_to_a_limit() {
        let lost = waits(&mut backoff(), Ended::Lost);
        assert_eq!(lost, [1, 2, 4, 8, 16, 30, 30]);
        let refused = waits(&mut backoff(), Ended::Refused);
        assert_eq!(refused, [30, 60, 120, 240, 300, 300]);
        let outdated = waits(&mut backoff(), Ended::Outdated);
        assert_eq!(outdated, [300, 300]);
    }

    #[test]
    fn one_series_does_not_shorten_the_other() {
        let mut backoff = backoff();
        assert_eq!(waits(&mut backoff, Ended::Refused), [30, 60]);
        assert_eq!(waits(&mut backoff, Ended::Lost), [1, 2]);
        assert_eq!(waits(&mut backoff, Ended::Refused), [120]);
    }

    #[test]
    fn the_service_says_how_long_too_many_have_to_wait() {
        let asked = |seconds| Ended::TooMany(Some(Duration::from_secs(seconds)));
        assert_eq!(waits(&mut backoff(), asked(600)), [600, 600]);
        assert_eq!(waits(&mut backoff(), asked(0)), [1]);
        assert_eq!(waits(&mut backoff(), asked(u64::MAX)), [3600]);
        assert_eq!(waits(&mut backoff(), Ended::TooMany(None)), [30, 60]);
    }

    #[test]
    fn a_connection_that_lasted_begins_again() {
        let mut backoff = backoff();
        let _: [u64; 4] = waits(&mut backoff, Ended::Lost);
        let _: [u64; 2] = waits(&mut backoff, Ended::Refused);
        let short = Duration::from_secs(29);
        assert_eq!(backoff.after(Ended::Lost, short).as_secs(), 16);
        let long = Duration::from_secs(30);
        assert_eq!(backoff.after(Ended::Lost, long).as_secs(), 1);
        assert_eq!(waits(&mut backoff, Ended::Refused), [30]);
    }

    #[test]
    fn a_service_that_stops_is_tried_again_at_once_but_not_again_and_again() {
        let mut backoff = backoff();
        assert_eq!(waits(&mut backoff, Ended::Lost), [1, 2, 4, 8]);
        assert_eq!(waits(&mut backoff, Ended::Stopping), [1, 16, 30]);
        let long = Duration::from_secs(30);
        assert_eq!(backoff.after(Ended::Stopping, long).as_secs(), 1);
        assert_eq!(waits(&mut backoff, Ended::Lost), [1, 2]);
    }

    /// The service lets a credential in 10 times a minute, and then makes it
    /// wait. That is for others: not even the shortest waits may lead there,
    /// however the attempts end.
    #[test]
    fn no_minute_has_more_attempts_than_the_service_allows() {
        let settled = Delays::default().settled;
        let ends = [Ended::Lost, Ended::Stopping, Ended::Refused]
            .into_iter()
            .flat_map(|ended| [(ended, NEVER), (ended, settled)]);
        let ends: Vec<_> = ends.collect();
        // Every order of five of these, again and again.
        for order in 0..ends.len().pow(5) {
            let mut backoff = backoff();
            let mut now = Duration::ZERO;
            let mut attempts = Vec::new();
            for attempt in 0..30 {
                attempts.push(now);
                let (ended, connected) = ends[order / ends.len().pow(attempt % 5) % ends.len()];
                now += connected + spread(backoff.after(ended, connected), 0);
            }
            let is_slow = |eleven: &[Duration]| eleven[10] - eleven[0] > Duration::from_secs(60);
            assert!(attempts.windows(11).all(is_slow), "{order}: {attempts:?}");
        }
    }

    #[test]
    fn waits_are_spread_by_half() {
        let wait = Duration::from_secs(10);
        assert_eq!(spread(wait, 0), Duration::from_secs(5));
        assert_eq!(spread(wait, u32::MAX), Duration::from_secs(15));
        let waits: Vec<_> = (0..100).map(|_| jittered(wait, Ended::Lost)).collect();
        assert!(waits.iter().any(|wait| wait.as_secs() < 8));
        assert!(waits.iter().any(|wait| wait.as_secs() >= 12));
    }

    #[test]
    fn nobody_comes_back_before_the_service_said() {
        let wait = Duration::from_secs(10);
        let asked = Ended::TooMany(Some(wait));
        let waits: Vec<_> = (0..100).map(|_| jittered(wait, asked)).collect();
        assert!(waits
            .iter()
            .all(|w| (10.0..=15.0).contains(&w.as_secs_f64())));
        assert!(waits.iter().any(|wait| wait.as_secs() >= 12));
    }
}
