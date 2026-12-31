//! One piece of a bundle on its way, or two. The second only fills the line if there is room in
//! it: over a short or a full one it brings nothing, and somebody else would feel it. So both are
//! measured, one after the other, and measured again now and then.

use tokio::time::Instant;

/// Two have to be so much faster than one, in per cent.
const FASTER: f64 = 1.25;
/// So many times what was measured, and it is measured anew: the line may be another one.
const HOLDS_FOR: u64 = 64;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    One,
    /// With the bytes a second that one had.
    Two(f64),
    /// What came of it, and for how many bytes more.
    Known(bool, u64),
}

pub struct Lanes {
    phase: Phase,
    /// How many bytes are one measurement.
    size: u64,
    since: Option<Instant>,
    bytes: u64,
}

impl Lanes {
    pub fn new(size: u64) -> Lanes {
        Lanes {
            phase: Phase::One,
            size: size.max(1),
            since: None,
            bytes: 0,
        }
    }

    /// How many to have on their way.
    pub fn count(&self) -> usize {
        match self.phase {
            Phase::One | Phase::Known(false, _) => 1,
            Phase::Two(_) | Phase::Known(true, _) => 2,
        }
    }

    /// A piece goes.
    pub fn goes(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    /// Nothing goes for a while, or not as it would otherwise: what was begun says nothing.
    pub fn broke(&mut self) {
        (self.since, self.bytes) = (None, 0);
    }

    /// So many bytes have come.
    pub fn came(&mut self, bytes: u64, now: Instant) {
        if let Phase::Known(_, left) = &mut self.phase {
            *left = left.saturating_sub(bytes);
            if *left == 0 {
                self.phase = Phase::One;
                self.broke();
            }
            return;
        }
        let Some(since) = self.since else { return };
        self.bytes += bytes;
        if self.bytes < self.size {
            return;
        }
        let rate = self.bytes as f64 / (now - since).as_secs_f64().max(1e-6);
        self.phase = match self.phase {
            Phase::Two(one) => Phase::Known(rate >= one * FASTER, self.size * HOLDS_FOR),
            _ => Phase::Two(rate),
        };
        (self.since, self.bytes) = (Some(now), 0);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// So many bytes a second with one and with two.
    fn after(one: u64, two: u64) -> Lanes {
        let mut lanes = Lanes::new(1000);
        let mut now = Instant::now();
        while !matches!(lanes.phase, Phase::Known(..)) {
            lanes.goes(now);
            let rate = if lanes.count() == 1 { one } else { two };
            now += Duration::from_secs_f64(100.0 / rate as f64);
            lanes.came(100, now);
        }
        lanes
    }

    #[test]
    fn two_go_at_once_only_where_that_is_a_quarter_faster() {
        assert_eq!(after(1000, 1990).count(), 2);
        assert_eq!(after(1000, 1300).count(), 2);
        assert_eq!(after(1000, 1200).count(), 1);
        assert_eq!(after(1000, 900).count(), 1);
    }

    #[test]
    fn it_is_measured_anew_after_a_while_and_not_over_a_break() {
        let mut lanes = after(1000, 2000);
        lanes.came(1000 * HOLDS_FOR, Instant::now());
        assert_eq!(lanes.count(), 1);
        // A minute without a line is not how fast one is.
        let begun = Instant::now();
        lanes.goes(begun);
        lanes.came(999, begun + Duration::from_secs(1));
        lanes.broke();
        lanes.came(999, begun + Duration::from_secs(60));
        assert_eq!(lanes.phase, Phase::One);
    }
}
