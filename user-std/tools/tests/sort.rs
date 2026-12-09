//! `sort`.

mod common;
use common::{Dir, ok};

const SORT: &str = env!("CARGO_BIN_EXE_sort");

#[test]
fn sort_help_and_usage() {
    common::help_and_usage(SORT, "sort");
}

#[test]
fn sort_orders_lines() {
    let d = Dir::new();
    assert_eq!(ok(SORT, &d, &[], "pear\napple\nfig"), "apple\nfig\npear\n");
    assert_eq!(ok(SORT, &d, &["-r"], "b\na\nc\n"), "c\nb\na\n");
    d.file("x", "b\na\n");
    assert_eq!(ok(SORT, &d, &["x", "-"], "c\n"), "a\nb\nc\n");
}

#[test]
fn sort_numeric_reverse() {
    let d = Dir::new();
    let input = "10\n9\n100\n-3\n2.5\n";
    assert_eq!(ok(SORT, &d, &[], input), "-3\n10\n100\n2.5\n9\n");
    assert_eq!(ok(SORT, &d, &["-n"], input), "-3\n2.5\n9\n10\n100\n");
    assert_eq!(ok(SORT, &d, &["-nr"], input), "100\n10\n9\n2.5\n-3\n");
}

#[test]
fn sort_unique() {
    let d = Dir::new();
    assert_eq!(ok(SORT, &d, &["-u"], "b\na\nb\na\nc\n"), "a\nb\nc\n");
    assert_eq!(ok(SORT, &d, &["-nu"], "1\n01\n2\n"), "1\n2\n");
}

#[test]
fn sort_by_key() {
    let d = Dir::new();
    let input = "x 3 a\ny 1 c\nz 2 b\n";
    assert_eq!(ok(SORT, &d, &["-k", "2"], input), "y 1 c\nz 2 b\nx 3 a\n");
    assert_eq!(ok(SORT, &d, &["-k3,3"], input), "x 3 a\nz 2 b\ny 1 c\n");
    assert_eq!(
        ok(SORT, &d, &["-n", "-k", "2"], "a 10\nb 9\n"),
        "b 9\na 10\n"
    );
    let r = common::run(SORT, &d, &["-k", "0"], "");
    assert_eq!(r.code, 2, "{r:?}");
}
