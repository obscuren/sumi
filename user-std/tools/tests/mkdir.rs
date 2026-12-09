//! `mkdir`.

mod common;
use common::{Dir, ok, run};

const MKDIR: &str = env!("CARGO_BIN_EXE_mkdir");

#[test]
fn mkdir_help_and_usage() {
    common::help_and_usage(MKDIR, "mkdir");
    let d = Dir::new();
    assert_eq!(run(MKDIR, &d, &[], "").code, 2);
    assert_eq!(run(MKDIR, &d, &["-m", "9", "x"], "").code, 2);
}

#[test]
fn mkdir_makes_folders() {
    let d = Dir::new();
    ok(MKDIR, &d, &["a", "b"], "");
    assert!(d.path().join("a").is_dir() && d.path().join("b").is_dir());
    let r = run(MKDIR, &d, &["a", "c/d"], "");
    assert_eq!(r.code, 1, "{r:?}");
    assert_eq!(r.stderr, "mkdir: a: exists\nmkdir: c/d: not found\n");
}

#[test]
fn mkdir_dash_p_makes_parents_and_minds_no_existing() {
    let d = Dir::new();
    ok(MKDIR, &d, &["-p", "x/y/z", "x"], "");
    assert!(d.path().join("x/y/z").is_dir());
    d.file("f", "");
    let r = run(MKDIR, &d, &["-p", "f"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "mkdir: f: exists\n"));
}

#[test]
fn mkdir_dash_m_sets_the_mode() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new();
    ok(MKDIR, &d, &["-m", "700", "private"], "");
    let mode = std::fs::metadata(d.path().join("private"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}
