//! `rm`.

mod common;
use common::{Dir, ok, run};

const RM: &str = env!("CARGO_BIN_EXE_rm");

#[test]
fn rm_help_and_usage() {
    common::help_and_usage(RM, "rm");
    let d = Dir::new();
    assert_eq!(run(RM, &d, &[], "").code, 2);
    // `-f` with nothing to remove is fine.
    ok(RM, &d, &["-f"], "");
}

#[test]
fn rm_removes_files() {
    let d = Dir::new();
    d.file("a", "");
    d.file("b", "");
    ok(RM, &d, &["a", "b"], "");
    assert!(!d.exists("a") && !d.exists("b"));
}

#[test]
fn rm_folder_needs_dash_r() {
    let d = Dir::new();
    d.file("t/u/x", "");
    let r = run(RM, &d, &["t"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "rm: t: is a directory\n"));
    assert!(d.exists("t/u/x"));
    ok(RM, &d, &["-r", "t"], "");
    assert!(!d.exists("t"));
}

#[test]
fn rm_dash_f_minds_no_missing_file() {
    let d = Dir::new();
    let r = run(RM, &d, &["nope"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "rm: nope: not found\n"));
    ok(RM, &d, &["-f", "nope"], "");
    let r = run(RM, &d, &["-r", "."], "");
    assert_eq!(r.code, 1, "{r:?}");
    assert!(d.path().is_dir());
}
