//! `head`.

mod common;
use common::{Dir, ok, run};

const HEAD: &str = env!("CARGO_BIN_EXE_head");

fn numbered(n: usize) -> String {
    (1..=n).map(|i| format!("{i}\n")).collect()
}

#[test]
fn head_help_and_usage() {
    common::help_and_usage(HEAD, "head");
}

#[test]
fn head_ten_lines_by_default() {
    let d = Dir::new();
    assert_eq!(ok(HEAD, &d, &[], &numbered(30)), numbered(10));
    assert_eq!(ok(HEAD, &d, &[], "a\nb"), "a\nb");
}

#[test]
fn head_dash_n_and_dash_c() {
    let d = Dir::new();
    assert_eq!(ok(HEAD, &d, &["-n", "3"], &numbered(30)), numbered(3));
    assert_eq!(ok(HEAD, &d, &["-n3"], &numbered(30)), numbered(3));
    assert_eq!(ok(HEAD, &d, &["--lines=2"], &numbered(30)), numbered(2));
    assert_eq!(ok(HEAD, &d, &["-n", "0"], &numbered(30)), "");
    assert_eq!(
        ok(HEAD, &d, &["-c", "10"], &numbered(30)),
        "1\n2\n3\n4\n5\n"
    );
    assert_eq!(ok(HEAD, &d, &["-c", "4"], "abcdefgh"), "abcd");
}

#[test]
fn head_several_files_have_headers() {
    let d = Dir::new();
    d.file("a", &numbered(3));
    d.file("b", "x\n");
    assert_eq!(
        ok(HEAD, &d, &["-n", "2", "a", "b"], ""),
        "==> a <==\n1\n2\n\n==> b <==\nx\n"
    );
}

#[test]
fn head_bad_number_is_a_usage_error() {
    let d = Dir::new();
    let r = run(HEAD, &d, &["-n", "many"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr.starts_with("head: invalid number: many\n"),
        "{r:?}"
    );
}

#[test]
fn head_missing_file_is_reported() {
    let d = Dir::new();
    let r = run(HEAD, &d, &["nope"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "head: nope: not found\n"));
}

/// Phase 7.6 Task 6: `-5` is `-n 5`.
#[test]
fn head_dash_number() {
    let d = Dir::new();
    assert_eq!(ok(HEAD, &d, &["-5"], &numbered(30)), numbered(5));
    assert_eq!(ok(HEAD, &d, &["-8"], &numbered(30)), numbered(8));
}
