//! FAT timestamps: a local date and time from 1980-01-01 to 2107-12-31, the write time in
//! two-second steps, the creation time in 10 ms steps, the access time a date only.

/// A FAT date and time. FAT stores no time zone: the caller decides which local time it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp {
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    /// Hundredths of a second, 0 to 99.
    centis: u8,
}

/// How faithfully [`Timestamp::from_unix`] kept an instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fidelity {
    /// Exactly (to the 10 ms of a creation time; a write time also drops an odd second).
    Exact,
    /// Rounded down to 10 ms.
    Rounded,
    /// Outside 1980 to 2107: replaced by the nearest end of that range.
    Clamped,
}

/// The times a new entry gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileTimes {
    pub created: Timestamp,
    /// Written in two-second steps (an odd second is rounded down).
    pub modified: Timestamp,
    /// Written as a date only.
    pub accessed: Timestamp,
}

impl FileTimes {
    /// All three times the same.
    pub fn all(t: Timestamp) -> Self {
        FileTimes {
            created: t,
            modified: t,
            accessed: t,
        }
    }
}

const DAYS_1970_TO_1980: i64 = 3652;

fn leap(y: u16) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

fn days_in_month(y: u16, m: u8) -> u8 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}

impl Timestamp {
    /// 1980-01-01 00:00:00, the first time FAT can hold.
    pub const MIN: Timestamp = Timestamp {
        year: 1980,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        centis: 0,
    };

    /// 2107-12-31 23:59:59.99, the last time FAT can hold (a write time keeps 23:59:58).
    pub const MAX: Timestamp = Timestamp {
        year: 2107,
        month: 12,
        day: 31,
        hour: 23,
        minute: 59,
        second: 59,
        centis: 99,
    };

    /// A time, or `None` when a field is out of range or the date does not exist.
    pub fn new(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Self> {
        let t = Timestamp {
            year,
            month,
            day,
            hour,
            minute,
            second,
            centis: 0,
        };
        t.valid().then_some(t)
    }

    /// The same time with `centis` hundredths of a second (0 to 99).
    pub fn with_centis(self, centis: u8) -> Option<Self> {
        (centis < 100).then_some(Timestamp { centis, ..self })
    }

    fn valid(&self) -> bool {
        (1980..=2107).contains(&self.year)
            && (1..=12).contains(&self.month)
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
            && self.hour < 24
            && self.minute < 60
            && self.second < 60
            && self.centis < 100
    }

    pub fn year(&self) -> u16 {
        self.year
    }
    pub fn month(&self) -> u8 {
        self.month
    }
    pub fn day(&self) -> u8 {
        self.day
    }
    pub fn hour(&self) -> u8 {
        self.hour
    }
    pub fn minute(&self) -> u8 {
        self.minute
    }
    pub fn second(&self) -> u8 {
        self.second
    }
    pub fn centis(&self) -> u8 {
        self.centis
    }

    /// The time `secs` seconds and `nanos` nanoseconds after 1970-01-01 00:00:00, read as a
    /// time in whatever zone the caller already applied (add the zone's offset to `secs` for a
    /// local time).
    pub fn from_unix(secs: i64, nanos: u32) -> (Self, Fidelity) {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        if days < DAYS_1970_TO_1980 {
            return (Self::MIN, Fidelity::Clamped);
        }
        let (y, m, d) = civil(days);
        if y > 2107 {
            return (Self::MAX, Fidelity::Clamped);
        }
        let nanos = nanos.min(999_999_999);
        let t = Timestamp {
            year: y as u16,
            month: m,
            day: d,
            hour: (rem / 3600) as u8,
            minute: (rem / 60 % 60) as u8,
            second: (rem % 60) as u8,
            centis: (nanos / 10_000_000) as u8,
        };
        let fidelity = if nanos.is_multiple_of(10_000_000) {
            Fidelity::Exact
        } else {
            Fidelity::Rounded
        };
        (t, fidelity)
    }

    /// Seconds since 1970-01-01 00:00:00 (whole seconds).
    pub fn to_unix(&self) -> i64 {
        days_from_civil(i64::from(self.year), self.month, self.day) * 86_400
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second)
    }

