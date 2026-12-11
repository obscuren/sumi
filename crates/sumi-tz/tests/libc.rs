//! `sumi_tz::Rule::local` against the Mac's own C library (spec §5.3): for each rule of a list
//! (both hemispheres, `Jn` and `n` days, times past 24 hours and negative, half-hour and
//! 45-minute offsets, `<+0545>` names, zones with no summer time), `localtime_r`'s
//! `tm_gmtoff`, `tm_isdst` and `tm_zone` against the rule's, at the hours around every change
//! of 1970 to 2100 and at 10 000 seeded instants.
//!
//! One test, alone in its binary: setting `TZ` is not thread-safe.
//!
//! A rule the Mac's library does not read the way the rule is written (it answers UTC for a
//! winter and a summer instant where the rule has a zone) is checked against hand-computed
//! instants instead, and the test prints which: [`HAND`].

use std::ffi::{CStr, CString};

use sumi_tz::Rule;

unsafe extern "C" {
    /// Re-reads `TZ` (the `libc` crate does not declare it for the Mac).
    fn tzset();
}

/// What `localtime_r` says of an instant.
fn c_local(utc: i64) -> (i32, bool, String) {
    let t: libc::time_t = utc;
    // SAFETY: `tm` is written by `localtime_r`; `tm_zone` points to the C library's own
    // storage, copied at once.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        assert!(!libc::localtime_r(&t, &mut tm).is_null(), "{utc}");
        let zone = CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned();
        (tm.tm_gmtoff as i32, tm.tm_isdst > 0, zone)
    }
}

fn set_tz(text: &str) {
    let value = CString::new(text).unwrap();
    // SAFETY: the test is alone in its process, so no other thread reads the environment.
    unsafe {
        libc::setenv(c"TZ".as_ptr(), value.as_ptr(), 1);
        tzset();
    }
}

/// The rules of the comparison.
const RULES: &[&str] = &[
    "UTC0",
    "CET-1",
    "CET-1CEST,M3.5.0,M10.5.0/3",
    "EST5EDT,M3.2.0,M11.1.0",
    "<+0545>-5:45",
    "IST-5:30",
    "AEST-10AEDT,M10.1.0,M4.1.0/3",
    "NZST-12NZDT,M9.5.0,M4.1.0/3",
    "<-03>3<-02>,M3.5.0/-2,M10.5.0/-1",
    "CET-1CEST,J60/2,J300/3",
    "CET-1CEST,59,299/2:30:15",
    "XXX-1YYY,M3.1.0/-167,M10.1.0/167",
    "LHST-10:30LHDT-11,M10.1.0,M4.1.0",
    "<+1245>-12:45<+1345>-13:45,M9.5.0/2:45,M4.1.0/3:45",
    "CET-1CEST-2,M3.5.0/25,M10.5.0/50",
    "AAA3BBB2:30,J1/-1,J365/0",
];

/// A tiny seeded generator (xorshift64*), so the instants are the same on every run.
struct Seeded(u64);

