//! `touch`.

mod common;
use common::{Dir, ok, run};

const TOUCH: &str = env!("CARGO_BIN_EXE_touch");

#[test]
fn touch_help_and_usage() {
    common::help_and_usage(TOUCH, "touch");
    let d = Dir::new();
    assert_eq!(run(TOUCH, &d, &[], "").code, 2);
}

#[test]
fn touch_makes_missing_files_and_keeps_contents() {
    let d = Dir::new();
    d.file("kept", "data\n");
    ok(TOUCH, &d, &["new", "kept"], "");
    assert_eq!(d.read("new"), "");
    assert_eq!(d.read("kept"), "data\n");
    let r = run(TOUCH, &d, &["no/such/f"], "");
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "touch: no/such/f: not found\n")
    );
}
