//! `grep`.

mod common;
use common::{Dir, ok, run};

const GREP: &str = env!("CARGO_BIN_EXE_grep");

const TEXT: &str = "apple\nBanana\ncherry\napple pie\ndate\n";

#[test]
fn grep_help_and_usage() {
    common::help_and_usage(GREP, "grep");
    let d = Dir::new();
    let r = run(GREP, &d, &[], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("grep: missing PATTERN\n"), "{r:?}");
}

#[test]
fn grep_writes_matching_lines() {
    let d = Dir::new();
    assert_eq!(ok(GREP, &d, &["apple"], TEXT), "apple\napple pie\n");
    assert_eq!(ok(GREP, &d, &["^[bc]"], TEXT), "cherry\n");
}

#[test]
fn grep_dash_v_count() {
    let d = Dir::new();
    assert_eq!(
        ok(GREP, &d, &["-v", "apple"], TEXT),
        "Banana\ncherry\ndate\n"
    );
    assert_eq!(ok(GREP, &d, &["-c", "apple"], TEXT), "2\n");
    assert_eq!(ok(GREP, &d, &["-vc", "apple"], TEXT), "3\n");
}

#[test]
fn grep_dash_i_and_dash_n() {
    let d = Dir::new();
    assert_eq!(ok(GREP, &d, &["-i", "banana"], TEXT), "Banana\n");
    assert_eq!(ok(GREP, &d, &["-n", "a"], "x\nab\ny\nca\n"), "2:ab\n4:ca\n");
}

#[test]
fn grep_basic_extended_and_fixed() {
    let d = Dir::new();
    // Basic: `+`, `?`, `|`, `(`, `)` are plain characters; `\+` and `\|` are operators.
    assert_eq!(ok(GREP, &d, &["a+"], "aa\na+\n"), "a+\n");
    assert_eq!(ok(GREP, &d, &["a\\+"], "aa\nb\n"), "aa\n");
    assert_eq!(ok(GREP, &d, &["x\\|y"], "x\ny\nz\n"), "x\ny\n");
    // Basic: a `*` that starts the expression, or follows a leading `^`, `\(` or `\|`, is a
    // plain `*` (Task 5 M7); elsewhere it repeats.
    assert_eq!(ok(GREP, &d, &["*x"], "a*x\nax\n"), "a*x\n");
    assert_eq!(ok(GREP, &d, &["^*x"], "*x\nx\n"), "*x\n");
    assert_eq!(ok(GREP, &d, &["a\\(*b\\)"], "a*b\nab\n"), "a*b\n");
    assert_eq!(ok(GREP, &d, &["q\\|*z"], "*z\nz\nq\n"), "*z\nq\n");
    assert_eq!(ok(GREP, &d, &["ab*c"], "ac\nabbc\na*c\n"), "ac\nabbc\n");
    // Extended: they are operators.
    assert_eq!(ok(GREP, &d, &["-E", "a+$"], "aa\na+\n"), "aa\n");
    assert_eq!(ok(GREP, &d, &["-E", "(x|y)z"], "xz\nyz\nz\n"), "xz\nyz\n");
    // Fixed: nothing is an operator.
    assert_eq!(ok(GREP, &d, &["-F", "a.c"], "abc\na.c\n"), "a.c\n");
    // A bad pattern is a usage error.
    let r = run(GREP, &d, &["-E", "("], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("grep: "), "{r:?}");
}

#[test]
fn grep_exit_status_and_quiet() {
    let d = Dir::new();
    let r = run(GREP, &d, &["zzz"], TEXT);
    assert_eq!((r.code, r.stdout.as_str()), (1, ""));
    let r = run(GREP, &d, &["-q", "cherry"], TEXT);
    assert_eq!((r.code, r.stdout.as_str()), (0, ""));
    let r = run(GREP, &d, &["-q", "zzz"], TEXT);
    assert_eq!((r.code, r.stdout.as_str()), (1, ""));
}

