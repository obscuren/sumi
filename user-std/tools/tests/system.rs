//! `uptime`, `clear`, `reset`, and Sumi's own `devctl`, `passwd` and `sudo` (which need Sumi's
//! services: on the Mac they only parse their command lines).

mod common;
use common::{Dir, ok, run};
use std::time::Duration;
use sumi_tz::Rule;
use tools::system::{date_line, ls_time, uptime_line, zone_of};

const CET: &str = "CET-1CEST,M3.5.0,M10.5.0/3";

fn cet() -> Rule {
    Rule::parse(CET).unwrap()
}

const UPTIME: &str = env!("CARGO_BIN_EXE_uptime");
const CLEAR: &str = env!("CARGO_BIN_EXE_clear");
const RESET: &str = env!("CARGO_BIN_EXE_reset");
const DEVCTL: &str = env!("CARGO_BIN_EXE_devctl");
const PASSWD: &str = env!("CARGO_BIN_EXE_passwd");
const SUDO: &str = env!("CARGO_BIN_EXE_sudo");

#[test]
fn system_tools_help_and_usage() {
    for (bin, name) in [
        (UPTIME, "uptime"),
        (CLEAR, "clear"),
        (RESET, "reset"),
        (DEVCTL, "devctl"),
        (PASSWD, "passwd"),
        (SUDO, "sudo"),
    ] {
        common::help_and_usage(bin, name);
    }
}

/// The wall time in the zone, with its name, then the time since boot; days when there are any.
#[test]
fn uptime_format() {
    let utc = Rule::UTC;
    // 2026-12-07 14:03:07 UTC, a Monday.
    let wall = Duration::from_secs(1_796_652_187);
    assert_eq!(
        uptime_line(wall, Some(Duration::from_secs(83)), &utc),
        "Mon 7 Dec 2026 14:03:07 UTC, up 0:01:23"
    );
    assert_eq!(
        uptime_line(
            Duration::from_secs(83),
            Some(Duration::from_secs(2 * 86_400 + 3 * 3600 + 4 * 60 + 5)),
            &utc
        ),
        "Thu 1 Jan 1970 00:01:23 UTC, up 2 days, 3:04:05"
    );
    assert_eq!(
        uptime_line(Duration::ZERO, Some(Duration::from_secs(86_400)), &utc),
        "Thu 1 Jan 1970 00:00:00 UTC, up 1 day, 0:00:00"
    );
    assert_eq!(
        uptime_line(Duration::ZERO, None, &utc),
        "Thu 1 Jan 1970 00:00:00 UTC, up unknown"
    );
    // Phase 7.6 Task 3: local time, with the zone's name.
    assert_eq!(
        uptime_line(wall, Some(Duration::from_secs(83)), &cet()),
        "Mon 7 Dec 2026 15:03:07 CET, up 0:01:23"
    );
    // 2026-07-07 14:03:00 UTC: summer time.
    assert_eq!(
        uptime_line(Duration::from_secs(1_783_432_980), None, &cet()),
        "Tue 7 Jul 2026 16:03:00 CEST, up unknown"
    );
}

/// `date`'s line at fixed instants, in each zone the rule can make (Task 3).
#[test]
fn date_line_at_fixed_instants() {
    assert_eq!(
        date_line(1_796_652_187, &Rule::UTC),
        "Mon 7 Dec 2026 14:03:07 UTC"
    );
    assert_eq!(
        date_line(1_796_652_187, &cet()),
        "Mon 7 Dec 2026 15:03:07 CET"
    );
    assert_eq!(
        date_line(1_783_432_980, &cet()),
        "Tue 7 Jul 2026 16:03:00 CEST"
    );
    // The second before and the second of the change (2026-03-29 01:00:00 UTC).
    assert_eq!(
        date_line(1_774_745_999, &cet()),
        "Sun 29 Mar 2026 01:59:59 CET"
    );
    assert_eq!(
        date_line(1_774_746_000, &cet()),
        "Sun 29 Mar 2026 03:00:00 CEST"
    );
    // A zone west of UTC at the epoch: the day before. A leap day.
    let new_york = Rule::parse("EST5EDT,M3.2.0,M11.1.0").unwrap();
    assert_eq!(date_line(0, &new_york), "Wed 31 Dec 1969 19:00:00 EST");
    assert_eq!(
        date_line(1_835_395_200, &Rule::UTC),
        "Tue 29 Feb 2028 00:00:00 UTC"
    );
    // Nothing panics at the ends of time.
    for t in [i64::MIN, i64::MAX] {
        let _ = date_line(t, &cet());
    }
}

