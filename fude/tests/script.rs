//! `fude FILE [ARGS...]` runs a script (plan 7e Task 3, ruling L10's `fude script.sh < input`):
//! its builtins read the shell's stdin, one offset for all, and its arguments are `$1`....

use std::io::Write as _;
use std::process::{Command, Stdio};

#[test]
fn fude_runs_a_script_file_with_its_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("s.sh");
    std::fs::write(&script, "read a; read b; echo \"$a $b $1\"\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fude"))
        .arg(&script)
        .arg("three")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"1\n2\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1 2 three\n");
}

#[test]
fn an_option_other_than_c_is_refused() {
    let out = Command::new(env!("CARGO_BIN_EXE_fude"))
        .arg("-x")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}
