//! `tr`.

mod common;
use common::{Dir, ok, run};

const TR: &str = env!("CARGO_BIN_EXE_tr");

#[test]
fn tr_help_and_usage() {
    common::help_and_usage(TR, "tr");
    let d = Dir::new();
    for args in [&[][..], &["abc"], &["-d"], &["z-a", "x"]] {
        let r = run(TR, &d, args, "");
        assert_eq!(r.code, 2, "{args:?}: {r:?}");
    }
}

#[test]
fn tr_translates_ranges_and_classes() {
    let d = Dir::new();
    assert_eq!(
        ok(TR, &d, &["a-z", "A-Z"], "Hello, world\n"),
        "HELLO, WORLD\n"
    );
    assert_eq!(
        ok(TR, &d, &["[:upper:]", "[:lower:]"], "ABC def\n"),
        "abc def\n"
    );
    // SET2 shorter than SET1: its last byte repeats.
    assert_eq!(ok(TR, &d, &["abc", "x"], "aabbcd"), "xxxxxd");
    assert_eq!(ok(TR, &d, &["\\n", " "], "a\nb\n"), "a b ");
}

#[test]
fn tr_delete_and_squeeze() {
    let d = Dir::new();
    assert_eq!(ok(TR, &d, &["-d", "[:digit:]"], "a1b22c\n"), "abc\n");
    assert_eq!(ok(TR, &d, &["-s", " "], "a   b  c\n"), "a b c\n");
    assert_eq!(ok(TR, &d, &["-s", "a-z", "A-Z"], "aabbcc dd\n"), "ABC D\n");
    assert_eq!(ok(TR, &d, &["-ds", "0-9", " "], "a1  2 b\n"), "a b\n");
    // `-ds` deletes SET1 and squeezes SET2: it needs both (Task 5 M8).
    let r = common::run(TR, &d, &["-ds", "0-9"], "a1  2 b\n");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("tr: "), "{r:?}");
    assert!(r.stdout.is_empty(), "{r:?}");
}

/// Plan 7e Task 5 (ruling T5-I2): `tr` passes what it read on before its input ends.
#[test]
fn tr_passes_a_line_on_before_its_input_ends() {
    let got = common::first_line_while_open(TR, &["a-z", "A-Z"], "abc\n");
    assert_eq!(got.as_deref(), Some("ABC"));
}
