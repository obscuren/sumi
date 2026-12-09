//! `tee`.

mod common;
use common::{Dir, ok, run};

const TEE: &str = env!("CARGO_BIN_EXE_tee");

#[test]
fn tee_help_and_usage() {
    common::help_and_usage(TEE, "tee");
}

#[test]
fn tee_copies_to_standard_output_and_files() {
    let d = Dir::new();
    d.file("b", "old\n");
    assert_eq!(ok(TEE, &d, &["a", "b"], "new\n"), "new\n");
    assert_eq!(d.read("a"), "new\n");
    assert_eq!(d.read("b"), "new\n");
}

#[test]
fn tee_dash_a_appends() {
    let d = Dir::new();
    d.file("b", "old\n");
    assert_eq!(ok(TEE, &d, &["-a", "b"], "new\n"), "new\n");
    assert_eq!(d.read("b"), "old\nnew\n");
}

#[test]
fn tee_reports_a_file_it_cannot_open_and_goes_on() {
    let d = Dir::new();
    let r = run(TEE, &d, &["no/such/x", "ok"], "data\n");
    assert_eq!(r.code, 1, "{r:?}");
    assert_eq!(r.stderr, "tee: no/such/x: not found\n");
    assert_eq!(r.stdout, "data\n");
    assert_eq!(d.read("ok"), "data\n");
}
