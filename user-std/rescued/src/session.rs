//! The programs `rescued` starts (KuraFS 6J-6): where they lie in the boot module, their
//! arguments and their environment. Each runs as `rescued` itself (no identity authority: the
//! console's access is the physical console's, contract "Entry and trust"), with the console's
//! session connection and job, a job handle without `APP`, the view of [`crate::view`], and no
//! log handle.

use sumi_config::RESCUE_POOL;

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
        ("USER", "root".into()),
        ("LOGNAME", "root".into()),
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
        assert_eq!(directory(&["/boot".into(), "/tmp".into()]), "/tmp");
        assert_eq!(directory(&["/boot".into()]), "/boot");
    }
}
