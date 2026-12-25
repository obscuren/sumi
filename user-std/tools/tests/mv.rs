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

/// Within one volume. That it is the same on the way to another one is tested in `moving`.
#[test]
fn mv_replaces_a_file_and_no_folder_with_something_in_it() {
    let d = Dir::new();
    d.file("a", "A");
    d.file("b", "older");
    ok(MV, &d, &["a", "b"], "");
    assert_eq!(d.read("b"), "A");
    d.file("t/x", "X");
    d.file("dest/t/y", "Y");
    let r = run(MV, &d, &["t", "dest"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "mv: t: not empty\n"));
    assert_eq!(
        (d.read("t/x"), d.read("dest/t/y")),
        ("X".into(), "Y".into())
    );
    // An empty one is replaced.
    d.folder("into/t");
    ok(MV, &d, &["t", "into"], "");
    assert_eq!(d.read("into/t/x"), "X");
}

/// `/dev` is another volume, where this user can make nothing. So each move is tried as a copy, is
/// told, and the next one is tried too.
#[cfg(target_os = "macos")]
#[test]
fn mv_to_another_volume_tells_what_stayed() {
    let d = Dir::new();
    d.file("a", "A");
    d.file("b", "B");
    let name = d.path().file_name().unwrap().to_str().unwrap();
    let to = format!("/dev/{name}");
    let r = run(MV, &d, &["a", &to], "");
    let said = format!("mv: {to}: permission denied\n");
    assert_eq!((r.code, r.stderr, r.stdout), (1, said, String::new()));
    let r = run(MV, &d, &["a", "b", "/dev"], "");
    let said = "mv: /dev/a: permission denied\nmv: /dev/b: permission denied\n";
    assert_eq!((r.code, r.stderr.as_str()), (1, said));
    assert_eq!((d.read("a"), d.read("b")), ("A".into(), "B".into()));
}
