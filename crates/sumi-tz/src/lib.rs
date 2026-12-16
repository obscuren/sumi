//! The time zone (phase 7.6 Task 3; spec §5.3): a POSIX `TZ` rule string, parsed and applied
//! with no allocation and no system calls.
//!
//! ```text
//! std offset [dst [offset] [,start[/time],end[/time]]]
//! ```
//!
//! `std` and `dst` are names of 3 to 6 bytes (musl's `TZNAME_MAX`): letters, or anything of `[A-Za-z0-9+-]` between
//! `<` and `>`. An offset is `[+-]hh[:mm[:ss]]` and, as POSIX has it, is what is *added to the
//! local time to get UTC*: `CET-1` is one hour east of UTC. The summer offset defaults to one
//! hour past the standard one. A change is `Mm.w.d` (day `d` of week `w` of month `m`, week 5
//! the last), `Jn` (day 1 to 365, February 29 never counted) or `n` (day 0 to 365, February 29
//! counted), each with an optional `/time` (`[+-]hh[:mm[:ss]]`, from −167 to 167 hours as RFC
//! 8536 allows; 2 hours by default); without changes the United States' `M3.2.0,M11.1.0` are
//! used, as the C library does. `UTC` alone is `UTC0`; any other name without an offset
//! (`CET`) is refused, as is a name that is a path (`Europe/Amsterdam`).
//!
//! [`Rule::parse`] never panics on any text; [`Rule::local`] never panics on any instant.
//! The result is checked against the Mac's C library (`tests/libc.rs`).

#![no_std]

use core::fmt;

#[cfg(test)]
extern crate std;

/// The shortest and the longest name of a zone, in bytes.
pub const NAME_MIN: usize = 3;
/// musl's `TZNAME_MAX`: its `getname` cuts a longer name to this, so a longer one would show
/// whole in the tools and cut in a C program's `%Z`.
pub const NAME_MAX: usize = 6;
/// The most hours a change's time may be away from midnight (RFC 8536).
pub const TIME_HOURS_MAX: u32 = 167;
/// The most hours an offset may have.
pub const OFFSET_HOURS_MAX: u32 = 24;
/// A change's time when none is given: 02:00:00.
const DEFAULT_TIME: i32 = 2 * 3600;

/// Why a text is no rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseError(&'static str);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl core::error::Error for ParseError {}

/// A zone's name: 3 to 6 bytes of `[A-Za-z0-9+-]`, zero-padded so that equal names are equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Name {
    len: u8,
    bytes: [u8; NAME_MAX],
}

impl Name {
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }

    /// Whether it is written without `<…>`: letters only.
    fn plain(&self) -> bool {
        self.bytes[..usize::from(self.len)]
            .iter()
            .all(u8::is_ascii_alphabetic)
    }

    const fn constant(text: &str) -> Name {
        let src = text.as_bytes();
        let mut bytes = [0; NAME_MAX];
        let mut i = 0;
        while i < src.len() {
            bytes[i] = src[i];
            i += 1;
        }
        Name {
            len: src.len() as u8,
            bytes,
        }
    }
}

/// The day of a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Day {
    /// `Mm.w.d`: month 1–12, week 1–5, weekday 0 (Sunday) – 6.
    Month { month: u8, week: u8, weekday: u8 },
    /// `Jn`: 1–365, February 29 not counted.
    Julian1(u16),
    /// `n`: 0–365, February 29 counted.
    Julian0(u16),
}

/// One change: its day, and the seconds past that day's midnight (−167 h … 167 h) in the
/// wall time then in force.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    day: Day,
    time: i32,
}

/// The summer half of a rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Summer {
    name: Name,
    /// Seconds east of UTC.
    offset: i32,
    /// When summer time starts, in standard time.
    start: Change,
    /// When it ends, in summer time.
    end: Change,
}

/// A parsed `TZ` rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    std_name: Name,
    /// Seconds east of UTC.
    std_offset: i32,
    summer: Option<Summer>,
}

