//! `Instant`: the kernel's monotonic clock (`clock_get`, nanoseconds since boot). `SystemTime`
//! is the wall clock: the first `SystemTime::now()` of a process reads the CMOS clock from
//! `/dev/rtc0` (`GetTime`, plan 7c Task 1), once, under a [`OnceLock`], and every later one
//! is that reading plus the monotonic time that has passed since. The read (the open and the
//! request together) has a deadline of one second on the monotonic clock (ruling H20: a
//! clock read must not block a program); a process without a namespace or without
//! `/dev/rtc0` in its view, a driver that is gone or slow, or an answer that is no time,
//! gives `UNIX_EPOCH` plus the monotonic clock, quietly, and that answer is kept too: such a
//! process keeps 1970 times until it restarts. Its arithmetic is right either way.

use sumi_proto::HEADER_LEN;
use sumi_proto::rtc::{GetTime, Time};

use crate::sync::OnceLock;
use crate::sys::pal::ns;
use crate::time::Duration;

/// Where the wall clock is served.
const RTC_PATH: &str = "/dev/rtc0";
/// How long the first `SystemTime::now()` may spend reading it: the open and the request.
const RTC_READ_NS: u64 = 1_000_000_000;

/// The wall-clock time at boot (the Unix time the CMOS gave less the monotonic time at that
/// reading), or zero if the clock could not be read; set by the first `SystemTime::now()`.
static WALL_AT_BOOT: OnceLock<Duration> = OnceLock::new();

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Instant(Duration);

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct SystemTime(Duration);

pub const UNIX_EPOCH: SystemTime = SystemTime(Duration::from_secs(0));

/// The monotonic clock, as a duration since boot.
fn since_boot() -> Duration {
    Duration::from_nanos(sumi_sys::clock_get())
}

/// The wall-clock time at boot, from `/dev/rtc0` ([`RTC_READ_NS`] for all of it); `None` on
/// any failure.
fn read_rtc() -> Option<Duration> {
    let deadline = sumi_sys::deadline_after(RTC_READ_NS);
    let (conn, _) = ns::open_until(RTC_PATH, 0, deadline).ok()?;
    let mut request = [0u8; HEADER_LEN];
    let n = GetTime.encode(&mut request).ok()?;
    let mut reply = [0u8; 64];
    let len = ns::call_until(conn.sys(), &mut request[..n], &mut reply, deadline).ok()?;
    let Time {
        unix_seconds,
        nanos,
    } = Time::decode(&reply[..len]).ok()?;
    let now = Duration::new(u64::try_from(unix_seconds).ok()?, nanos);
    // The reading is "now": before boot is no time.
    now.checked_sub(since_boot())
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
        let at_boot = *WALL_AT_BOOT.get_or_init(|| read_rtc().unwrap_or(Duration::ZERO));
        SystemTime(at_boot.saturating_add(since_boot()))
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
