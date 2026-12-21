//! `ping`'s command line as a person meets it: BSD's exit codes, which are not the other
//! tools'. What it does with one is host-tested in the library (`tools::ping`).

mod common;
use common::{Dir, ok, run};

const PING: &str = env!("CARGO_BIN_EXE_ping");

#[test]
fn ping_help_and_usage() {
    let dir = Dir::new();
    let help = ok(PING, &dir, &["--help"], "");
    assert!(help.starts_with("Usage: ping [OPTION]... HOST\n"), "{help}");
    for (args, why) in [
        (&["-f", "h"][..], "unknown option -f"),
        (
            &["-c", "0", "h"],
            "invalid count of packets to transmit: '0'",
        ),
        (&[], "missing host"),
    ] {
        let r = run(PING, &dir, args, "");
        assert_eq!((r.code, r.stdout.as_str()), (64, ""), "{r:?}");
        assert_eq!(
            r.stderr,
            format!("ping: {why}\nUsage: ping [OPTION]... HOST\nTry 'ping --help' for more.\n")
        );
    }
}