/// What a rule says of one instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local<'a> {
    /// Seconds east of UTC.
    pub offset_seconds: i32,
    /// The zone's name at that instant (`CET`, `CEST`).
    pub abbreviation: &'a str,
    /// Whether summer time is in force.
    pub summer: bool,
}

/// Civil time after application of the rule, including any summer offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Calendar {
    pub year: i64,
    pub month: u8,
    pub day: u8,
    /// Sunday is zero.
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}
impl Rule {
    pub fn calendar(&self, utc_seconds: i64) -> Calendar {
        let local = utc_seconds.saturating_add(i64::from(self.local(utc_seconds).offset_seconds));
        let days = local.div_euclid(86400);
        let (year, month, day) = civil_from_days(days);
        let t = local.rem_euclid(86400);
        Calendar {
            year,
            month: month as u8,
            day: day as u8,
            weekday: (days + 4).rem_euclid(7) as u8,
            hour: (t / 3600) as u8,
            minute: (t / 60 % 60) as u8,
            second: (t % 60) as u8,
        }
    }
}
#[test]
fn calendar_handles_epoch_crossing_and_leap_days() {
    let t = Rule::parse("EST5").unwrap().calendar(0);
    assert_eq!(
        (t.year, t.month, t.day, t.weekday, t.hour, t.minute),
        (1969, 12, 31, 3, 19, 0)
    );
    let t = Rule::UTC.calendar(951782400);
    assert_eq!((t.year, t.month, t.day, t.weekday), (2000, 2, 29, 2));
    for n in [i64::MIN, i64::MAX] {
        assert!((1..=12).contains(&Rule::UTC.calendar(n).month));
    }
}

impl Rule {
    /// `UTC0`: no offset, no summer time.
    pub const UTC: Rule = Rule {
        std_name: Name::constant("UTC"),
        std_offset: 0,
        summer: None,
    };

    /// The rule in `text`.
    ///
    /// # Errors
    ///
    /// A [`ParseError`] saying what is wrong, for any text that is not a rule of the form in
    /// the module docs (the text is untrusted: nothing panics).
    pub fn parse(text: &str) -> Result<Rule, ParseError> {
        if text == "UTC" {
            return Ok(Rule::UTC);
        }
        let mut p = Parser {
            s: text.as_bytes(),
            i: 0,
        };
        let std_name = p.name()?;
        // POSIX's offsets are west-positive: the sign flips to east.
        let std_offset = -p.hms(OFFSET_HOURS_MAX, true)?;
        if p.done() {
            return Ok(Rule {
                std_name,
                std_offset,
                summer: None,
            });
        }
        let name = p.name()?;
        let offset = match p.peek() {
            Some(b'0'..=b'9' | b'+' | b'-') => -p.hms(OFFSET_HOURS_MAX, true)?,
            _ => std_offset + 3600,
        };
        let (start, end) = if p.eat(b',') {
            let start = p.change()?;
            if !p.eat(b',') {
                return Err(ParseError("the end of summer time is missing"));
            }
            (start, p.change()?)
        } else {
            let day = |month, week| Change {
                day: Day::Month {
                    month,
                    week,
                    weekday: 0,
                },
                time: DEFAULT_TIME,
            };
            (day(3, 2), day(11, 1))
        };
        if !p.done() {
            return Err(ParseError("something follows the rule"));
        }
        Ok(Rule {
            std_name,
            std_offset,
            summer: Some(Summer {
                name,
                offset,
                start,
                end,
            }),
        })
    }

    /// The standard zone's name (`CET`).
    #[must_use]
    pub fn standard_name(&self) -> &str {
        self.std_name.as_str()
    }

    /// The standard zone's offset, seconds east of UTC.
    #[must_use]
    pub fn standard_offset(&self) -> i32 {
        self.std_offset
    }

