//! `cat`.

mod common;
use common::{Dir, ok, run};

const CAT: &str = env!("CARGO_BIN_EXE_cat");

#[test]
fn cat_help_and_usage() {
    common::help_and_usage(CAT, "cat");
}

#[test]
fn cat_joins_files_and_standard_input() {
    let d = Dir::new();
    d.file("a", "A\n");
    d.file("b", "B");
    assert_eq!(ok(CAT, &d, &["a", "-", "b"], "S\n"), "A\nS\nB");
    assert_eq!(ok(CAT, &d, &[], "only stdin\n"), "only stdin\n");
}

#[test]
fn cat_reports_a_folder_and_a_missing_file_and_goes_on() {
    let d = Dir::new();
    d.file("a", "A\n");
    d.folder("sub");
    let r = run(CAT, &d, &["sub", "nope", "a"], "");
    assert_eq!(r.code, 1, "{r:?}");
    assert_eq!(r.stderr, "cat: sub: is a directory\ncat: nope: not found\n");
    assert_eq!(r.stdout, "A\n");
}

#[test]
fn cat_copies_large_input_whole() {
    let d = Dir::new();
    let big: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
    d.file("big", &big);
    assert_eq!(ok(CAT, &d, &["big"], ""), big);
}

#[test]
fn cat_argument_not_utf8_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let d = Dir::new();
    let out = std::process::Command::new(CAT)
        .arg(std::ffi::OsStr::from_bytes(b"bad\xff"))
        .current_dir(d.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("cat: not UTF-8: bad"));
}

/// Plan 7e Task 5 (ruling T5-I2): `cat` passes a line on before its input ends.
#[test]
fn cat_passes_a_line_on_before_its_input_ends() {
    assert_eq!(
        common::first_line_while_open(CAT, &[], "a\n").as_deref(),
        Some("a")
    );
}
