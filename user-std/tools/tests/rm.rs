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

/// Task 5 M5: a `.` or `..` at the end is refused however the path ends (`a/./`, `a/..//`),
/// and nothing is removed. (`/` itself is refused too: `tools::removal_refused`'s unit test,
/// never run here.)
#[test]
fn rm_refuses_dot_however_written() {
    let d = Dir::new();
    d.folder("a");
    d.file("a/f", "x");
    for operand in ["a/./", "a/.//", "a/../", "./"] {
        let r = run(RM, &d, &["-r", operand], "");
        assert_eq!(
            (r.code, r.stderr.as_str()),
            (
                1,
                format!("rm: {operand}: refusing to remove . or ..\n").as_str()
            ),
            "{operand}"
        );
        assert!(d.exists("a/f"), "{operand}");
    }
}

/// Phase 7.6 Task 6: `rm -r` reports a failure, goes on, and exits 1; a folder with something
/// left is not tried again as "not empty".
#[test]
fn rm_r_goes_on_past_a_failure() {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new();
    d.file("r/a/f", "");
    d.file("r/b/g", "");
    d.file("r/z", "");
    let locked = d.path().join("r/a");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let r = run(RM, &d, &["-r", "r"], "");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "rm: r/a: permission denied\n"),
        "{r:?}"
    );
    // The rest is gone; the unreadable folder and `r` above it stay.
    assert!(!d.exists("r/b") && !d.exists("r/z"), "{r:?}");
    assert!(d.exists("r/a/f"));
    // Another operand after a failure is still removed.
    d.file("other", "");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let r = run(RM, &d, &["-r", "r", "other"], "");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(r.code, 1, "{r:?}");
    assert!(!d.exists("other"));
}