    /// The offset, name and summer flag at `utc_seconds` since 1970.
    #[must_use]
    pub fn local(&self, utc_seconds: i64) -> Local<'_> {
        let standard = Local {
            offset_seconds: self.std_offset,
            abbreviation: self.std_name.as_str(),
            summer: false,
        };
        let Some(summer) = &self.summer else {
            return standard;
        };
        let year = civil_from_days(utc_seconds.div_euclid(86_400)).0;
        // The latest change at or before `utc_seconds`, in this year, the one before and the
        // one after (a time of up to 167 hours moves a change across New Year).
        let mut latest: Option<(i64, bool)> = None;
        for y in year.saturating_sub(1)..=year.saturating_add(1) {
            let start = instant(y, &summer.start, self.std_offset);
            let end = instant(y, &summer.end, summer.offset);
            for (at, is_start) in [(start, true), (end, false)] {
                if at <= utc_seconds && latest.is_none_or(|(best, _)| at >= best) {
                    latest = Some((at, is_start));
                }
            }
        }
        match latest {
            Some((_, true)) => Local {
                offset_seconds: summer.offset,
                abbreviation: summer.name.as_str(),
                summer: true,
            },
            _ => standard,
        }
    }

    /// Every instant (UTC seconds) at which the rule changes in `year`, in order: none without
    /// summer time. For tests that compare the rule with another implementation.
    #[must_use]
    pub fn changes_in(&self, year: i64) -> [Option<i64>; 2] {
        let Some(summer) = &self.summer else {
            return [None, None];
        };
        let a = instant(year, &summer.start, self.std_offset);
        let b = instant(year, &summer.end, summer.offset);
        if a <= b {
            [Some(a), Some(b)]
        } else {
            [Some(b), Some(a)]
        }
    }
}

impl Default for Rule {
    fn default() -> Rule {
        Rule::UTC
    }
}

/// Writes `seconds` as `[-]h[:mm[:ss]]`.
fn write_hms(f: &mut fmt::Formatter<'_>, seconds: i32) -> fmt::Result {
    let sign = if seconds < 0 { "-" } else { "" };
    let s = seconds.unsigned_abs();
    let (h, m, sec) = (s / 3600, s % 3600 / 60, s % 60);
    write!(f, "{sign}{h}")?;
    if m != 0 || sec != 0 {
        write!(f, ":{m:02}")?;
    }
    if sec != 0 {
        write!(f, ":{sec:02}")?;
    }
    Ok(())
}

fn write_name(f: &mut fmt::Formatter<'_>, name: &Name) -> fmt::Result {
    if name.plain() {
        f.write_str(name.as_str())
    } else {
        write!(f, "<{}>", name.as_str())
    }
}

fn write_change(f: &mut fmt::Formatter<'_>, change: &Change) -> fmt::Result {
    match change.day {
        Day::Month {
            month,
            week,
            weekday,
        } => write!(f, "M{month}.{week}.{weekday}")?,
        Day::Julian1(n) => write!(f, "J{n}")?,
        Day::Julian0(n) => write!(f, "{n}")?,
    }
    if change.time != DEFAULT_TIME {
        f.write_str("/")?;
        write_hms(f, change.time)?;
    }
    Ok(())
}

/// The canonical rule: the one [`Rule::parse`] reads back as an equal rule.
impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_name(f, &self.std_name)?;
        write_hms(f, -self.std_offset)?;
        if let Some(summer) = &self.summer {
            write_name(f, &summer.name)?;
            // One hour past the standard offset is what a missing one means.
            if summer.offset != self.std_offset + 3600 {
                write_hms(f, -summer.offset)?;
            }
            f.write_str(",")?;
            write_change(f, &summer.start)?;
            f.write_str(",")?;
            write_change(f, &summer.end)?;
        }
        Ok(())
    }
}

