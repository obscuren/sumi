//! `date` (phase 7.6 Task 3): the date and time in the zone of `TZ`, `-u` for UTC, a `TZ` that
//! is no rule as UTC (Review Focus 2). The line is `Fri 11 Dec 2026 14:03:07 CET`.

mod common;
use common::{Dir, ok, run};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};
use sumi_tz::Rule;
use tools::system::date_line;

const DATE: &str = env!("CARGO_BIN_EXE_date");
const CET: &str = "CET-1CEST,M3.5.0,M10.5.0/3";

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Runs `date` with `TZ` set to `tz` (or removed) and gives its line without the newline, and
/// the lines `date_line` gives, in `zone`, for each second from before the run to after it.
fn date_in(tz: Option<&str>, args: &[&str], zone: &Rule) -> (String, Vec<String>) {
    let before = now();
    let mut command = Command::new(DATE);
    command.args(args).env_remove("TZ");
    if let Some(tz) = tz {
        command.env("TZ", tz);
    }
    let out = command.output().unwrap();
    let after = now();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(out.stderr, b"");
    let line = String::from_utf8(out.stdout).unwrap();
    assert!(line.ends_with('\n'), "{line:?}");
    (
        line.trim_end().to_string(),
        (before..=after).map(|t| date_line(t, zone)).collect(),
    )
}

/// What `date` prints is the clock's time in the zone of `TZ`: the line `date_line` makes
/// for an instant between the run's start and end, with the zone's name last.
#[test]
fn date_prints_the_time_in_the_tz_zone() {
    let zone = Rule::parse(CET).unwrap();
    let (line, possible) = date_in(Some(CET), &[], &zone);
    assert!(
        possible.contains(&line),
        "{line} is not one of {possible:?}"
    );
    assert!(line.ends_with(" CET") || line.ends_with(" CEST"), "{line}");
    // `Fri 11 Dec 2026 14:03:07 CET`: weekday, day, month, year, h:m:s, zone.
    let fields: Vec<&str> = line.split(' ').collect();
    assert_eq!(fields.len(), 6, "{line}");
    assert_eq!(fields[4].len(), 8, "{line}");
}

/// `-u` prints UTC whatever `TZ` is; `TZ=UTC0` and a `TZ` that is no rule print UTC too (what
/// musl does for a C program's `localtime`: Review Focus 2).
#[test]
fn date_u_and_bad_tz_print_utc() {
    for (tz, args) in [
        (Some(CET), vec!["-u"]),
        (Some(CET), vec!["--utc"]),
        (None, vec!["-u"]),
        (Some("UTC0"), vec![]),
        (Some("Europe/Amsterdam"), vec![]),
        (Some("/etc/localtime"), vec![]),
        (Some("junk"), vec![]),
    ] {
        let (line, possible) = date_in(tz, &args, &Rule::UTC);
        assert!(line.ends_with(" UTC"), "TZ={tz:?} {args:?}: {line}");
        assert!(
            possible.contains(&line),
            "{line} is not one of {possible:?}"
        );
    }
}

/// No operands; `--help` and unknown flags as every tool.
#[test]
fn date_usage() {
    common::help_and_usage(DATE, "date");
    let d = Dir::new();
    assert!(ok(DATE, &d, &["--help"], "").contains("-u"));
    assert_eq!(run(DATE, &d, &["x"], "").code, 2);
}
