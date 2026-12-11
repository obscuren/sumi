//! `chmod` (phase 7.8 Task 5): the mode's two forms, and the tool against a folder of the Mac.

mod common;
use common::{Dir, ok, run};
use tools::system::chmod_mode;

const CHMOD: &str = env!("CARGO_BIN_EXE_chmod");

/// Octal (up to four digits, at most `7777`) and the symbolic clauses `[ugoa]*[+-=][rwx]*`,
/// comma-separated; no `who` is `a`. Anything else is refused with its reason.
#[test]
fn chmod_mode_parses() {
    assert_eq!(chmod_mode("755", 0o644), Ok(0o755));
    assert_eq!(chmod_mode("0644", 0o777), Ok(0o644));
    assert_eq!(chmod_mode("7777", 0), Ok(0o7777));
    assert_eq!(chmod_mode("1777", 0o755), Ok(0o1777));
    assert_eq!(chmod_mode("+x", 0o644), Ok(0o755));
    assert_eq!(chmod_mode("-x", 0o755), Ok(0o644));
    assert_eq!(chmod_mode("u+x", 0o644), Ok(0o744));
    assert_eq!(chmod_mode("go-w", 0o666), Ok(0o644));
    assert_eq!(chmod_mode("a=r", 0o755), Ok(0o444));
    assert_eq!(chmod_mode("u=rwx,go=rx", 0o600), Ok(0o755));
    assert_eq!(chmod_mode("ug+rw,o-r", 0o604), Ok(0o660));
    // `=` with no bits clears those classes; the sticky bit is kept by every clause.
    assert_eq!(chmod_mode("o=", 0o1757), Ok(0o1750));
    assert_eq!(chmod_mode("+x", 0o1666), Ok(0o1777));
    // A repeated class, and a clause that changes nothing.
    assert_eq!(chmod_mode("uu+x", 0o600), Ok(0o700));
    assert_eq!(chmod_mode("u+", 0o600), Ok(0o600));
    for bad in [
        "8", "77777", "u+z", "", "x", "u", "+x,", ",+x", "a+x-w", "z+x", "9", "-1", "0o755",
    ] {
        let refused = chmod_mode(bad, 0o644);
        assert!(refused.is_err(), "{bad:?} gave {refused:?}");
        assert_eq!(refused, Err(format!("invalid mode: {bad}")), "{bad:?}");
    }
}

#[test]
fn chmod_help_and_usage() {
    common::help_and_usage(CHMOD, "chmod");
    let d = Dir::new();
    // No operand, and a mode without a file: usage errors.
    let r = run(CHMOD, &d, &[], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("chmod: missing MODE\n"), "{r:?}");
    let r = run(CHMOD, &d, &["+x"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("chmod: missing FILE\n"), "{r:?}");
    d.file("f", "");
    let r = run(CHMOD, &d, &["u+z", "f"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("chmod: invalid mode: u+z\n"), "{r:?}");
}

/// The mode of `name` in `d`.
fn mode_of(d: &Dir, name: &str) -> u32 {
    tools::platform::mode(&std::fs::metadata(d.path().join(name)).unwrap())
}

#[test]
fn chmod_sets_the_mode() {
    let d = Dir::new();
    d.file("f", "data");
    d.file("g", "data");
    ok(CHMOD, &d, &["644", "f", "g"], "");
    assert_eq!((mode_of(&d, "f"), mode_of(&d, "g")), (0o644, 0o644));
    ok(CHMOD, &d, &["+x", "f"], "");
    assert_eq!((mode_of(&d, "f"), mode_of(&d, "g")), (0o755, 0o644));
    // A mode that starts with `-` is the mode, not an option.
    ok(CHMOD, &d, &["-x", "f"], "");
    assert_eq!(mode_of(&d, "f"), 0o644);
    ok(CHMOD, &d, &["u=rwx,go=", "f"], "");
    assert_eq!(mode_of(&d, "f"), 0o700);
    // Each file from its own mode.
    ok(CHMOD, &d, &["go+r", "f", "g"], "");
    assert_eq!((mode_of(&d, "f"), mode_of(&d, "g")), (0o744, 0o644));
    // A missing file is reported, the others are done, and the status is 1.
    let r = run(CHMOD, &d, &["600", "missing", "g"], "");
    assert_eq!(
        (r.code, r.stderr.as_str()),
        (1, "chmod: missing: not found\n")
    );
    assert_eq!(mode_of(&d, "g"), 0o600);
    let r = run(CHMOD, &d, &["+x", "f2"], "");
    assert_eq!((r.code, r.stderr.as_str()), (1, "chmod: f2: not found\n"));
}
