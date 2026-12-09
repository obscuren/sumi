//! `wc`.

mod common;
use common::{Dir, ok};

const WC: &str = env!("CARGO_BIN_EXE_wc");

#[test]
fn wc_help_and_usage() {
    common::help_and_usage(WC, "wc");
}

#[test]
fn wc_counts_lines_words_and_bytes() {
    let d = Dir::new();
    assert_eq!(ok(WC, &d, &[], "one two\nthree\n"), "2 3 14\n");
    assert_eq!(ok(WC, &d, &[], ""), "0 0 0\n");
    assert_eq!(ok(WC, &d, &[], "no newline"), "0 2 10\n");
}

#[test]
fn wc_dash_l_alone_is_just_the_number() {
    let d = Dir::new();
    assert_eq!(ok(WC, &d, &["-l"], "a\nb\nc\n"), "3\n");
    assert_eq!(ok(WC, &d, &["-w"], "a b\tc\n d"), "4\n");
    assert_eq!(ok(WC, &d, &["-c"], "abc"), "3\n");
    assert_eq!(ok(WC, &d, &["-lc"], "abc\n"), "1 4\n");
}

#[test]
fn wc_files_named_with_a_total() {
    let d = Dir::new();
    d.file("a", "1\n2\n");
    d.file("b", &"x\n".repeat(12));
    assert_eq!(ok(WC, &d, &["-l", "a"], ""), "2 a\n");
    assert_eq!(ok(WC, &d, &["-l", "a", "b"], ""), " 2 a\n12 b\n14 total\n");
}
