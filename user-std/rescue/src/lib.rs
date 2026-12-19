//! `rescue`, the recovery menu program (KuraFS 6J-7; owner ruling Q2), started by `rescued` as
//! `rescue <cause> <access>` (the names of `sumi_rescue::Cause` and `Access`). Until 6J-7 it is a
//! placeholder (6J-6): it lists the menu of [`Menu`] for that cause and access, every action
//! visible, enabled or disabled with its reason (owner ruling Q3: actions of later increments say
//! "Not available in this version."), asks for Enter (the session's end clears the screen, so
//! the listing stays until it is read), then exits with [`MENU_EXIT_SHELL`] so that `rescued`
//! starts the recovery shell. The listing is tested here; the program prints it and reads one
//! line.

use sumi_rescue::{Access, Action, Cause, Install, MENU_EXIT_SHELL, Menu};

/// The cause and access of the arguments after the program's own name, or why they do not
/// name one each.
pub fn parse<'a>(mut args: impl Iterator<Item = &'a str>) -> Result<(Cause, Access), String> {
    let (Some(cause), Some(access), None) = (args.next(), args.next(), args.next()) else {
        return Err("usage: rescue <cause> <access>".into());
    };
    let cause = Cause::from_name(cause).ok_or_else(|| format!("no cause {cause:?}"))?;
    let access = Access::from_name(access).ok_or_else(|| format!("no access {access:?}"))?;
    Ok((cause, access))
}

/// The placeholder's text for `cause` and `access`: each group's actions, enabled ones plain,
/// disabled ones with their reason, then what comes next. Provisioning is never offered here
/// (the fresh-install state is not known to the placeholder).
pub fn listing(cause: Cause, access: Access) -> String {
    let menu = Menu::new(cause, access, Install::Established);
    let mut out = String::from("\nRecovery menu (not interactive in this version)\n");
    let mut group = None;
    for item in menu.items() {
        let g = item.action.group();
        if group != Some(g) {
            out.push_str(&format!("\n{}\n", g.label()));
            group = Some(g);
        }
        match item.reason {
            None => out.push_str(&format!("  {}\n", item.action.label())),
            Some(why) => out.push_str(&format!("  {} (unavailable: {why})\n", item.action.label())),
        }
    }
    let shell = menu.item(Action::Shell);
    out.push_str(&format!(
        "\n{}\n",
        match shell.reason {
            None => "Press Enter for the recovery shell.",
            Some(_) => "The recovery shell is not available. Press Enter to end the session.",
        }
    ));
    out
}

/// The exit status: the shell when the menu allows it, else 0 (the session ends).
pub fn exit_status(cause: Cause, access: Access) -> u8 {
    let menu = Menu::new(cause, access, Install::Established);
    if menu.item(Action::Shell).enabled() {
        MENU_EXIT_SHELL
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_rescue::NOT_IN_THIS_VERSION;

    #[test]
    fn the_arguments_name_a_cause_and_an_access() {
        assert_eq!(
            parse(["NoSystem", "Admitted"].into_iter()),
            Ok((Cause::NoSystem, Access::Admitted))
        );
        for bad in [
            &[][..],
            &["NoSystem"],
            &["NoSystem", "Admitted", "x"],
            &["nosystem", "Admitted"],
            &["NoSystem", "-"],
        ] {
            assert!(parse(bad.iter().copied()).is_err(), "{bad:?}");
        }
    }

    /// Every action is listed, under its group, the later increments' with Q3's reason; the
    /// shell is asked for whenever the menu allows it.
    #[test]
    fn every_action_is_listed_with_its_reason() {
        for cause in Cause::ALL {
            for access in Access::ALL {
                let text = listing(cause, access);
                let menu = Menu::new(cause, access, Install::Established);
                for item in menu.items() {
                    let line = match item.reason {
                        None => format!("  {}\n", item.action.label()),
                        Some(why) => format!("  {} (unavailable: {why})\n", item.action.label()),
                    };
                    assert!(text.contains(&line), "{cause:?} {access:?}: {line:?}");
                }
                for g in ["Storage", "System", "Advanced", "Power"] {
                    assert!(text.contains(&format!("\n{g}\n")), "{g}");
                }
                let shell = menu.item(Action::Shell).enabled();
                assert_eq!(exit_status(cause, access) == MENU_EXIT_SHELL, shell);
                assert_eq!(text.contains("Press Enter for the recovery shell."), shell);
                assert!(text.ends_with(".\n") && text.contains("Press Enter"));
            }
        }
        let text = listing(Cause::NoSystem, Access::Admitted);
        assert!(text.contains(&format!(
            "Rewind the pool (unavailable: {NOT_IN_THIS_VERSION})"
        )));
        assert!(text.contains("  Recovery shell\n"));
    }
}
