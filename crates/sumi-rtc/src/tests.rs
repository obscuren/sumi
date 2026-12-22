use std::string::ToString;

use super::*;

const H24: u8 = 0x02;
const BINARY: u8 = 0x04;
const PM: u8 = 0x80;

/// The Unix time of a UTC date, by counting days year by year (not the library's formula).
fn unix(year: i64, month: i64, day: i64, h: i64, m: i64, s: i64) -> i64 {
    let leap = |y: i64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mut days = 0;
    for y in 1970..year {
        days += if leap(y) { 366 } else { 365 };
    }
    let lengths = [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    for l in &lengths[..(month - 1) as usize] {
        days += l;
    }
    days += day - 1;
    ((days * 24 + h) * 60 + m) * 60 + s
}

#[test]
fn bcd_24h() {
    let c = Cmos {
        seconds: 0x09,
        minutes: 0x03,
        hours: 0x14,
        day: 0x07,
        month: 0x12,
        year: 0x26,
        century: None,
        status_b: H24,
    };
    assert_eq!(to_unix(&c), Some(unix(2026, 12, 7, 14, 3, 9)));
    assert_eq!(to_unix(&c), Some(1_796_652_189));
    // A century register of 0x20 says the same; 0x19 is 1926.
    assert_eq!(
        to_unix(&Cmos {
            century: Some(0x20),
            ..c
        }),
        Some(1_796_652_189)
    );
    assert_eq!(
        to_unix(&Cmos {
            century: Some(0x19),
            year: 0x70,
            seconds: 0,
            minutes: 0,
            hours: 0,
            day: 1,
            month: 1,
            ..c
        }),
        Some(0)
    );
}

#[test]
fn binary_12h_pm() {
    // 2026-12-07 11:03:09 PM, binary, 12-hour mode.
    let c = Cmos {
        seconds: 9,
        minutes: 3,
        hours: 11 | PM,
        day: 7,
        month: 12,
        year: 26,
        century: None,
        status_b: BINARY,
    };
    assert_eq!(to_unix(&c), Some(unix(2026, 12, 7, 23, 3, 9)));
    // 12 PM is noon, in BCD too (the PM bit rides on the BCD hour).
    assert_eq!(
        to_unix(&Cmos {
            hours: 12 | PM,
            ..c
        }),
        Some(unix(2026, 12, 7, 12, 3, 9))
    );
    assert_eq!(
        to_unix(&Cmos {
            hours: 0x01 | PM,
            status_b: 0,
            seconds: 0x09,
            minutes: 0x03,
            day: 0x07,
            month: 0x12,
            year: 0x26,
            ..c
        }),
        Some(unix(2026, 12, 7, 13, 3, 9))
    );
    // 11 AM stays 11.
    assert_eq!(
        to_unix(&Cmos { hours: 11, ..c }),
        Some(unix(2026, 12, 7, 11, 3, 9))
    );
}

#[test]
fn midnight_12am() {
    let c = Cmos {
        seconds: 0,
        minutes: 5,
        hours: 12,
        day: 7,
        month: 12,
        year: 26,
        century: None,
        status_b: BINARY,
    };
    assert_eq!(to_unix(&c), Some(unix(2026, 12, 7, 0, 5, 0)));
    assert_eq!(to_unix(&c), Some(1_796_601_900));
    // Hour 0 and 13 are not 12-hour hours; 24 is not a 24-hour one.
    assert_eq!(to_unix(&Cmos { hours: 0, ..c }), None);
    assert_eq!(to_unix(&Cmos { hours: 13, ..c }), None);
    assert_eq!(
        to_unix(&Cmos {
            hours: 24,
            status_b: BINARY | H24,
            ..c
        }),
        None
    );
}

#[test]
fn rejects_month_13() {
    let ok = Cmos {
        seconds: 0,
        minutes: 0,
        hours: 0,
        day: 1,
        month: 12,
        year: 26,
        century: None,
        status_b: BINARY | H24,
    };
    assert!(to_unix(&ok).is_some());
    assert_eq!(to_unix(&Cmos { month: 13, ..ok }), None);
    assert_eq!(to_unix(&Cmos { month: 0, ..ok }), None);
    assert_eq!(to_unix(&Cmos { day: 0, ..ok }), None);
    assert_eq!(to_unix(&Cmos { day: 32, ..ok }), None);
    assert_eq!(
        to_unix(&Cmos {
            month: 4,
            day: 31,
            ..ok
        }),
        None
    );
    assert_eq!(to_unix(&Cmos { seconds: 60, ..ok }), None);
    assert_eq!(to_unix(&Cmos { minutes: 60, ..ok }), None);
    // February: 2028 is a leap year, 2026 and 2100 are not.
    assert!(
        to_unix(&Cmos {
            month: 2,
            day: 29,
            year: 28,
            ..ok
        })
        .is_some()
    );
    assert_eq!(
        to_unix(&Cmos {
            month: 2,
            day: 29,
            ..ok
        }),
        None
    );
    assert_eq!(
        to_unix(&Cmos {
            month: 2,
            day: 29,
            year: 0,
            century: Some(21),
            ..ok
        }),
        None
    );
    // BCD digits: 0x1A and 0xA0 are no numbers.
    let bcd = Cmos {
        status_b: H24,
        seconds: 0x1A,
        ..ok
    };
    assert_eq!(to_unix(&bcd), None);
    assert_eq!(
        to_unix(&Cmos {
            seconds: 0xA0,
            ..bcd
        }),
        None
    );
    assert_eq!(
        to_unix(&Cmos {
            seconds: 0x59,
            month: 0x12,
            day: 0x01,
            year: 0x26,
            ..bcd
        }),
        Some(unix(2026, 12, 1, 0, 0, 59))
    );
    // Every register value is refused or accepted, never a panic.
    for v in 0..=255u8 {
        for status_b in [0, H24, BINARY, BINARY | H24] {
            let c = Cmos {
                seconds: v,
                minutes: v,
                hours: v,
                day: v,
                month: v,
                year: v,
                century: Some(v),
                status_b,
            };
            let _ = to_unix(&c);
        }
    }
}

#[test]
fn read_stable_retries_until_equal() {
    // The clock ticks over between the two reads of the first tries: seconds read 0x58, then
    // 0x59, then 0x59 twice. UIP is set for the first few status reads of every try.
    let mut seconds_reads = 0;
    let mut uip_reads = 0;
    let c = read_stable(|reg| match reg {
        REG_STATUS_A => {
            uip_reads += 1;
            if uip_reads % 3 == 1 { 0x80 } else { 0x26 }
        }
        REG_SECONDS => {
            seconds_reads += 1;
            // Reads 1 and 2 differ; 3 and 4 agree.
            if seconds_reads == 1 { 0x58 } else { 0x59 }
        }
        REG_MINUTES => 0x59,
        REG_HOURS => 0x23,
        REG_DAY => 0x31,
        REG_MONTH => 0x12,
        REG_YEAR => 0x26,
        REG_STATUS_B => H24,
        _ => 0xFF,
    })
    .expect("two readings agree");
    assert_eq!(c.seconds, 0x59);
    assert_eq!(c.century, None);
    assert_eq!(c.status_b, H24);
    assert_eq!(
        seconds_reads, 3,
        "one try that differed, then two reads that agree"
    );
    assert_eq!(to_unix(&c), Some(unix(2026, 12, 31, 23, 59, 59)));
}

#[test]
fn read_stable_is_bounded() {
    // A clock that never settles: ten comparisons, then no reading (a torn read is no time),
    // and no hang.
    let mut n = 0u32;
    let mut reads = 0u32;
    let c = read_stable(|reg| {
        reads += 1;
        match reg {
            REG_SECONDS => {
                n += 1;
                (n % 60) as u8
            }
            REG_STATUS_B => BINARY | H24,
            REG_DAY | REG_MONTH => 1,
            _ => 0,
        }
    });
    assert_eq!(c, None);
    assert_eq!(
        n, 11,
        "the first reading, then ten tries that each read once more"
    );
    assert!(reads < 10_000);
}

#[test]
fn read_stable_gives_up_on_a_stuck_update_flag() {
    // A flag stuck at update-in-progress: the registers are never to be trusted, so no
    // reading, after one bounded wait, and no time register read.
    let (mut status_reads, mut others) = (0u32, 0u32);
    let c = read_stable(|reg| {
        if reg == REG_STATUS_A {
            status_reads += 1;
            0x80
        } else {
            others += 1;
            0
        }
    });
    assert_eq!(c, None);
    assert_eq!(status_reads, UIP_READS);
    assert_eq!(others, 0);
}

#[test]
fn rejects_dates_no_clock_shows() {
    let leap = Cmos {
        seconds: 0,
        minutes: 0,
        hours: 0x12,
        day: 0x29,
        month: 0x02,
        year: 0x28,
        century: None,
        status_b: 0,
    };
    // 2028-02-29 12 AM, BCD, 12-hour: a leap day, midnight.
    assert_eq!(to_unix(&leap), Some(unix(2028, 2, 29, 0, 0, 0)));
    // February 30th, even in a leap year; the 29th in 2026, a common year.
    assert_eq!(to_unix(&Cmos { day: 0x30, ..leap }), None);
    assert_eq!(to_unix(&Cmos { year: 0x26, ..leap }), None);
    // 12-hour hours 0 and 13, in BCD, with and without the PM flag.
    for hours in [0x00, 0x13, PM, 0x13 | PM] {
        assert_eq!(to_unix(&Cmos { hours, ..leap }), None, "hours {hours:#x}");
    }
    // A BCD digit above 9 in any register.
    assert_eq!(
        to_unix(&Cmos {
            minutes: 0x5A,
            ..leap
        }),
        None
    );
    assert_eq!(to_unix(&Cmos { day: 0x2F, ..leap }), None);
    assert_eq!(to_unix(&Cmos { year: 0xB0, ..leap }), None);
    assert_eq!(
        to_unix(&Cmos {
            century: Some(0x2A),
            ..leap
        }),
        None
    );
}

/// A clock that lost its time says a day before 2026: no date. So is one whose nanoseconds
/// pass `i64::MAX`, the most the kernel's clock holds.
#[test]
fn a_date_is_from_2026_on_and_fits_the_clock() {
    assert_eq!(EARLIEST, 1_767_225_600);
    assert_eq!(date(1_767_225_599), None);
    assert_eq!(date(-1), None);
    assert_eq!(date(0), None);
    assert_eq!(date(i64::MIN), None);
    assert_eq!(date(1_767_225_600), Some(1_767_225_600_000_000_000));
    assert_eq!(date(9_223_372_036), Some(9_223_372_036_000_000_000));
    assert_eq!(date(9_223_372_037), None);
    assert_eq!(date(i64::MAX), None);
}

/// What `clockd` logs, and what it tells the kernel, for each way that asking the clock ends.
#[test]
fn an_answer_has_its_line_and_its_date() {
    for (answer, line, ns) in [
        (
            Answer::NoDevice,
            "no clock device: the date is not known",
            None,
        ),
        (
            Answer::Silent,
            "the clock does not answer: the date is not known",
            None,
        ),
        (
            Answer::Seconds(946_684_800),
            "the clock says a time before 2026: the date is not known",
            None,
        ),
        (
            Answer::Seconds(-1),
            "the clock says a time before 2026: the date is not known",
            None,
        ),
        // Past what the kernel's clock holds: no time any clock shows, so no answer.
        (
            Answer::Seconds(i64::MAX),
            "the clock does not answer: the date is not known",
            None,
        ),
        (
            Answer::Seconds(1_767_225_600),
            "the date is 2026-01-01 00:00 UTC",
            Some(1_767_225_600_000_000_000),
        ),
        // 2028-02-29 09:05:59: a leap day, and the seconds are not shown.
        (
            Answer::Seconds(1_835_427_959),
            "the date is 2028-02-29 09:05 UTC",
            Some(1_835_427_959_000_000_000),
        ),
    ] {
        assert_eq!(answer.to_string(), line);
        assert_eq!(answer.date(), ns, "{line}");
    }
}
