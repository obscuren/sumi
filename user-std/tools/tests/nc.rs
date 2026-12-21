//! `nc`'s command line. What it does with one is host-tested in the library (`tools::nc`).

mod common;
use common::{Dir, run};

const NC: &str = env!("CARGO_BIN_EXE_nc");

#[test]
fn nc_help_and_usage() {
    common::help_and_usage(NC, "nc");
    let r = run(NC, &Dir::new(), &["-l", "20-25"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr
            .starts_with("nc: 20-25: one port at a time, not a range\n"),
        "{r:?}"
    );
}
