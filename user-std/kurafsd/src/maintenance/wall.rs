//! Validated wall time for durable evidence: the scrub schedule's samples and the file
//! service's reads, which date a completed verification (6I-4). The raw clock may be unset
//! (it then counts from 1970 or from boot) or step backward; neither may date evidence.
//!
//! A process keeps one mark. The scheduler seeds it from the pool's durable scrub times
//! ([`Maintenance::new`](super::dispatch::Maintenance::new)) and the server's read paths share it
//! ([`Maintenance::wall`](super::dispatch::Maintenance::wall)), so a time either side accepted is a
//! floor for both, and a clock that restarts at a valid but earlier time dates nothing.
// Only the guest server and the tests take samples.
#![cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
use std::{cell::Cell, rc::Rc};

/// The earliest valid wall time: 2000-01-01 UTC, as for snapshot scheduling.
pub(crate) const FIRST: u64 = 946_684_800 * 1_000_000_000;

/// `wall` if it can be a real time: from [`FIRST`], below the saturated maximum.
pub(crate) fn valid(wall: Option<u64>) -> Option<u64> {
    wall.filter(|&t| (FIRST..u64::MAX).contains(&t))
}

/// A high-water mark over wall clock samples. It never runs backward: a sample below the
/// highest accepted one, or not [`valid`], is refused and leaves the mark where it was.
/// A clone is the same mark, not a copy of it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Wall {
    high: Rc<Cell<u64>>,
}

impl Wall {
    /// A new mark that already accepted `high` (a durable time from an earlier session).
    pub(crate) fn from(high: u64) -> Self {
        Self {
            high: Rc::new(Cell::new(high)),
        }
    }

    pub(crate) fn sample(&mut self, wall: Option<u64>) -> Option<u64> {
        let t = valid(wall).filter(|&t| t >= self.high.get())?;
        self.high.set(t);
        Some(t)
    }

    /// The time to date evidence with: zero, which the engine records as an invalid clock,
    /// when the sample is refused.
    pub(crate) fn stamp(&mut self, wall: u64) -> u64 {
        self.sample(Some(wall)).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_800_000_000_000_000_000;

    #[test]
    fn refuses_an_unset_clock_and_never_runs_backward() {
        let mut wall = Wall::default();
        for raw in [0, 17_000_000_000, FIRST - 1, u64::MAX] {
            assert_eq!(wall.stamp(raw), 0, "{raw}");
        }
        assert_eq!(wall.stamp(FIRST), FIRST);
        assert_eq!(wall.stamp(T), T);
        // A step backward is refused until the clock passes the mark again.
        assert_eq!(wall.stamp(T - 1), 0);
        assert_eq!(wall.stamp(FIRST), 0);
        assert_eq!(wall.stamp(T), T);
        assert_eq!(wall.stamp(T + 1), T + 1);
        // Refusals leave the mark alone.
        assert_eq!(wall.stamp(u64::MAX), 0);
        assert_eq!(wall.stamp(T + 1), T + 1);
        let mut resumed = Wall::from(T);
        assert_eq!(resumed.stamp(T - 1), 0);
        assert_eq!(resumed.sample(Some(T)), Some(T));
        assert_eq!(resumed.sample(None), None);
    }

    #[test]
    fn a_clone_is_the_same_mark() {
        let mut one = Wall::from(T);
        let mut other = one.clone();
        assert_eq!(other.stamp(T - 1), 0, "the seed binds every holder");
        assert_eq!(one.stamp(T + 5), T + 5);
        assert_eq!(
            other.stamp(T + 4),
            0,
            "a sample one accepted is a floor for the other"
        );
        assert_eq!(other.stamp(T + 6), T + 6);
        assert_eq!(one.sample(Some(T + 5)), None);
    }
}