impl Seeded {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// 1971-01-01 and 2101-01-01. (The Mac's library builds the changes of a rule from 1970 on and
/// treats the time before the first one as standard: a southern summer already running on
/// 1970-01-01 is standard to it, so the first year is left out.)
const FROM: i64 = 31_536_000;
const TO: i64 = 4_133_980_800;

#[test]
fn agrees_with_the_macs_localtime() {
    let mut hand = Vec::new();
    for text in RULES {
        let rule = Rule::parse(text).expect(text);
        set_tz(text);
        // Does the library read it as written? Its answer in the middle of a winter and of a
        // summer must be a zone of the rule's names.
        let names: Vec<&str> = (0..2)
            .map(|half| rule.local(1_767_225_600 + half * 15_778_800).abbreviation)
            .collect();
        let probe = [1_767_225_600, 1_782_000_000].map(c_local);
        let reads = probe
            .iter()
            .any(|(_, _, zone)| names.contains(&zone.as_str()))
            && probe
                .iter()
                .all(|(_, _, zone)| zone != "UTC" || names.contains(&"UTC"));
        if !reads {
            hand.push(*text);
            continue;
        }
        let mut compared = 0u64;
        let mut check = |t: i64| {
            let ours = rule.local(t);
            let (offset, summer, zone) = c_local(t);
            assert_eq!(
                (ours.offset_seconds, ours.summer, ours.abbreviation),
                (offset, summer, zone.as_str()),
                "{text} at {t}"
            );
            compared += 1;
        };
        for year in 1971..=2100 {
            for change in rule.changes_in(year).into_iter().flatten() {
                for hours in -2..=2 {
                    let at = change + hours * 3600;
                    for t in [at - 1, at] {
                        if (FROM..TO).contains(&t) {
                            check(t);
                        }
                    }
                }
            }
        }
        let mut seed = Seeded(0x9E37_79B9_7F4A_7C15);
        for _ in 0..10_000 {
            check(FROM + (seed.next() % (TO - FROM) as u64) as i64);
        }
        assert!(compared >= 10_000, "{text}: {compared}");
    }
    // Hand-computed instants for what the library did not take.
    println!("compared by hand, not with the Mac's library: {hand:?}");
    for text in hand {
        let rule = Rule::parse(text).unwrap();
        hand_checked(text, &rule);
    }
}

/// Instants worked out on paper (and by Python's `calendar.timegm`, whose arithmetic is not
/// the crate's) for the rules the Mac's library does not take: it refuses a negative time of
/// day. Each is `(unix seconds, seconds east, name, summer)`.
const HAND: &[(&str, &[(i64, i32, &str, bool)])] = &[
    // Last Sunday of March 2026 is the 29th: `/-2` is 22:00 on the Saturday in -03, 01:00 UTC;
    // last Sunday of October is the 25th: `/-1` is 23:00 the day before in -02, 01:00 UTC.
    (
        "<-03>3<-02>,M3.5.0/-2,M10.5.0/-1",
        &[
            (1_774_745_999, -10_800, "-03", false),
            (1_774_746_000, -7_200, "-02", true),
            (1_792_889_999, -7_200, "-02", true),
            (1_792_890_000, -10_800, "-03", false),
        ],
    ),
    // First Sunday of March 2026 is the 1st: 167 hours before its midnight is February 22
    // 01:00 in +1 (00:00 UTC); the first Sunday of October is the 4th: 167 hours after its
    // midnight is October 10 23:00 in +2 (21:00 UTC).
    (
        "XXX-1YYY,M3.1.0/-167,M10.1.0/167",
        &[
            (1_771_718_399, 3_600, "XXX", false),
            (1_771_718_400, 7_200, "YYY", true),
            (1_791_665_999, 7_200, "YYY", true),
            (1_791_666_000, 3_600, "XXX", false),
            (1_796_083_200, 3_600, "XXX", false),
        ],
    ),
    // Summer from `J1/-1` (December 31 23:00 in -3, January 1 02:00 UTC) to `J365/0` (December
    // 31 00:00 in -2:30, 02:30 UTC the same day).
    (
        "AAA3BBB2:30,J1/-1,J365/0",
        &[
            (1_767_232_799, -10_800, "AAA", false),
            (1_767_232_800, -9_000, "BBB", true),
            (1_798_684_199, -9_000, "BBB", true),
            (1_798_684_200, -10_800, "AAA", false),
        ],
    ),
];

fn hand_checked(text: &str, rule: &Rule) {
    let (_, instants) = HAND
        .iter()
        .find(|(rule, _)| *rule == text)
        .unwrap_or_else(|| panic!("{text}: the Mac's library did not read it, and no instants of {HAND:?}'s are listed"));
    for &(t, offset, name, summer) in *instants {
        let l = rule.local(t);
        assert_eq!(
            (l.offset_seconds, l.abbreviation, l.summer),
            (offset, name, summer),
            "{text} at {t}"
        );
    }
}
