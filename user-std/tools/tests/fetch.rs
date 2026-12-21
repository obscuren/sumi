//! `fetch`'s command line. What it does with one is host-tested in the library (`tools::fetch`
//! and `tools::http`).

mod common;
use common::{Dir, run};

const FETCH: &str = env!("CARGO_BIN_EXE_fetch");

#[test]
fn fetch_help_and_usage() {
    common::help_and_usage(FETCH, "fetch");
    let r = run(FETCH, &Dir::new(), &["-T", "0", "http://a/"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr.starts_with("fetch: invalid timeout: '0'\nUsage: "),
        "{r:?}"
    );
}
