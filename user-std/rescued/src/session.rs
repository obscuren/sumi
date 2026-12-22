//! The programs `rescued` starts (KuraFS 6J-6): where they lie in the boot module, their
//! arguments and their environment. Each runs as `rescued` itself, that is as the recovery
//! console's own unprivileged identity (6J-6b, owner ruling of 2026-12-19: its own
//! unprivileged account; the number is plan 6J-6b ruling 1, not yet seen by the owner:
//! `sumi_proto::rescue::RESCUE_UID` and `RESCUE_GID`, no other group), which `init` spawns
//! `rescued` as and which `rescued`, holding no identity authority, cannot leave
//! ([`is_rescue_identity`]: it checks at its start). The console's access is the physical
//! console's (contract "Entry and trust"). Each gets the console's session connection and job,
//! a job handle without `APP`, the view of [`crate::view`], and no log handle.

use sumi_abi::Stamp;
use sumi_config::RESCUE_POOL;
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID, RESCUE_USER};

use crate::gate::Program;

/// Only the foreground menu can receive the unmounted install endpoint.
/// The shell, a lost handoff, a second console or an unavailable control
/// channel cannot inherit it, even if an old banner mentioned a disk.
pub fn offer_install(program: Program, console: u8, control: bool) -> bool {
    use sumi_rescue::{Access, Cause};
    control
        && console == 1
        && matches!(
            program,
            Program::Menu(Cause::Asked | Cause::Blank, Access::NoPool)
        )
}

#[test]
fn installer_is_local_and_never_part_of_a_shell_view() {
    use sumi_rescue::{Access, Cause};
    let m = Program::Menu(Cause::Asked, Access::NoPool);
    assert!(offer_install(m, 1, true));
    assert!(!offer_install(m, 1, false));
    assert!(!offer_install(m, 2, true));
    for a in Access::ALL {
        assert!(!offer_install(Program::Shell(Some(a)), 1, true));
        assert_eq!(
            offer_install(Program::Menu(Cause::Blank, a), 1, true),
            a == Access::NoPool
        );
        assert!(!offer_install(Program::Menu(Cause::Damaged, a), 1, true));
    }
}

/// The menu program (6J-7).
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

/// Check the kernel stamp before serving a console. Each child inherits the whole
/// identity, including supplementary groups. The count is authoritative even when
/// all group numbers are zero (group zero itself would confer membership).
pub fn is_rescue_identity(me: &Stamp) -> bool {
    me.uid == RESCUE_UID && me.gid == RESCUE_GID && me.ngroups == 0
}

/// The working directory: `/tmp` when the view keeps it, else `/boot`.
pub fn directory(kept: &[String]) -> &'static str {
    if kept.iter().any(|k| k == "/tmp") {
        "/tmp"
    } else {
        "/boot"
    }
}

/// The environment uses the paths actually kept at launch. When the report
/// allows reads but the view has no tree, the menu must explain the restriction
/// independently of the original report in its arguments. The environment
/// conveys no authority. The namespace enforces the restriction for both programs.
pub fn environment(
    tty_job: u32,
    zone: &str,
    program: Program,
    kept: &[String],
) -> Vec<(&'static str, String)> {
    let mut env = vec![
        ("HOME", directory(kept).into()),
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
    ];
    if program.access().is_some_and(|a| a.no_read().is_none())
        && !crate::view::pool_paths()
            .iter()
            .any(|path| kept.contains(path))
    {
        env.push(("SUMI_RESCUE_NO_POOL", "1".into()));
    }
    env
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
        let env = environment(3, "UTC0", Program::Shell(None), &["/tmp".into()]);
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

    #[test]
    fn a_missing_tree_is_distinct_from_a_storage_refusal() {
        let missing = |program, kept: &[String]| {
            environment(1, "UTC0", program, kept).contains(&("SUMI_RESCUE_NO_POOL", "1".into()))
        };
        for access in Access::ALL {
            for program in [
                Program::Menu(Cause::Asked, access),
                Program::Shell(Some(access)),
            ] {
                assert_eq!(
                    missing(program, &["/boot".into()]),
                    access.no_read().is_none()
                );
                assert!(!missing(program, &["/pool/home".into()]));
            }
        }
        assert!(!missing(Program::Shell(None), &[]));
        assert!(!missing(
            Program::Menu(Cause::Damaged, Access::Admitted),
            &[]
        ));
    }

    /// 6J-6b: programs start only as the recovery console's identity, never root's, never an
    /// account's (a uid of 1000 or more), never with another group.
    #[test]
    fn only_the_rescue_identity_starts_programs() {
        let rescue = Stamp {
            uid: RESCUE_UID,
            gid: RESCUE_GID,
            ..Default::default()
        };
        assert!(is_rescue_identity(&rescue));
        assert_ne!(rescue.uid, 0);
        assert!(rescue.uid < 1000, "a system uid, never an account's");
        for (uid, gid) in [
            (0, 0),
            (0, RESCUE_GID),
            (RESCUE_UID, 0),
            (RESCUE_UID, 10),
            (1000, 1000),
            (RESCUE_UID + 1, RESCUE_GID),
            (65534, 65534),
        ] {
            assert!(
                !is_rescue_identity(&Stamp { uid, gid, ..rescue }),
                "{uid} {gid}"
            );
        }
    }

    #[test]
    fn refuses_supplementary_groups_even_with_the_rescue_uid_and_gid() {
        let mut me = Stamp {
            uid: RESCUE_UID,
            gid: RESCUE_GID,
            ngroups: 1,
            ..Default::default()
        };
        // Group zero is a real supplementary group even though all entries are zero.
        assert!(!is_rescue_identity(&me));
        me.groups[0] = RESCUE_GID;
        assert!(!is_rescue_identity(&me));
        me.groups[0] = 100;
        assert!(!is_rescue_identity(&me));
        me.ngroups = u32::MAX;
        assert!(!is_rescue_identity(&me));
    }
}
