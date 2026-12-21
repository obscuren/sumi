//! `host`'s command line. What it prints is host-tested in the library (`tools::host`).

mod common;
use common::{Dir, run};

const HOST: &str = env!("CARGO_BIN_EXE_host");

#[test]
fn host_help_and_usage() {
    common::help_and_usage(HOST, "host");
    let r = run(HOST, &Dir::new(), &["10.0.2.2"], "");
    assert_eq!(r.code, 2, "{r:?}");
}
