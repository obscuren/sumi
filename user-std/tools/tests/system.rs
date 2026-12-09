//! `uptime`, `clear`, `reset`, and Sumi's own `devctl`, `passwd` and `sudo` (which need Sumi's
//! services: on the Mac they only parse their command lines).

mod common;
use common::{Dir, ok, run};
use std::time::Duration;
use tools::system::uptime_line;

const UPTIME: &str = env!("CARGO_BIN_EXE_uptime");
const CLEAR: &str = env!("CARGO_BIN_EXE_clear");
const RESET: &str = env!("CARGO_BIN_EXE_reset");
const DEVCTL: &str = env!("CARGO_BIN_EXE_devctl");
const PASSWD: &str = env!("CARGO_BIN_EXE_passwd");
const SUDO: &str = env!("CARGO_BIN_EXE_sudo");

#[test]
fn system_tools_help_and_usage() {
    for (bin, name) in [
        (UPTIME, "uptime"),
        (CLEAR, "clear"),
        (RESET, "reset"),
        (DEVCTL, "devctl"),
        (PASSWD, "passwd"),
        (SUDO, "sudo"),
    ] {
        common::help_and_usage(bin, name);
    }
}

/// The wall time in UTC, then the time since boot; days when there are any.
#[test]
fn uptime_format() {
    // 2026-12-07 14:03:07 UTC, a Monday.
    let wall = Duration::from_secs(1_796_652_187);
    assert_eq!(
        uptime_line(wall, Some(Duration::from_secs(83))),
        "Mon 7 Dec 2026 14:03:07 UTC, up 0:01:23"
    );
    assert_eq!(
        uptime_line(
            Duration::from_secs(83),
            Some(Duration::from_secs(2 * 86_400 + 3 * 3600 + 4 * 60 + 5))
        ),
        "Thu 1 Jan 1970 00:01:23 UTC, up 2 days, 3:04:05"
    );
    assert_eq!(
        uptime_line(Duration::ZERO, Some(Duration::from_secs(86_400))),
        "Thu 1 Jan 1970 00:00:00 UTC, up 1 day, 0:00:00"
    );
    assert_eq!(
        uptime_line(Duration::ZERO, None),
        "Thu 1 Jan 1970 00:00:00 UTC, up unknown"
    );
}

/// `clear` writes the screen's home, erase and erase-scrollback codes; `reset` the terminal's
/// full reset (on Sumi it also puts its job connection back to cooked modes).
#[test]
fn clear_and_reset_write_their_codes() {
    let d = Dir::new();
    assert_eq!(ok(CLEAR, &d, &[], ""), "\x1b[H\x1b[2J\x1b[3J");
    assert_eq!(ok(RESET, &d, &[], ""), "\x1bc");
    for bin in [UPTIME, CLEAR, RESET] {
        assert_eq!(run(bin, &d, &["x"], "").code, 2);
    }
}

/// Their operands are checked before anything is asked of Sumi's services.
#[test]
fn devctl_passwd_sudo_check_their_operands() {
    let d = Dir::new();
    for (bin, args, what) in [
        (DEVCTL, &[][..], "devctl: list or restart NAME\n"),
        (DEVCTL, &["restart"][..], "devctl: list or restart NAME\n"),
        (DEVCTL, &["list", "x"][..], "devctl: list or restart NAME\n"),
        (PASSWD, &["a", "b"][..], "passwd: too many operands\n"),
        (SUDO, &[][..], "sudo: missing operand\n"),
    ] {
        let r = run(bin, &d, args, "");
        assert_eq!(r.code, 2, "{args:?}: {r:?}");
        assert!(r.stderr.starts_with(what), "{args:?}: {r:?}");
    }
    // `sudo`'s own flags end at its program: the program's are its own.
    let r = run(SUDO, &d, &["ls", "--no-such-flag"], "");
    assert_ne!(r.code, 2, "{r:?}");
}
