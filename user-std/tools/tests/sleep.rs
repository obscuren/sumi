//! `sleep`.

mod common;
use common::{Dir, ok, run};
use std::time::{Duration, Instant};

const SLEEP: &str = env!("CARGO_BIN_EXE_sleep");

#[test]
fn sleep_help_and_usage() {
    common::help_and_usage(SLEEP, "sleep");
}

/// `N[s|m|h]`: seconds by default, a fraction allowed; anything else is refused.
#[test]
fn sleep_parses_units() {
    use tools::system::duration;
    assert_eq!(duration("5"), Ok(Duration::from_secs(5)));
    assert_eq!(duration("5s"), Ok(Duration::from_secs(5)));
    assert_eq!(duration("2m"), Ok(Duration::from_secs(120)));
    assert_eq!(duration("1h"), Ok(Duration::from_secs(3600)));
    assert_eq!(duration("0.5"), Ok(Duration::from_millis(500)));
    assert_eq!(duration("1.25m"), Ok(Duration::from_secs(75)));
    assert_eq!(duration(".5s"), Ok(Duration::from_millis(500)));
    assert_eq!(duration("0"), Ok(Duration::ZERO));
    for bad in [
        "",
        "s",
        "1x",
        "-1",
        "1.2.3",
        "1 s",
        "1d",
        "5ss",
        "1e3",
        ".",
        "99999999999999999999h",
    ] {
        assert_eq!(
            duration(bad),
            Err(format!("invalid time interval '{bad}'")),
            "{bad:?}"
        );
    }
}

/// The operands add up; none is a usage error, and so is a bad one.
#[test]
fn sleep_sleeps_the_sum_and_refuses_bad_operands() {
    let d = Dir::new();
    let started = Instant::now();
    assert_eq!(ok(SLEEP, &d, &["0.1", "0.1s"], ""), "");
    assert!(started.elapsed() >= Duration::from_millis(200));
    let r = run(SLEEP, &d, &[], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("sleep: missing operand\n"), "{r:?}");
    let r = run(SLEEP, &d, &["1x"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr.starts_with("sleep: invalid time interval '1x'\n"),
        "{r:?}"
    );
}