#[test]
fn grep_several_files_and_folders() {
    let d = Dir::new();
    d.file("a", "hit one\nmiss\n");
    d.file("b", "hit two\n");
    d.file("t/c", "deep hit\n");
    d.file("t/u/e", "hit deeper\nhit again\n");
    assert_eq!(
        ok(GREP, &d, &["hit", "a", "b"], ""),
        "a:hit one\nb:hit two\n"
    );
    assert_eq!(ok(GREP, &d, &["-c", "hit", "a", "b"], ""), "a:1\nb:1\n");
    assert_eq!(
        ok(GREP, &d, &["-rn", "hit", "t"], ""),
        "t/c:1:deep hit\nt/u/e:1:hit deeper\nt/u/e:2:hit again\n"
    );
    // A folder without -r is reported; a missing file is trouble: 2, even with a match.
    let r = run(GREP, &d, &["hit", "t", "nope", "a"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert_eq!(r.stderr, "grep: t: is a directory\ngrep: nope: not found\n");
    assert_eq!(r.stdout, "a:hit one\n");
}

/// Phase 7.6 Task 6: patterns know Unicode (`regex`'s `unicode-perl` and `unicode-case`): `.`
/// is one character, `\w` and `-i` go beyond ASCII; lines that are not UTF-8 are still
/// searched as bytes. (The other Unicode classes, `\p{L}`, are not built in.)
#[test]
fn grep_matches_beyond_ascii() {
    let d = Dir::new();
    assert_eq!(ok(GREP, &d, &["-i", "HÉ"], "hé\nhÉ\nhe\n"), "hé\nhÉ\n");
    assert_eq!(ok(GREP, &d, &["-i", "é"], "É\ne\n"), "É\n");
    assert_eq!(
        ok(GREP, &d, &["-E", "^\\w+$"], "abc_1\nab c\nüber\n"),
        "abc_1\nüber\n"
    );
    assert_eq!(ok(GREP, &d, &["é"], "café\ncafe\n"), "café\n");
    // `.` is one character, not one byte of it.
    assert_eq!(
        ok(GREP, &d, &["caf.$"], "café\ncafe\ncaf\n"),
        "café\ncafe\n"
    );
    assert_eq!(ok(GREP, &d, &["^.$"], "é\nab\n"), "é\n");
    // A class the Unicode tables built in do not hold is refused with the regex's error.
    let r = run(GREP, &d, &["\\p{L}", "-"], "x\n");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.stderr.starts_with("grep: regex parse error:"), "{r:?}");
    // That error has lines of its own. The pattern in it cannot control the terminal.
    let r = run(GREP, &d, &["-E", "\x1b[2J(", "-"], "x\n");
    assert!(
        r.stderr
            .starts_with("grep: regex parse error:\n    \\u{1b}[2J(\n"),
        "{r:?}"
    );
    // A NUL is searched past.
    let r = common::run(GREP, &d, &["-c", "x"], "a\u{0}x\n");
    assert_eq!(r.stdout, "1\n");
    // Lines that are not UTF-8 are searched and written as they are (Task 5 M6: real
    // non-UTF-8 bytes, from a file).
    std::fs::write(d.path().join("raw"), b"a\xffx\nb\xfe\n").unwrap();
    let out = std::process::Command::new(GREP)
        .args(["x", "raw"])
        .current_dir(d.path())
        .output()
        .unwrap();
    assert_eq!(
        (out.status.code(), out.stdout),
        (Some(0), b"a\xffx\n".to_vec())
    );
    let r = common::run(GREP, &d, &["-c", "b", "raw"], "");
    assert_eq!(r.stdout, "1\n");
}

/// Plan 7e Task 5 (ruling T5-I2): `grep` writes a matching line before its input ends.
#[test]
fn grep_writes_a_match_before_its_input_ends() {
    let got = common::first_line_while_open(GREP, &["a"], "b\na\n");
    assert_eq!(got.as_deref(), Some("a"));
    let got = common::first_line_while_open(GREP, &["-n", "x"], "a\nx\n");
    assert_eq!(got.as_deref(), Some("2:x"));
}

/// Plan 7e Task 5 (ruling T5-I2): `yes | grep -q y` ends, at the first match, and reads a
/// line at a time (`-v` and `-c` never end on endless input, so neither may grow without end:
/// this one ends).
#[test]
fn grep_dash_q_ends_on_endless_input() {
    assert_eq!(
        common::code_on_endless_input(GREP, &["-q", "y"], "y\n"),
        Some(0)
    );
    assert_eq!(
        common::code_on_endless_input(GREP, &["-q", "z"], "n\nz\n"),
        Some(0)
    );
}