/// The text of a rule, byte by byte.
struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn done(&self) -> bool {
        self.i >= self.s.len()
    }

    fn eat(&mut self, b: u8) -> bool {
        let yes = self.peek() == Some(b);
        if yes {
            self.i += 1;
        }
        yes
    }

    /// A name: letters, or `<…>`; 3 to 6 bytes.
    fn name(&mut self) -> Result<Name, ParseError> {
        let start;
        let end;
        if self.eat(b'<') {
            start = self.i;
            while self
                .peek()
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-')
            {
                self.i += 1;
            }
            end = self.i;
            if !self.eat(b'>') {
                return Err(ParseError("a name in `<` is closed by `>`"));
            }
        } else {
            start = self.i;
            while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
                self.i += 1;
            }
            end = self.i;
        }
        let len = end - start;
        if !(NAME_MIN..=NAME_MAX).contains(&len) {
            return Err(ParseError("a zone name is 3 to 6 characters"));
        }
        let mut bytes = [0; NAME_MAX];
        bytes[..len].copy_from_slice(&self.s[start..end]);
        Ok(Name {
            len: len as u8,
            bytes,
        })
    }

    /// Up to `digits` digits as a number.
    fn number(&mut self, digits: usize) -> Option<u32> {
        let start = self.i;
        let mut n = 0u32;
        while self.i - start < digits && self.peek().is_some_and(|b| b.is_ascii_digit()) {
            n = n * 10 + u32::from(self.s[self.i] - b'0');
            self.i += 1;
        }
        (self.i > start).then_some(n)
    }

    /// `[+-]hh[:mm[:ss]]` in seconds (negative for `-`), the hours at most `hours_max`. A
    /// sign is allowed only if `signed`.
    fn hms(&mut self, hours_max: u32, signed: bool) -> Result<i32, ParseError> {
        let bad = ParseError("a time is [+-]hh[:mm[:ss]]");
        let sign = match self.peek() {
            Some(b'-') if signed => {
                self.i += 1;
                -1
            }
            Some(b'+') if signed => {
                self.i += 1;
                1
            }
            _ => 1,
        };
        let hours = self.number(3).ok_or(bad)?;
        if hours > hours_max {
            return Err(ParseError("an hour is out of range"));
        }
        let mut total = hours * 3600;
        if self.eat(b':') {
            let minutes = self.number(2).ok_or(bad)?;
            if minutes > 59 {
                return Err(bad);
            }
            total += minutes * 60;
            if self.eat(b':') {
                let seconds = self.number(2).ok_or(bad)?;
                if seconds > 59 {
                    return Err(bad);
                }
                total += seconds;
            }
        }
        // At most 167:59:59: fits an i32.
        Ok(sign * total as i32)
    }

    /// `Mm.w.d`, `Jn` or `n`, then `/time`.
    fn change(&mut self) -> Result<Change, ParseError> {
        let bad = ParseError("a change is Mm.w.d, Jn or n");
        let day = if self.eat(b'M') {
            let month = self.number(2).ok_or(bad)?;
            if !self.eat(b'.') {
                return Err(bad);
            }
            let week = self.number(1).ok_or(bad)?;
            if !self.eat(b'.') {
                return Err(bad);
            }
            let weekday = self.number(1).ok_or(bad)?;
            if !(1..=12).contains(&month) || !(1..=5).contains(&week) || weekday > 6 {
                return Err(bad);
            }
            Day::Month {
                month: month as u8,
                week: week as u8,
                weekday: weekday as u8,
            }
        } else if self.eat(b'J') {
            let n = self.number(3).ok_or(bad)?;
            if !(1..=365).contains(&n) {
                return Err(bad);
            }
            Day::Julian1(n as u16)
        } else {
            let n = self.number(3).ok_or(bad)?;
            if n > 365 {
                return Err(bad);
            }
            Day::Julian0(n as u16)
        };
        let time = if self.eat(b'/') {
            self.hms(TIME_HOURS_MAX, true)?
        } else {
            DEFAULT_TIME
        };
        Ok(Change { day, time })
    }
}