    pub(crate) fn fat_date(&self) -> u16 {
        ((self.year - 1980) << 9) | (u16::from(self.month) << 5) | u16::from(self.day)
    }

    pub(crate) fn fat_time(&self) -> u16 {
        (u16::from(self.hour) << 11) | (u16::from(self.minute) << 5) | u16::from(self.second / 2)
    }

    /// The creation time's extra field (`DIR_CrtTimeTenth`): 10 ms units, 0 to 199.
    pub(crate) fn fat_tenth(&self) -> u8 {
        (self.second % 2) * 100 + self.centis
    }

    /// The time a date, time and 10 ms field hold, or `None` when it is not a valid time.
    pub fn from_fat(date: u16, time: u16, tenth: u8) -> Option<Self> {
        let extra = if tenth < 200 { tenth } else { 0 };
        let t = Timestamp {
            year: 1980 + (date >> 9),
            month: ((date >> 5) & 0xF) as u8,
            day: (date & 0x1F) as u8,
            hour: (time >> 11) as u8,
            minute: ((time >> 5) & 0x3F) as u8,
            second: ((time & 0x1F) * 2) as u8 + extra / 100,
            centis: extra % 100,
        };
        t.valid().then_some(t)
    }
}

/// Year, month and day of a day count from 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn civil(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// The day count from 1970-01-01 of a date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: u8, d: u8) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_round_trips_inside_the_range() {
        for secs in [
            315_532_800i64,
            951_782_400,
            1_766_102_400,
            4_354_819_199,
            4_107_542_399,
        ] {
            let (t, f) = Timestamp::from_unix(secs, 0);
            assert_eq!(f, Fidelity::Exact);
            assert_eq!(t.to_unix(), secs, "{t:?}");
        }
    }

    #[test]
    fn known_dates() {
        // 2000-02-29 12:34:56 UTC.
        let (t, _) = Timestamp::from_unix(951_827_696, 0);
        assert_eq!(Timestamp::new(2000, 2, 29, 12, 34, 56), Some(t));
        assert_eq!(Timestamp::new(1900, 1, 1, 0, 0, 0), None);
        assert_eq!(Timestamp::new(2100, 2, 29, 0, 0, 0), None);
        assert_eq!(
            Timestamp::new(2104, 2, 29, 0, 0, 0).map(|t| t.day()),
            Some(29)
        );
    }

    #[test]
    fn clamps_and_rounds() {
        assert_eq!(
            Timestamp::from_unix(0, 0),
            (Timestamp::MIN, Fidelity::Clamped)
        );
        assert_eq!(
            Timestamp::from_unix(315_532_799, 0),
            (Timestamp::MIN, Fidelity::Clamped)
        );
        assert_eq!(
            Timestamp::from_unix(4_354_819_200, 0),
            (Timestamp::MAX, Fidelity::Clamped)
        );
        let (t, f) = Timestamp::from_unix(315_532_801, 15_000_001);
        assert_eq!(f, Fidelity::Rounded);
        assert_eq!((t.second(), t.centis()), (1, 1));
    }

    #[test]
    fn fat_fields_round_trip() {
        let t = Timestamp::new(2026, 12, 19, 23, 59, 59)
            .and_then(|t| t.with_centis(42))
            .unwrap();
        assert_eq!(t.fat_tenth(), 142);
        let back = Timestamp::from_fat(t.fat_date(), t.fat_time(), t.fat_tenth()).unwrap();
        assert_eq!(back, t);
        // Without the 10 ms field a write time drops the odd second.
        let w = Timestamp::from_fat(t.fat_date(), t.fat_time(), 0).unwrap();
        assert_eq!((w.second(), w.centis()), (58, 0));
        assert_eq!(Timestamp::from_fat(0, 0, 0), None);
    }
}
