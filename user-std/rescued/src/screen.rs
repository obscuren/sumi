//! The banner each console shows when it hands its session over (KuraFS 6J-6; contract "Menu
//! and confirmation": "Show cause, device, pool, access mode"): the title, `init`'s line
//! `boot: rescue for <cause>, access <access>`, the plain explanations of both
//! (`Cause::explain`, `Access::explain`), what anyone at the console can read
//! (`sumi_rescue::CONSOLE_ACCESS`, said before browsing or the shell) when the access after the
//! menu's hold allows reads and a pool tree opens, else [`NOTHING_READ`], and the prompt.
//! The device, pool identity and last verified information are omitted here and in the
//! public menu. The menu also offers a redacted check. Detailed reports
//! require a fresh password for each request (K-R4 and K-R5).

use sumi_rescue::{Access, CONSOLE_ACCESS, Cause};

use crate::handoff::Told;

/// Written when a menu session ends (6J-7): normal colors, the cursor shown, the alternate
/// screen left. The menu puts these back itself, but a panic aborts before it can.
pub const MENU_RESET: &str = "\x1b[0m\x1b[?25h\x1b[?1049l";

/// The banner's first line.
pub const TITLE: &str = "Sumi recovery";
/// While `init` has not told the cause.
pub const WAITING: &str = "Waiting for the storage service's report.";
/// When `init` could not tell it.
pub const LOST: &str = "The recovery console was not told why Sumi started in recovery, so the disk's state is not known.";
/// The prompt with a menu to start.
pub const PROMPT_MENU: &str = "Press Enter for the recovery menu.";
/// The prompt with only the shell to start (no menu, or no cause to give it).
pub const PROMPT_SHELL: &str = "Press Enter for the recovery shell.";
/// The prompt while `init` has not told the cause.
pub const PROMPT_WAITING: &str = "Press Enter for the recovery shell without it.";
/// The service's report allows public reads, but this console has no open tree.
pub const NO_POOL_VIEW: &str =
    "This recovery console cannot open the pool. Restart recovery to try again.";
/// Said instead of `CONSOLE_ACCESS` when nothing of the pool is in a program's view.
pub const NOTHING_READ: &str = "Nothing on the disk is read now.";
/// Said before the shell that the menu asked for starts.
pub const SHELL_STARTS: &str = "Starting the recovery shell. Type exit to come back.";

/// `init`'s line for the rescue, word for word (`boot: rescue for NoSystem, access Admitted`).
pub fn boot_line(cause: Cause, access: Access) -> String {
    format!(
        "boot: rescue for {}, access {}",
        cause.name(),
        access.name()
    )
}

/// The banner retains the exact boot report. Only explain reads when the cause
/// allows them and a tree opened in this console's view (`pool`).
pub fn banner(told: Told, menu: bool, pool: bool) -> String {
    let mut lines: Vec<String> = vec![String::new(), TITLE.into()];
    match told {
        Told::Known(cause, access) => {
            lines.push(boot_line(cause, access));
            lines.push(cause.explain().into());
            let explanation = if access.no_read().is_none() && cause.stops() {
                Access::Stopped.explain()
            } else if access.no_read().is_none() && !pool {
                NO_POOL_VIEW
            } else {
                access.explain()
            };
            lines.push(explanation.into());
        }
        Told::Waiting => lines.push(WAITING.into()),
        Told::Lost => {
            lines.push("boot: rescue for a cause not passed on".into());
            lines.push(LOST.into());
        }
    }
    let notice = if reads(told, pool) {
        CONSOLE_ACCESS
    } else {
        NOTHING_READ
    };
    lines.push(notice.into());
    lines.push(prompt(told, menu).into());
    lines.iter().map(|l| format!("{l}\n")).collect()
}

/// Public access needs both permission and a usable tree in this view.
pub fn reads(told: Told, pool: bool) -> bool {
    pool && told.access().is_some_and(|a| a.no_read().is_none())
}

/// The prompt for `told`: the menu only with a cause to give it.
pub fn prompt(told: Told, menu: bool) -> &'static str {
    match told {
        Told::Known(..) if menu => PROMPT_MENU,
        Told::Known(..) | Told::Lost => PROMPT_SHELL,
        Told::Waiting => PROMPT_WAITING,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The banner carries `init`'s line, both explanations, the console notice and the prompt,
    /// in that order.
    #[test]
    fn a_known_rescue_shows_its_cause_and_access() {
        let b = banner(Told::Known(Cause::NoSystem, Access::Admitted), true, true);
        let at = |s: &str| b.find(s).unwrap_or_else(|| panic!("{s:?} in {b:?}"));
        assert!(at(TITLE) < at("boot: rescue for NoSystem, access Admitted"));
        assert!(at("boot: rescue for") < at(Cause::NoSystem.explain()));
        assert!(at(Cause::NoSystem.explain()) < at(Access::Admitted.explain()));
        assert!(at(Access::Admitted.explain()) < at(CONSOLE_ACCESS));
        assert!(at(CONSOLE_ACCESS) < at(PROMPT_MENU));
        assert!(b.ends_with(&format!("{PROMPT_MENU}\n")));
        assert_eq!(
            boot_line(Cause::ActiveGuard, Access::Stopped),
            "boot: rescue for ActiveGuard, access Stopped"
        );
        for cause in Cause::ALL {
            for access in Access::ALL {
                let b = banner(Told::Known(cause, access), false, true);
                assert!(b.contains(&boot_line(cause, access)));
                assert!(b.contains(cause.explain()));
                if cause.stops() && access.no_read().is_none() {
                    assert!(b.contains(Access::Stopped.explain()));
                    assert!(!b.contains(access.explain()));
                } else {
                    assert!(b.contains(access.explain()));
                }
                // The notice where the pool is read, else that nothing is.
                let reads = crate::handoff::usable(cause, access).no_read().is_none();
                assert_eq!(b.contains(CONSOLE_ACCESS), reads, "{cause:?} {access:?}");
                assert_eq!(b.contains(NOTHING_READ), !reads, "{cause:?} {access:?}");
                assert!(b.ends_with(&format!("{PROMPT_SHELL}\n")));
            }
        }
    }

    /// Waiting and lost banners name no cause, say that nothing on the disk is read (the shell
    /// gets no part of the pool), and offer the shell alone.
    #[test]
    fn an_unknown_rescue_offers_the_shell_alone() {
        let waiting = banner(Told::Waiting, true, false);
        assert!(waiting.contains(WAITING) && waiting.contains(NOTHING_READ));
        assert!(!waiting.contains(CONSOLE_ACCESS));
        assert!(waiting.ends_with(&format!("{PROMPT_WAITING}\n")));
        assert!(!waiting.contains("access "));
        let lost = banner(Told::Lost, true, false);
        assert!(lost.contains(LOST) && lost.contains(NOTHING_READ));
        assert!(!lost.contains(CONSOLE_ACCESS));
        // Stopped by the cause though the report admits: nothing read.
        let held = banner(Told::Known(Cause::Damaged, Access::Admitted), true, true);
        assert!(held.contains(NOTHING_READ) && !held.contains(CONSOLE_ACCESS));
        assert!(lost.ends_with(&format!("{PROMPT_SHELL}\n")));
        assert!(!lost.contains("access "));
        assert_eq!(prompt(Told::Lost, true), PROMPT_SHELL);
        assert_eq!(prompt(Told::Waiting, false), PROMPT_WAITING);
        assert_eq!(
            prompt(Told::Known(Cause::Asked, Access::Admitted), false),
            PROMPT_SHELL
        );
    }
}