/// Whether `year` has a February 29.
fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Days since 1970-01-01 of a date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01: year, month, day (`civil_from_days`).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The day of `year` a change falls on, as days since 1970-01-01.
fn day_of(year: i64, day: &Day) -> i64 {
    // Clamped: nothing near the limits of an i64 year is a real date, but nothing panics.
    let year = year.clamp(-1_000_000_000_000, 1_000_000_000_000);
    match *day {
        Day::Month {
            month,
            week,
            weekday,
        } => {
            let month = i64::from(month);
            let first = days_from_civil(year, month, 1);
            // 1970-01-01 was a Thursday (4).
            let first_weekday = (first + 4).rem_euclid(7);
            let mut dom =
                1 + (i64::from(weekday) - first_weekday).rem_euclid(7) + 7 * (i64::from(week) - 1);
            while dom > days_in_month(year, month) {
                dom -= 7;
            }
            first + dom - 1
        }
        Day::Julian1(n) => {
            let n = i64::from(n);
            let leap_gap = i64::from(is_leap(year) && n >= 60);
            days_from_civil(year, 1, 1) + n - 1 + leap_gap
        }
        Day::Julian0(n) => days_from_civil(year, 1, 1) + i64::from(n),
    }
}

/// The UTC second of `change` in `year`, its time read in the wall time `offset` seconds east
/// of UTC.
fn instant(year: i64, change: &Change, offset: i32) -> i64 {
    day_of(year, &change.day)
        .saturating_mul(86_400)
        .saturating_add(i64::from(change.time))
        .saturating_sub(i64::from(offset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    /// Unix seconds of a UTC date and time.
    fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
        days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s
    }

    /// Every form of the spec's §5.3, and `UTC` alone (pre-flight A18).
    pub(crate) const FORMS: &[&str] = &[
        "UTC0",
        "UTC",
        "CET-1",
        "CET-1CEST",
        "CET-1CEST,M3.5.0,M10.5.0/3",
        "EST5EDT,M3.2.0,M11.1.0",
        "EST5EDT",
        "<+0545>-5:45",
        "IST-5:30",
        "<+0630>-6:30",
        "AEST-10AEDT,M10.1.0,M4.1.0/3",
        "NZST-12NZDT,M9.5.0,M4.1.0/3",
        "<-03>3<-02>,M3.5.0/-2,M10.5.0/-1",
        "CET-1CEST,J60/2,J300/3",
        "CET-1CEST,59,299/2:30:15",
        "XXX-1YYY,M3.1.0/-167,M10.1.0/167",
        "<+05>-5",
        "PST8PDT,M3.2.0,M11.1.0",
        "CET-1CEST-2,M3.5.0,M10.5.0/3",
        "LHST-10:30LHDT-11,M10.1.0,M4.1.0",
        "<+1245>-12:45<+1345>-13:45,M9.5.0/2:45,M4.1.0/3:45",
        "ABC-1DEF,0/0,365/24",
    ];

    #[test]
    fn parses_every_form() {
        for text in FORMS {
            assert!(Rule::parse(text).is_ok(), "{text}: {:?}", Rule::parse(text));
        }
        // `UTC` alone is `UTC0` (A18); `CET` alone is refused.
        assert_eq!(Rule::parse("UTC"), Ok(Rule::UTC));
        assert_eq!(Rule::parse("UTC0"), Ok(Rule::UTC));
        assert!(Rule::parse("CET").is_err());
        let rule = Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        assert_eq!(rule.local(0).abbreviation, "CET");
        assert_eq!(rule.local(0).offset_seconds, 3600);
        // The summer offset defaults to an hour more; the changes to the United States'.
        let us = Rule::parse("EST5EDT").unwrap();
        assert_eq!(us, Rule::parse("EST5EDT,M3.2.0,M11.1.0").unwrap());
        assert_eq!(
            us.local(utc(2026, 7, 1, 12, 0, 0)).offset_seconds,
            -4 * 3600
        );
        assert_eq!(
            us.local(utc(2026, 1, 1, 12, 0, 0)).offset_seconds,
            -5 * 3600
        );
    }

    #[test]
    fn refuses_garbage() {
        for text in [
            "Europe/Amsterdam",
            "CET",
            "CET-1CEST,M13.1.0",
            "CET-1CEST,M3.5.0",
            "CET-1CEST,M3.5.0,M10.5.0,",
            "CET-1CEST,M3.5.0,M10.5.0 x",
            "/x",
            ":/x",
            ".z",
            "",
            "AB-1",
            "ABCDEFGHIJKLMNOPQ-1",
            // musl cuts a name at 6 bytes, so 7 would show differently in a C program.
            "ABCDEFG-1",
            "CET-1ABCDEFG",
            "<ABCDEFG>-1",
            "<AB>-1",
            "<ABCDEFGHIJKLMNOPQ>-1",
            "<ABC-1",
            "CET-25",
            "CET-1:60",
            "CET-1CEST,M3.0.0,M10.5.0",
            "CET-1CEST,M3.6.0,M10.5.0",
            "CET-1CEST,M3.5.7,M10.5.0",
            "CET-1CEST,M0.5.0,M10.5.0",
            "CET-1CEST,J0,J200",
            "CET-1CEST,J366,J200",
            "CET-1CEST,366,200",
            "CET-1CEST,M3.5.0/168,M10.5.0",
            "CET-1CEST,M3.5.0/,M10.5.0",
            "CET-1CEST,M3.5.0/1:,M10.5.0",
            "CET- 1",
            "CET-1 CEST",
            "UTC+05:30x",
            "junk",
            "CET-1\0",
            "ÄÄÄ-1",
        ] {
            assert!(Rule::parse(text).is_err(), "{text:?} parsed");
        }
    }

    #[test]
    fn display_parses_back() {
        for text in FORMS {
            let rule = Rule::parse(text).unwrap();
            let shown = rule.to_string();
            assert_eq!(Rule::parse(&shown), Ok(rule), "{text} shown as {shown}");
            // The canonical text is a fixed point.
            assert_eq!(Rule::parse(&shown).unwrap().to_string(), shown);
        }
        assert_eq!(Rule::UTC.to_string(), "UTC0");
        assert_eq!(
            Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3")
                .unwrap()
                .to_string(),
            "CET-1CEST,M3.5.0,M10.5.0/3"
        );
        assert_eq!(
            Rule::parse("<+0545>-5:45").unwrap().to_string(),
            "<+0545>-5:45"
        );
        // A summer offset other than one hour past the standard one is written.
        assert_eq!(
            Rule::parse("CET-1CEST-3,M3.5.0,M10.5.0/3")
                .unwrap()
                .to_string(),
            "CET-1CEST-3,M3.5.0,M10.5.0/3"
        );
    }

    #[test]
    fn cet_changes_at_the_right_second() {
        let cet = Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        // 2026-03-29 01:00:00 UTC is 02:00 CET: summer time begins.
        let before = cet.local(utc(2026, 3, 29, 0, 59, 59));
        assert_eq!(
            (before.abbreviation, before.offset_seconds, before.summer),
            ("CET", 3600, false)
        );
        let after = cet.local(utc(2026, 3, 29, 1, 0, 0));
        assert_eq!(
            (after.abbreviation, after.offset_seconds, after.summer),
            ("CEST", 7200, true)
        );
        // 2026-10-25 01:00:00 UTC is 03:00 CEST: it ends.
        assert_eq!(cet.local(utc(2026, 10, 25, 0, 59, 59)).abbreviation, "CEST");
        let end = cet.local(utc(2026, 10, 25, 1, 0, 0));
        assert_eq!((end.abbreviation, end.offset_seconds), ("CET", 3600));
        // The instant 1_796_652_187 (2026-12-07 14:03:07 UTC) fixes the calendar's own maths.
        assert_eq!(utc(2026, 12, 7, 14, 3, 7), 1_796_652_187);
        assert_eq!(cet.local(1_796_652_187).abbreviation, "CET");
    }

    #[test]
    fn southern_summer_spans_new_year() {
        let sydney = Rule::parse("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        // Summer starts 2026-10-04 02:00 AEST (2026-10-03 16:00 UTC), ends 2027-04-04 03:00
        // AEDT (2027-04-03 16:00 UTC).
        assert_eq!(
            sydney.local(utc(2026, 10, 3, 15, 59, 59)).abbreviation,
            "AEST"
        );
        assert_eq!(
            sydney.local(utc(2026, 10, 3, 16, 0, 0)).abbreviation,
            "AEDT"
        );
        assert_eq!(
            sydney.local(utc(2026, 12, 31, 23, 59, 59)).offset_seconds,
            11 * 3600
        );
        assert_eq!(sydney.local(utc(2027, 1, 1, 0, 0, 0)).abbreviation, "AEDT");
        assert_eq!(
            sydney.local(utc(2027, 4, 3, 15, 59, 59)).abbreviation,
            "AEDT"
        );
        assert_eq!(sydney.local(utc(2027, 4, 3, 16, 0, 0)).abbreviation, "AEST");
        assert_eq!(sydney.local(utc(2027, 7, 1, 0, 0, 0)).abbreviation, "AEST");
    }

    #[test]
    fn days_and_times_of_every_kind() {
        // `J60` is March 1 in every year; `59` is February 29 in a leap year, March 1 if not.
        let rule = Rule::parse("AAA0BBB,J60/0,J300/0").unwrap();
        assert_eq!(rule.local(utc(2026, 2, 28, 23, 59, 59)).abbreviation, "AAA");
        assert_eq!(rule.local(utc(2026, 3, 1, 0, 0, 0)).abbreviation, "BBB");
        assert_eq!(rule.local(utc(2028, 2, 29, 12, 0, 0)).abbreviation, "AAA");
        assert_eq!(rule.local(utc(2028, 3, 1, 0, 0, 0)).abbreviation, "BBB");
        let zero = Rule::parse("AAA0BBB,59/0,300/0").unwrap();
        assert_eq!(zero.local(utc(2028, 2, 29, 0, 0, 0)).abbreviation, "BBB");
        assert_eq!(zero.local(utc(2028, 2, 28, 23, 59, 59)).abbreviation, "AAA");
        assert_eq!(zero.local(utc(2026, 2, 28, 23, 59, 59)).abbreviation, "AAA");
        assert_eq!(zero.local(utc(2026, 3, 1, 0, 0, 0)).abbreviation, "BBB");
        // A negative time and one past 24 hours: the change moves into the next or previous day.
        let brazil = Rule::parse("<-03>3<-02>,M3.5.0/-2,M10.5.0/-1").unwrap();
        // Last Sunday of March 2026 is the 29th; 22:00 the day before, in -03 (01:00 UTC on
        // the 29th).
        assert_eq!(
            brazil.local(utc(2026, 3, 29, 0, 59, 59)).abbreviation,
            "-03"
        );
        assert_eq!(brazil.local(utc(2026, 3, 29, 1, 0, 0)).abbreviation, "-02");
        let late = Rule::parse("AAA0BBB,M1.1.0/50,M12.1.0/-50").unwrap();
        // First Sunday of January 2026 is the 4th; 50 hours later is the 6th at 02:00.
        assert_eq!(late.local(utc(2026, 1, 6, 1, 59, 59)).abbreviation, "AAA");
        assert_eq!(late.local(utc(2026, 1, 6, 2, 0, 0)).abbreviation, "BBB");
        // The 5th week is the last: February 2026 has only four Sundays.
        let last = Rule::parse("AAA0BBB,M2.5.0/0,M11.1.0").unwrap();
        assert_eq!(last.local(utc(2026, 2, 21, 23, 59, 59)).abbreviation, "AAA");
        assert_eq!(last.local(utc(2026, 2, 22, 0, 0, 0)).abbreviation, "BBB");
    }

    #[test]
    fn nothing_panics() {
        let rule = Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        for t in [i64::MIN, i64::MIN + 1, -1, 0, i64::MAX - 1, i64::MAX] {
            let _ = rule.local(t);
        }
        let extreme = Rule::parse("AAA-24BBB-24,J365/167,0/-167").unwrap();
        for t in [i64::MIN, 0, i64::MAX] {
            let _ = extreme.local(t);
        }
    }
}
