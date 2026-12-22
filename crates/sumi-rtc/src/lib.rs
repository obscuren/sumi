//! The CMOS real-time clock's registers as a Unix time, for the `rtc` driver, and what a
//! hardware clock's time is worth as a date, for `clockd` ([`date`], [`Answer`]).
#![no_std]

#[cfg(test)]
extern crate std;

use core::fmt;

use sumi_tz::Rule;

/// The CMOS registers' numbers (the index port 0x70 takes; data is at 0x71).
pub const REG_SECONDS: u8 = 0x00;
pub const REG_MINUTES: u8 = 0x02;
pub const REG_HOURS: u8 = 0x04;
pub const REG_DAY: u8 = 0x07;
pub const REG_MONTH: u8 = 0x08;
pub const REG_YEAR: u8 = 0x09;
pub const REG_STATUS_A: u8 = 0x0A;
pub const REG_STATUS_B: u8 = 0x0B;

/// One reading of the clock, the registers as the chip holds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cmos {
    pub seconds: u8,
    pub minutes: u8,
    /// In 12-hour mode bit 7 is the PM flag.
    pub hours: u8,
    pub day: u8,
    pub month: u8,
    /// The year within its century.
    pub year: u8,
    /// The century register (the FADT names it), in the same encoding as the others; `None`
    /// means 20.
    pub century: Option<u8>,
    /// Status register B: bit 1 set is 24-hour mode, bit 2 set is binary (else BCD).
    pub status_b: u8,
}

/// Status register A: an update is in progress (the time registers are not to be trusted).
const UPDATE_IN_PROGRESS: u8 = 0x80;
/// Status register B: hours are 0 to 23 (else 1 to 12 with a PM flag).
const HOURS_24: u8 = 0x02;
/// Status register B: registers are binary (else BCD).
const BINARY: u8 = 0x04;
/// In 12-hour mode, the hours register's PM flag.
const PM: u8 = 0x80;
/// The most status reads one wait for "no update in progress" makes (an update lasts about
/// 244 µs; a flag that never clears does not hang the driver).
const UIP_READS: u32 = 10_000;
/// The most pairs of readings [`read_stable`] makes.
const TRIES: u32 = 10;

/// A register's value as a number: BCD or binary.
fn number(value: u8, binary: bool) -> Option<u8> {
    if binary {
        return Some(value);
    }
    let (tens, ones) = (value >> 4, value & 0xF);
    if tens > 9 || ones > 9 {
        return None;
    }
    Some(tens * 10 + ones)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Days from 1970-01-01 to the given civil date (proleptic Gregorian; the month is 1 to 12).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    // Howard Hinnant's algorithm: a year that starts in March, 400-year eras of 146 097 days.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The Unix time of `c` (UTC), or `None` if a register holds something no clock shows (a
/// BCD digit above 9, a month 13, February 30th, hour 0 in 12-hour mode, ...). BCD or binary
/// follows status B bit 2, 12-hour mode status B bit 1 with the hours register's PM bit
/// (12 AM is hour 0, 12 PM is hour 12); the century is the century register if given, else 20.
pub fn to_unix(c: &Cmos) -> Option<i64> {
    let binary = c.status_b & BINARY != 0;
    let seconds = number(c.seconds, binary)?;
    let minutes = number(c.minutes, binary)?;
    let day = number(c.day, binary)?;
    let month = number(c.month, binary)?;
    let year = number(c.year, binary)?;
    let century = match c.century {
        Some(v) => number(v, binary)?,
        None => 20,
    };
    let hours = if c.status_b & HOURS_24 != 0 {
        let h = number(c.hours, binary)?;
        if h > 23 {
            return None;
        }
        h
    } else {
        // The PM flag rides on the hours register in either encoding.
        let h = number(c.hours & !PM, binary)?;
        if !(1..=12).contains(&h) {
            return None;
        }
        (h % 12) + if c.hours & PM != 0 { 12 } else { 0 }
    };
    if seconds > 59 || minutes > 59 || !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let year = i64::from(century) * 100 + i64::from(year);
    let length = match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day > length {
        return None;
    }
    let days = days_from_civil(year, i64::from(month), i64::from(day));
    Some(((days * 24 + i64::from(hours)) * 60 + i64::from(minutes)) * 60 + i64::from(seconds))
}

/// Reads the clock twice, waiting for the update-in-progress flag to clear before each read,
/// until two readings in a row are equal; at most 10 tries (each a new reading compared with
/// the one before). `None` if no two agree (a torn read is no time), or if the flag never
/// clears within one wait of 10 000 status reads (the registers are not to be trusted); the
/// driver answers `IO` for either. `read(reg)` reads one CMOS register. The century is never
/// read (`None`): no path gives user space the FADT's century register (ruling H19), so
/// years are 2000 to 2099.
pub fn read_stable(mut read: impl FnMut(u8) -> u8) -> Option<Cmos> {
    let once = |read: &mut dyn FnMut(u8) -> u8| {
        if (0..UIP_READS).all(|_| read(REG_STATUS_A) & UPDATE_IN_PROGRESS != 0) {
            return None;
        }
        Some(Cmos {
            seconds: read(REG_SECONDS),
            minutes: read(REG_MINUTES),
            hours: read(REG_HOURS),
            day: read(REG_DAY),
            month: read(REG_MONTH),
            year: read(REG_YEAR),
            century: None,
            status_b: read(REG_STATUS_B),
        })
    };
    let mut last = once(&mut read)?;
    for _ in 0..TRIES {
        let next = once(&mut read)?;
        if next == last {
            return Some(next);
        }
        last = next;
    }
    None
}

/// The earliest Unix time that is a date: 2026-01-01 00:00:00 UTC, before the system existed. A
/// clock that says less has lost its time (a dead battery, a machine that starts at 1970).
pub const EARLIEST: i64 = 1_767_225_600;

/// The time a hardware clock gave, in nanoseconds since 1970 (UTC), as the kernel's clock takes
/// it. `None` if it is no date: before [`EARLIEST`], or past `i64::MAX` nanoseconds, the most
/// the kernel's clock holds.
pub fn date(unix_seconds: i64) -> Option<u64> {
    if unix_seconds < EARLIEST {
        return None;
    }
    let ns = unix_seconds.checked_mul(1_000_000_000)?;
    u64::try_from(ns).ok()
}

/// What asking the hardware clock came to. Displayed, it is the line `clockd` logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The machine has no clock, or no driver for it.
    NoDevice,
    /// There is a clock, and it gave no time.
    Silent,
    /// The time it gave, in Unix seconds, whether or not that is a date.
    Seconds(i64),
}

impl Answer {
    /// The date for the kernel's clock ([`date`]); `None` if the system has none.
    pub fn date(self) -> Option<u64> {
        match self {
            Answer::Seconds(s) => date(s),
            Answer::NoDevice | Answer::Silent => None,
        }
    }
}

impl fmt::Display for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Answer::Seconds(s) if date(s).is_some() => {
                let c = Rule::UTC.calendar(s);
                write!(
                    f,
                    "the date is {:04}-{:02}-{:02} {:02}:{:02} UTC",
                    c.year, c.month, c.day, c.hour, c.minute
                )
            }
            Answer::Seconds(s) if s < EARLIEST => {
                f.write_str("the clock says a time before 2026: the date is not known")
            }
            Answer::NoDevice => f.write_str("no clock device: the date is not known"),
            // A time past what the kernel's clock holds is no answer either.
            Answer::Silent | Answer::Seconds(_) => {
                f.write_str("the clock does not answer: the date is not known")
            }
        }
    }
}

#[cfg(test)]
mod tests;