/// `ls -l`'s time is local too.
#[test]
fn ls_time_is_local() {
    let ns = |s: u64| s * 1_000_000_000;
    assert_eq!(ls_time(ns(1_796_652_187), &Rule::UTC), "2026-12-07 14:03");
    assert_eq!(ls_time(ns(1_796_652_187), &cet()), "2026-12-07 15:03");
    assert_eq!(ls_time(ns(1_783_432_980), &cet()), "2026-07-07 16:03");
    assert_eq!(ls_time(0, &cet()), "-");
}

/// Review Focus 2: a `TZ` that is no rule (`Europe/Amsterdam`, a path, junk, nothing) gives UTC,
/// as it does to musl, whatever the system's file says; a rule wins over the file; with no
/// `TZ` the file's rule is the zone, and UTC if the file has none.
#[test]
fn bad_tz_is_utc() {
    let conf = || Ok(format!("timezone = {CET}\n").into_bytes());
    for bad in [
        "Europe/Amsterdam",
        "/etc/localtime",
        ":/etc/localtime",
        "junk",
        "",
        "CET",
    ] {
        assert_eq!(zone_of(Some(bad), conf()), Rule::UTC, "TZ={bad}");
    }
    assert_eq!(zone_of(Some("UTC0"), conf()), Rule::UTC);
    assert_eq!(
        zone_of(Some("<+0530>-5:30"), conf()),
        Rule::parse("<+0530>-5:30").unwrap()
    );
    assert_eq!(zone_of(None, conf()), cet());
    assert_eq!(zone_of(None, Err("not found".into())), Rule::UTC);
    assert_eq!(zone_of(None, Ok(b"timezone = junk\n".to_vec())), Rule::UTC);
}

/// `clear` writes the screen's home, erase and erase-scrollback codes; `reset` the terminal's
/// full reset (on Sumi it also puts its job connection back to cooked modes).
#[test]
fn clear_and_reset_write_their_codes() {
    let d = Dir::new();
    assert_eq!(ok(CLEAR, &d, &[], ""), "\x1b[H\x1b[2J\x1b[3J");
    assert_eq!(ok(RESET, &d, &[], ""), "\x1bc");
    for bin in [UPTIME, CLEAR, RESET] {
        assert_eq!(run(bin, &d, &["x"], "").code, 2);
    }
}

/// Their operands are checked before anything is asked of Sumi's services.
#[test]
fn devctl_passwd_sudo_check_their_operands() {
    let d = Dir::new();
    for (bin, args, what) in [
        (DEVCTL, &[][..], "devctl: list or restart NAME\n"),
        (DEVCTL, &["restart"][..], "devctl: list or restart NAME\n"),
        (DEVCTL, &["list", "x"][..], "devctl: list or restart NAME\n"),
        (PASSWD, &["a", "b"][..], "passwd: too many operands\n"),
        (SUDO, &[][..], "sudo: missing operand\n"),
    ] {
        let r = run(bin, &d, args, "");
        assert_eq!(r.code, 2, "{args:?}: {r:?}");
        assert!(r.stderr.starts_with(what), "{args:?}: {r:?}");
    }
    // `sudo`'s own flags end at its program: the program's are its own.
    let r = run(SUDO, &d, &["ls", "--no-such-flag"], "");
    assert_ne!(r.code, 2, "{r:?}");
}
