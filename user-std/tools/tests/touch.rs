//! `touch`.

mod common;
use common::{Dir, ok, run};

const TOUCH: &str = env!("CARGO_BIN_EXE_touch");

#[test]
fn touch_help_and_usage() {
    common::help_and_usage(TOUCH, "touch");
    let d = Dir::new();
    assert_eq!(run(TOUCH, &d, &[], "").code, 2);
}

#[test]
fn touch_makes_missing_files_and_keeps_contents() {
    let d = Dir::new();
    d.file("kept", "data\n");
    ok(TOUCH, &d, &["new", "kept"], "");
    assert_eq!(d.read("new"), "");
    assert_eq!(d.read("kept"), "data\n");
    let r = run(TOUCH, &d, &["no/such/f"], "");
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "touch: no/such/f: not found\n")
    );
}

fn mtime_secs(d: &Dir, name: &str) -> u64 {
    std::fs::metadata(d.path().join(name))
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Phase 7.6 Task 6: an existing file's time is set to now, or with `-d @SECONDS` to that
/// time; contents stay; a new file with `-d` gets the time too.
#[test]
fn touch_sets_an_existing_files_time() {
    let d = Dir::new();
    d.file("o", "data\n");
    ok(TOUCH, &d, &["-d", "@1000000000", "o"], "");
    assert_eq!(mtime_secs(&d, "o"), 1_000_000_000);
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    ok(TOUCH, &d, &["o"], "");
    let after = mtime_secs(&d, "o");
    assert!(
        after >= before - 1 && after <= before + 60,
        "{after} vs {before}"
    );
    assert_eq!(d.read("o"), "data\n");
    ok(TOUCH, &d, &["-d@1000000001", "new"], "");
    assert_eq!(mtime_secs(&d, "new"), 1_000_000_001);
    // Another form of date is a usage error, not a guess.
    let r = run(TOUCH, &d, &["-d", "yesterday", "o"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr.starts_with("touch: not a date: yesterday"),
        "{r:?}"
    );
}

/// Review m2 (fix round 1): a date past what the clock type holds is an error, not a panic.
#[test]
fn touch_dash_d_out_of_range_is_an_error() {
    let d = Dir::new();
    d.file("o", "x");
    let r = run(TOUCH, &d, &["-d", "@18446744073709551615", "o"], "");
    assert_eq!(r.code, 1, "{r:?}");
    assert_eq!(
        r.stderr,
        "touch: @18446744073709551615: date out of range\n"
    );
}
