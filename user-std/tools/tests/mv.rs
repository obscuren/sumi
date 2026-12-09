//! `mv`.

mod common;
use common::{Dir, ok, run};

const MV: &str = env!("CARGO_BIN_EXE_mv");

#[test]
fn mv_help_and_usage() {
    common::help_and_usage(MV, "mv");
    let d = Dir::new();
    assert_eq!(run(MV, &d, &["a"], "").code, 2);
}

#[test]
fn mv_renames() {
    let d = Dir::new();
    d.file("a", "A");
    d.file("t/x", "X");
    ok(MV, &d, &["a", "b"], "");
    ok(MV, &d, &["t", "u"], "");
    assert!(!d.exists("a") && !d.exists("t"));
    assert_eq!((d.read("b"), d.read("u/x")), ("A".into(), "X".into()));
}

#[test]
fn mv_into_a_folder() {
    let d = Dir::new();
    d.file("a", "A");
    d.file("b", "B");
    d.folder("dest");
    ok(MV, &d, &["a", "b", "dest"], "");
    assert_eq!(
        (d.read("dest/a"), d.read("dest/b")),
        ("A".into(), "B".into())
    );
    assert!(!d.exists("a") && !d.exists("b"));
}

#[test]
fn mv_missing_source_is_reported() {
    let d = Dir::new();
    let r = run(MV, &d, &["nope", "x"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "mv: nope: not found\n"));
}
