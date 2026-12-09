//! `uniq`.

mod common;
use common::{Dir, ok};

const UNIQ: &str = env!("CARGO_BIN_EXE_uniq");

#[test]
fn uniq_help_and_usage() {
    common::help_and_usage(UNIQ, "uniq");
}

#[test]
fn uniq_drops_adjacent_repeats() {
    let d = Dir::new();
    assert_eq!(ok(UNIQ, &d, &[], "a\na\nb\na\na\n"), "a\nb\na\n");
}

#[test]
fn uniq_dash_c_and_dash_d() {
    let d = Dir::new();
    assert_eq!(ok(UNIQ, &d, &["-c"], "a\na\nb\n"), "      2 a\n      1 b\n");
    assert_eq!(ok(UNIQ, &d, &["-d"], "a\na\nb\nc\nc\n"), "a\nc\n");
    assert_eq!(ok(UNIQ, &d, &["-cd"], "a\na\nb\n"), "      2 a\n");
}

#[test]
fn uniq_input_and_output_files() {
    let d = Dir::new();
    d.file("in", "x\nx\ny\n");
    assert_eq!(ok(UNIQ, &d, &["in", "out"], ""), "");
    assert_eq!(d.read("out"), "x\ny\n");
}

/// Plan 7e Task 5 (ruling T5-I2): `uniq` writes a run once the next line differs, before its
/// input ends.
#[test]
fn uniq_writes_a_run_before_its_input_ends() {
    let got = common::first_line_while_open(UNIQ, &["-c"], "a\na\nb\n");
    assert_eq!(got.as_deref(), Some("      2 a"));
}
