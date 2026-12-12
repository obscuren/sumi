//! `tail`.

mod common;
use common::{Dir, ok, run};

const TAIL: &str = env!("CARGO_BIN_EXE_tail");

fn numbered(from: usize, to: usize) -> String {
    (from..=to).map(|i| format!("{i}\n")).collect()
}

#[test]
fn tail_help_and_usage() {
    common::help_and_usage(TAIL, "tail");
}

#[test]
fn tail_ten_lines_by_default() {
    let d = Dir::new();
    assert_eq!(ok(TAIL, &d, &[], &numbered(1, 30)), numbered(21, 30));
    assert_eq!(ok(TAIL, &d, &[], "a\nb"), "a\nb");
}

#[test]
fn tail_dash_n_dash_c_and_plus() {
    let d = Dir::new();
    assert_eq!(
        ok(TAIL, &d, &["-n", "3"], &numbered(1, 30)),
        numbered(28, 30)
    );
    assert_eq!(
        ok(TAIL, &d, &["-n", "+28"], &numbered(1, 30)),
        numbered(28, 30)
    );
    assert_eq!(ok(TAIL, &d, &["-n", "0"], &numbered(1, 30)), "");
    assert_eq!(ok(TAIL, &d, &["-n", "50"], &numbered(1, 3)), numbered(1, 3));
    assert_eq!(ok(TAIL, &d, &["-c", "3"], "abcdef"), "def");
    assert_eq!(ok(TAIL, &d, &["-c", "+3"], "abcdef"), "cdef");
    // A last line without a newline stays without one.
    assert_eq!(ok(TAIL, &d, &["-n", "1"], "a\nb"), "b");
}

#[test]
fn tail_several_files_have_headers() {
    let d = Dir::new();
    d.file("a", &numbered(1, 3));
    d.file("b", "x\n");
    assert_eq!(
        ok(TAIL, &d, &["-n", "1", "a", "b"], ""),
        "==> a <==\n3\n\n==> b <==\nx\n"
    );
}

#[test]
fn tail_bad_number_is_a_usage_error() {
    let d = Dir::new();
    let r = run(TAIL, &d, &["-c", "-"], "");
    assert_eq!(r.code, 2, "{r:?}");
}

/// Phase 7.6 Task 6: `-5` is `-n 5`.
#[test]
fn tail_dash_number() {
    let d = Dir::new();
    assert_eq!(ok(TAIL, &d, &["-5"], &numbered(1, 30)), numbered(26, 30));
    assert_eq!(ok(TAIL, &d, &["-8"], &numbered(1, 30)), numbered(23, 30));
}
