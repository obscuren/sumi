//! `Instant`: the kernel's monotonic clock (`clock_get`, nanoseconds since boot). `SystemTime`
//! is the kernel's wall clock (`wall_clock_get`; phase 12 part A), asked at every
//! `SystemTime::now()`: it needs no handle and nothing in the process's view, never waits, and a
//! program that runs for long follows a clock that is set or changed meanwhile, forward or back.
//! `SystemTime::now()` cannot fail, so while the clock is not set yet, or when the system has no
//! date, it gives `UNIX_EPOCH` plus the monotonic clock, quietly. That answer is not kept: the
//! next call asks again.

use crate::time::Duration;

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Instant(Duration);

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct SystemTime(Duration);

pub const UNIX_EPOCH: SystemTime = SystemTime(Duration::from_secs(0));

/// The monotonic clock, as a duration since boot.
fn since_boot() -> Duration {
    Duration::from_nanos(sumi_sys::clock_get())
}

impl Instant {
    pub fn now() -> Instant {
        Instant(since_boot())
    }

    pub fn checked_sub_instant(&self, other: &Instant) -> Option<Duration> {
        self.0.checked_sub(other.0)
    }

    pub fn checked_add_duration(&self, other: &Duration) -> Option<Instant> {
        Some(Instant(self.0.checked_add(*other)?))
    }

    pub fn checked_sub_duration(&self, other: &Duration) -> Option<Instant> {
        Some(Instant(self.0.checked_sub(*other)?))
    }
}

impl SystemTime {
    pub const MAX: SystemTime = SystemTime(Duration::MAX);

    pub const MIN: SystemTime = SystemTime(Duration::ZERO);

    pub fn now() -> SystemTime {
        match sumi_sys::wall_clock_get() {
            Ok(Some(ns)) => SystemTime(Duration::from_nanos(ns)),
            // No date, or nobody has said yet.
            Ok(None) | Err(_) => SystemTime(since_boot()),
        }
    }

    pub fn sub_time(&self, other: &SystemTime) -> Result<Duration, Duration> {
        self.0.checked_sub(other.0).ok_or_else(|| other.0 - self.0)
    }

    pub fn checked_add_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime(self.0.checked_add(*other)?))
    }

    pub fn checked_sub_duration(&self, other: &Duration) -> Option<SystemTime> {
        Some(SystemTime(self.0.checked_sub(*other)?))
    }
}
