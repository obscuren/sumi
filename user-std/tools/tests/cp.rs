//! `cp`.

mod common;
use common::{Dir, ok, run};

const CP: &str = env!("CARGO_BIN_EXE_cp");

#[test]
fn cp_help_and_usage() {
    common::help_and_usage(CP, "cp");
    let d = Dir::new();
    d.file("a", "");
    assert_eq!(run(CP, &d, &["a"], "").code, 2);
}

#[test]
fn cp_copies_a_file() {
    let d = Dir::new();
    d.file("a", "contents\n");
    d.file("old", "to be replaced\n");
    ok(CP, &d, &["a", "b"], "");
    ok(CP, &d, &["a", "old"], "");
    assert_eq!(d.read("b"), "contents\n");
    assert_eq!(d.read("old"), "contents\n");
    assert_eq!(d.read("a"), "contents\n");
}

#[test]
fn cp_into_a_folder() {
    let d = Dir::new();
    d.file("a", "A");
    d.file("b", "B");
    d.folder("dest");
    ok(CP, &d, &["a", "b", "dest"], "");
    assert_eq!(
        (d.read("dest/a"), d.read("dest/b")),
        ("A".into(), "B".into())
    );
    let r = run(CP, &d, &["a", "b", "a"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "cp: a: not a directory\n"));
}

#[test]
fn cp_folder_needs_dash_r() {
    let d = Dir::new();
    d.file("t/x", "X");
    d.file("t/u/y", "Y");
    let r = run(CP, &d, &["t", "copy"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "cp: t: is a directory\n"));
    ok(CP, &d, &["-r", "t", "copy"], "");
    assert_eq!(
        (d.read("copy/x"), d.read("copy/u/y")),
        ("X".into(), "Y".into())
    );
    // Into a folder that exists: under the source's name.
    ok(CP, &d, &["-r", "t", "copy"], "");
    assert_eq!(d.read("copy/t/u/y"), "Y");
}

#[test]
fn cp_refuses_a_folder_into_itself_and_a_file_onto_itself() {
    let d = Dir::new();
    d.file("t/x", "X");
    let r = run(CP, &d, &["-r", "t", "t/inner"], "");
    assert_eq!(r.code, 1, "{r:?}");
    assert_eq!(r.stderr, "cp: t: cannot copy a folder into itself\n");
    assert!(!d.exists("t/inner"));
    let r = run(CP, &d, &["t/x", "t"], "");
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "cp: t/x: same file as t/x\n")
    );
    assert_eq!(d.read("t/x"), "X");
}

#[test]
fn cp_keeps_the_mode_and_writes_over_a_file_in_its_place() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let d = Dir::new();
    let a = d.file("a", "contents");
    let old = d.file("old", "a longer text than the new one");
    std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o750)).unwrap();
    let before = old.metadata().unwrap().ino();
    ok(CP, &d, &["a", "b"], "");
    ok(CP, &d, &["a", "old"], "");
    assert_eq!(d.path().join("b").metadata().unwrap().mode() & 0o777, 0o750);
    assert_eq!(d.read("b"), "contents");
    assert_eq!(d.read("old"), "contents");
    assert_eq!(old.metadata().unwrap().ino(), before);
}

#[test]
fn cp_copies_no_device() {
    let d = Dir::new();
    let r = run(CP, &d, &["/dev/null", "a"], "");
    assert_eq!(r.code, 1);
    assert!(!d.path().join("a").exists());
}
