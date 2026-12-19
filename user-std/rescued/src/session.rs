//! The programs `rescued` starts (KuraFS 6J-6): where they lie in the boot module, their
//! arguments and their environment. Each runs as `rescued` itself, that is as the recovery
//! console's own unprivileged identity (6J-6b, owner ruling of 2026-12-19: its own
//! unprivileged account; the number is plan 6J-6b ruling 1, not yet seen by the owner:
//! `sumi_proto::rescue::RESCUE_UID` and `RESCUE_GID`, no other group), which `init` spawns
//! `rescued` as and which `rescued`, holding no identity authority, cannot leave
//! ([`is_rescue_identity`]: it checks at its start). The console's access is the physical
//! console's (contract "Entry and trust"). Each gets the console's session connection and job,
//! a job handle without `APP`, the view of [`crate::view`], and no log handle.

use sumi_config::RESCUE_POOL;
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID, RESCUE_USER};

use crate::gate::Program;

/// The menu program (6J-7; a placeholder in 6J-6).
pub const MENU: &str = "/boot/bin/rescue";
/// The recovery shell: Fude from the boot module (owner ruling Q7).
pub const SHELL: &str = "/boot/bin/fude";
/// Where the shell looks for commands: the boot module alone (no installed programs).
pub const PATH: &str = "/boot/bin";

/// The path and the arguments (after its own name) of `program`.
pub fn command(program: Program) -> (&'static str, Vec<&'static str>) {
    match program {
        Program::Menu(cause, access) => (MENU, vec![cause.name(), access.name()]),
        Program::Shell(_) => (SHELL, Vec::new()),
    }
}

/// Whether `rescued` acting as `uid` and `gid` may start programs (6J-6b): only as the
/// recovery console's own identity, which owns nothing on the pool. Anything else, root
/// included, means `init` did not spawn it with `identity = rescue`: it then starts nothing and
/// exits, so the console is never served as another identity.
pub fn is_rescue_identity(uid: u32, gid: u32) -> bool {
    uid == RESCUE_UID && gid == RESCUE_GID
}

/// The working directory: `/tmp` when the view keeps it, else `/boot`.
pub fn directory(kept: &[String]) -> &'static str {
    if kept.iter().any(|k| k == "/tmp") {
        "/tmp"
    } else {
        "/boot"
    }
}

/// The environment of a program on the console job `tty_job`, with the time zone `zone`
/// (`console.conf`'s, from `/boot`) and `home` its working directory.
pub fn environment(tty_job: u32, zone: &str, home: &str) -> Vec<(&'static str, String)> {
    vec![
        ("HOME", home.into()),
        ("USER", RESCUE_USER.into()),
        ("LOGNAME", RESCUE_USER.into()),
        ("SHELL", SHELL.into()),
        ("PATH", PATH.into()),
        ("TERM", "xterm-256color".into()),
        ("COLORTERM", "truecolor".into()),
        ("SUMI_TTY_JOB", tty_job.to_string()),
        ("TZ", zone.into()),
        // Where the read-only pool is, for the shell's user and the menu.
        ("SUMI_RESCUE_POOL", RESCUE_POOL.into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_rescue::{Access, Cause};

    #[test]
    fn the_menu_gets_the_cause_and_access_by_name() {
        assert_eq!(
            command(Program::Menu(Cause::AccountsMissing, Access::ReadOnly)),
            (MENU, vec!["AccountsMissing", "ReadOnly"])
        );
        assert_eq!(
            command(Program::Shell(Some(Access::Admitted))),
            (SHELL, vec![])
        );
        assert_eq!(command(Program::Shell(None)), (SHELL, vec![]));
        assert!(MENU.starts_with("/boot/bin/") && SHELL.starts_with("/boot/bin/"));
    }

    #[test]
    fn the_environment_names_the_boot_module_alone() {
        let env = environment(3, "UTC0", "/tmp");
        let get = |k: &str| {
            env.iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("PATH"), Some("/boot/bin"));
        assert_eq!(get("SHELL"), Some("/boot/bin/fude"));
        assert_eq!(get("HOME"), Some("/tmp"));
        assert_eq!(get("SUMI_TTY_JOB"), Some("3"));
        assert_eq!(get("TZ"), Some("UTC0"));
        assert_eq!(get("EDITOR"), None);
        // 6J-6b: the console's own name, never root's.
        assert_eq!(get("USER"), Some("rescue"));
        assert_eq!(get("LOGNAME"), Some("rescue"));
        assert_eq!(directory(&["/boot".into(), "/tmp".into()]), "/tmp");
        assert_eq!(directory(&["/boot".into()]), "/boot");
    }

    /// 6J-6b: programs start only as the recovery console's identity, never root's, never an
    /// account's (a uid of 1000 or more), never with another group.
    #[test]
    fn only_the_rescue_identity_starts_programs() {
        assert!(is_rescue_identity(RESCUE_UID, RESCUE_GID));
        assert_ne!(RESCUE_UID, 0);
        assert!(RESCUE_UID < 1000, "a system uid, never an account's");
        for (uid, gid) in [
            (0, 0),
            (0, RESCUE_GID),
            (RESCUE_UID, 0),
            (RESCUE_UID, 10),
            (1000, 1000),
            (RESCUE_UID + 1, RESCUE_GID),
            (65534, 65534),
        ] {
            assert!(!is_rescue_identity(uid, gid), "{uid} {gid}");
        }
    }
}
