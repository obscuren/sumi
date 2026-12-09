//! `env`.

mod common;
use common::{Dir, ok, run};

const ENV: &str = env!("CARGO_BIN_EXE_env");

#[test]
fn env_help_and_usage() {
    common::help_and_usage(ENV, "env");
}

/// Without a command it prints the environment, a `NAME=value` a line, with the changes.
#[test]
fn env_prints_the_environment_with_changes() {
    let d = Dir::new();
    let out = ok(ENV, &d, &["SUMI_A=1", "SUMI_B=x=y"], "");
    assert!(out.lines().any(|l| l == "SUMI_A=1"), "{out}");
    assert!(out.lines().any(|l| l == "SUMI_B=x=y"), "{out}");
    assert!(out.lines().any(|l| l.starts_with("PATH=")), "{out}");
    let out = ok(ENV, &d, &["-i", "SUMI_A=1"], "");
    assert_eq!(out, "SUMI_A=1\n");
    let out = ok(ENV, &d, &["-u", "PATH"], "");
    assert!(!out.lines().any(|l| l.starts_with("PATH=")), "{out}");
}

/// Ruling T5-C7: everything from the command on is the command's, its flags included; its
/// status is `env`'s.
#[test]
fn env_runs_a_command_with_its_flags() {
    let d = Dir::new();
    let out = ok(ENV, &d, &["SUMI_C=3", ENV, "-u", "PATH"], "");
    assert!(out.lines().any(|l| l == "SUMI_C=3"), "{out}");
    assert!(!out.lines().any(|l| l.starts_with("PATH=")), "{out}");
    let r = run(ENV, &d, &["/bin/sh", "-c", "exit 7"], "");
    assert_eq!(r.code, 7, "{r:?}");
}

/// A command that cannot start: 127 if it is not there, 126 otherwise, with the reason.
#[test]
fn env_reports_a_command_that_cannot_start() {
    let d = Dir::new();
    let r = run(ENV, &d, &["no-such-program-here"], "");
    assert_eq!(r.code, 127, "{r:?}");
    assert_eq!(r.stderr, "env: no-such-program-here: not found\n");
    d.file("plain", "not a program");
    let r = run(ENV, &d, &["./plain"], "");
    assert_eq!(r.code, 126, "{r:?}");
    assert_eq!(r.stderr, "env: ./plain: permission denied\n");
}
