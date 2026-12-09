//! `cut`.

mod common;
use common::{Dir, ok, run};

const CUT: &str = env!("CARGO_BIN_EXE_cut");

#[test]
fn cut_help_and_usage() {
    common::help_and_usage(CUT, "cut");
    let d = Dir::new();
    for args in [
        &[][..],
        &["-f", "1", "-c", "1"],
        &["-f", "0"],
        &["-f", "3-2"],
        &["-d", "ab", "-f", "1"],
    ] {
        let r = run(CUT, &d, args, "");
        assert_eq!(r.code, 2, "{args:?}: {r:?}");
    }
}

#[test]
fn cut_fields() {
    let d = Dir::new();
    let input = "a\tb\tc\td\nno tabs here\n";
    assert_eq!(ok(CUT, &d, &["-f", "2"], input), "b\nno tabs here\n");
    assert_eq!(
        ok(CUT, &d, &["-f", "1,3-"], input),
        "a\tc\td\nno tabs here\n"
    );
    assert_eq!(ok(CUT, &d, &["-f", "-2"], input), "a\tb\nno tabs here\n");
    assert_eq!(
        ok(
            CUT,
            &d,
            &["-d", ":", "-f", "1,7"],
            "root:x:0:0:root:/root:/bin/sh\n"
        ),
        "root:/bin/sh\n"
    );
    assert_eq!(ok(CUT, &d, &["-d,", "-f2"], "a,b\n"), "b\n");
}

#[test]
fn cut_characters() {
    let d = Dir::new();
    assert_eq!(ok(CUT, &d, &["-c", "2-4"], "abcdef\nxy\n"), "bcd\ny\n");
    assert_eq!(ok(CUT, &d, &["-c", "1,3"], "héllo\n"), "hl\n");
}

/// Plan 7e Task 5 (ruling T5-I2): `cut` writes a line before its input ends.
#[test]
fn cut_writes_a_line_before_its_input_ends() {
    let got = common::first_line_while_open(CUT, &["-f", "2"], "a\tb\tc\n");
    assert_eq!(got.as_deref(), Some("b"));
}
