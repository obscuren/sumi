use super::*;
use crate::action::{CONSOLE_ACCESS, Group};
use std::vec::Vec;

const ACCESSES: [Access; 7] = [
    Access::Unavailable,
    Access::Stopped,
    Access::Unknown,
    Access::Uncertain,
    Access::NoPool,
    Access::ReadOnly,
    Access::Admitted,
];

/// Always reachable: the shell, the device diagnostics and power.
const ALWAYS: [Action; 5] = [
    Action::Shell,
    Action::Rescan,
    Action::History,
    Action::Restart,
    Action::ShutDown,
];

fn reason(menu: &Menu, action: Action) -> Option<&'static str> {
    menu.items()
        .iter()
        .find(|i| i.action == action)
        .unwrap()
        .reason
}

fn enabled(menu: &Menu) -> Vec<Action> {
    menu.items()
        .iter()
        .filter(|i| i.enabled())
        .map(|i| i.action)
        .collect()
}

#[test]
fn every_action_stays_visible_and_every_disabled_one_says_why() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let menu = Menu::new(cause, access, Install::Established);
            let actions: Vec<Action> = menu.items().iter().map(|i| i.action).collect();
            assert_eq!(actions, Action::ALL);
            for item in menu.items() {
                if let Some(why) = item.reason {
                    assert!(why.len() > 10 && why.ends_with('.'), "{item:?}");
                }
            }
            for action in ALWAYS {
                assert_eq!(
                    reason(&menu, action),
                    None,
                    "{cause:?} {access:?} {action:?}"
                );
            }
        }
    }
}

#[test]
fn the_groups_come_in_order() {
    let groups: Vec<Group> = Action::ALL.iter().map(|a| a.group()).collect();
    let mut order = groups.clone();
    order.dedup();
    assert_eq!(
        order,
        [Group::Storage, Group::System, Group::Advanced, Group::Power]
    );
    for action in Action::ALL {
        assert!(!action.label().is_empty());
    }
}

#[test]
fn later_increments_say_not_in_this_version() {
    let menu = Menu::new(Cause::Asked, Access::Admitted, Install::Established);
    for action in [
        Action::Repair,
        Action::Export,
        Action::Trial,
        Action::Rewind,
        Action::Reinstall,
        Action::Format,
        Action::EraseInstall,
    ] {
        assert_eq!(
            reason(&menu, action),
            Some(NOT_IN_THIS_VERSION),
            "{action:?}"
        );
    }
    let fresh = Menu::new(Cause::FreshInstall, Access::Admitted, Install::Fresh);
    assert_eq!(reason(&fresh, Action::Provision), Some(NOT_IN_THIS_VERSION));
    for action in [Action::Inspect, Action::Check, Action::Browse] {
        assert_eq!(reason(&menu, action), None, "{action:?}");
    }
}

#[test]
fn provisioning_over_a_read_only_pool_gives_the_safety_reason() {
    let menu = Menu::new(Cause::FreshInstall, Access::ReadOnly, Install::Fresh);
    assert_eq!(
        reason(&menu, Action::Provision),
        Access::ReadOnly.no_write()
    );
    assert!(Access::ReadOnly.no_write().is_some());
}

#[test]
fn only_a_fresh_installation_offers_provisioning() {
    for cause in Cause::ALL {
        let menu = Menu::new(cause, Access::Admitted, Install::Established);
        assert_eq!(
            reason(&menu, Action::Provision),
            Some(ONLY_FRESH),
            "{cause:?}"
        );
    }
}

/// Missing account storage is never a first boot, even if the install input says fresh.
#[test]
fn missing_accounts_never_offer_provisioning() {
    let menu = Menu::new(Cause::AccountsMissing, Access::Admitted, Install::Fresh);
    assert_eq!(reason(&menu, Action::Provision), Some(ONLY_FRESH));
}

/// Shift held on a fresh installation: the cause is `Asked`, the installation still fresh, so
/// provisioning gives its true reason, not "only a new installation".
#[test]
fn shift_on_a_fresh_installation_keeps_provisioning_fresh() {
    let menu = Menu::new(Cause::Asked, Access::Admitted, Install::Fresh);
    assert_eq!(reason(&menu, Action::Provision), Some(NOT_IN_THIS_VERSION));
}

#[test]
fn the_shell_asks_the_same_gate() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            for install in [Install::Fresh, Install::Established] {
                let menu = Menu::new(cause, access, install);
                for item in menu.items() {
                    assert_eq!(menu.item(item.action), *item);
                    assert_eq!(
                        gate(item.action, cause, access, install),
                        item.reason,
                        "{cause:?} {access:?} {install:?} {item:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_uncertain_disk_is_never_read_formatted_or_erased() {
    for cause in [
        Cause::Unreadable,
        Cause::BadPartitionTable,
        Cause::Unsupported,
    ] {
        let menu = Menu::new(cause, Access::Uncertain, Install::Established);
        let why = Access::Uncertain.no_format();
        assert!(why.is_some());
        assert_eq!(reason(&menu, Action::Format), why, "{cause:?}");
        assert_eq!(reason(&menu, Action::EraseInstall), why, "{cause:?}");
        assert_eq!(reason(&menu, Action::Browse), Access::Uncertain.no_read());
        // Writers give the safety reason, not the version's.
        let unsafe_ = Access::Uncertain.no_write();
        assert!(unsafe_.is_some());
        for action in [
            Action::Repair,
            Action::Trial,
            Action::Rewind,
            Action::Reinstall,
        ] {
            assert_eq!(reason(&menu, action), unsafe_, "{cause:?} {action:?}");
        }
        assert_eq!(enabled(&menu).len(), ALWAYS.len(), "{cause:?}");
    }
}

#[test]
fn guard_states_leave_only_diagnostics_the_shell_and_power() {
    for cause in [
        Cause::ActiveGuard,
        Cause::AmbiguousGuard,
        Cause::NoSafeRoot,
        Cause::Damaged,
    ] {
        for access in ACCESSES {
            let menu = Menu::new(cause, access, Install::Established);
            assert_eq!(menu.access(), Access::Stopped, "{cause:?} {access:?}");
            let mut on = enabled(&menu);
            on.sort_by_key(|a| a.label());
            let mut want = ALWAYS.to_vec();
            want.sort_by_key(|a| a.label());
            assert_eq!(on, want, "{cause:?} {access:?}");
            // The safety reason, not the version: it stays true when the action is built.
            assert_eq!(
                reason(&menu, Action::Format),
                Access::Stopped.no_format(),
                "{cause:?}"
            );
            assert_eq!(reason(&menu, Action::Browse), Access::Stopped.no_read());
        }
    }
}

#[test]
fn read_only_reads_but_never_repairs_formats_or_rewinds() {
    let menu = Menu::new(Cause::Asked, Access::ReadOnly, Install::Established);
    for action in [Action::Inspect, Action::Check, Action::Browse] {
        assert_eq!(reason(&menu, action), None, "{action:?}");
    }
    let unsafe_ = Access::ReadOnly.no_write().unwrap();
    for action in [
        Action::Repair,
        Action::Trial,
        Action::Rewind,
        Action::Reinstall,
        Action::Format,
        Action::EraseInstall,
    ] {
        assert_eq!(reason(&menu, action), Some(unsafe_), "{action:?}");
    }
    assert_eq!(reason(&menu, Action::Export), Some(NOT_IN_THIS_VERSION));
}

#[test]
fn without_a_pool_nothing_reads_and_disk_tools_wait_for_their_version() {
    let menu = Menu::new(Cause::Blank, Access::NoPool, Install::Established);
    for action in [
        Action::Inspect,
        Action::Check,
        Action::Browse,
        Action::Export,
    ] {
        assert_eq!(
            reason(&menu, action),
            Access::NoPool.no_read(),
            "{action:?}"
        );
    }
    assert_eq!(reason(&menu, Action::Format), Some(NOT_IN_THIS_VERSION));
    let none = Menu::new(Cause::NoDevice, Access::Unavailable, Install::Established);
    assert_eq!(reason(&none, Action::Format), Some("There is no disk."));
    assert_eq!(
        reason(&none, Action::Inspect),
        Access::Unavailable.no_read()
    );
    let unknown = Menu::new(Cause::ServiceFailed, Access::Unknown, Install::Established);
    assert_eq!(enabled(&unknown).len(), ALWAYS.len());
}

#[test]
fn browsing_and_the_shell_say_what_the_console_can_read() {
    assert_eq!(Action::Browse.notice(), Some(CONSOLE_ACCESS));
    assert_eq!(Action::Shell.notice(), Some(CONSOLE_ACCESS));
    // 6J-6: the notice says what is served now, not the contract's whole read: what root may
    // read (its own home folder and files, and files open to everyone), not other people's
    // homes or private files, nor service storage.
    assert!(CONSOLE_ACCESS.contains("without a password"));
    assert!(CONSOLE_ACCESS.contains("root (the system account)"));
    assert!(CONSOLE_ACCESS.contains("root's home folder, root's own files"));
    assert!(CONSOLE_ACCESS.contains(
        "Other people's home folders, their private files and service data cannot be read here yet."
    ));
    assert!(!CONSOLE_ACCESS.contains("every file on the disk"));
    assert!(!CONSOLE_ACCESS.contains("Home folders"));
    assert_eq!(Action::Inspect.notice(), None);
}

#[test]
fn up_and_down_wrap_and_visit_every_item() {
    let mut menu = Menu::new(Cause::Asked, Access::Admitted, Install::Established);
    let n = menu.items().len();
    assert_eq!(menu.focus(), 0, "starts on the first enabled item");
    let mut seen = Vec::new();
    for _ in 0..n {
        seen.push(menu.focus());
        assert_eq!(menu.key(Key::Down), Effect::Moved);
    }
    assert_eq!(menu.focus(), 0, "down wraps to the top");
    seen.sort();
    assert_eq!(seen, (0..n).collect::<Vec<_>>(), "no item skipped");
    assert_eq!(menu.key(Key::Up), Effect::Moved);
    assert_eq!(menu.focus(), n - 1, "up wraps to the bottom");
    assert_eq!(menu.key(Key::Up), Effect::Moved);
    assert_eq!(menu.focus(), n - 2);
}

#[test]
fn a_stopped_menu_starts_on_the_shell_and_explains_disabled_items() {
    let mut menu = Menu::new(Cause::ActiveGuard, Access::Stopped, Install::Established);
    assert_eq!(menu.focused().action, Action::Shell);
    assert_eq!(menu.key(Key::Enter), Effect::Run(Action::Shell));
    // Disabled items take the focus, so their reason shows; Enter explains and runs nothing.
    while menu.focused().action != Action::Browse {
        menu.key(Key::Up);
    }
    let at = menu.focus();
    let why = menu.focused().reason.unwrap();
    assert_eq!(menu.key(Key::Enter), Effect::Disabled(why));
    assert_eq!(menu.focus(), at);
    assert_eq!(menu.key(Key::Escape), Effect::Stay);
    assert_eq!(menu.focus(), at);
}

#[test]
fn enter_asks_to_confirm_an_action_that_writes() {
    let mut menu = Menu::new(Cause::Asked, Access::Admitted, Install::Established);
    let at = menu
        .items()
        .iter()
        .position(|i| i.action == Action::Rewind)
        .unwrap();
    menu.items[at].reason = None;
    menu.focus = at;
    assert_eq!(menu.key(Key::Enter), Effect::Confirm(Action::Rewind));
    // An affirmative writer asks too, once it is enabled.
    let repair = menu
        .items()
        .iter()
        .position(|i| i.action == Action::Repair)
        .unwrap();
    menu.items[repair].reason = None;
    menu.focus = repair;
    assert_eq!(menu.key(Key::Enter), Effect::Confirm(Action::Repair));
    let browse = menu
        .items()
        .iter()
        .position(|i| i.action == Action::Browse)
        .unwrap();
    menu.focus = browse;
    assert_eq!(menu.key(Key::Enter), Effect::Run(Action::Browse));
}

#[test]
fn explanations_are_plain() {
    let jargon = [
        "GPT", "purge", "guard", "slot", "replay", "kurafsd", "root", "Q3", "Q5",
    ];
    let mut texts: Vec<&str> = Cause::ALL.iter().map(|c| c.explain()).collect();
    texts.extend(ACCESSES.iter().map(|a| a.explain()));
    for text in &texts {
        assert!(text.len() > 10 && text.len() < 100, "{text}");
        for word in jargon {
            assert!(!text.contains(word), "{text}");
        }
    }
    let mut causes: Vec<&str> = Cause::ALL.iter().map(|c| c.explain()).collect();
    causes.sort();
    causes.dedup();
    assert_eq!(causes.len(), Cause::ALL.len());
}
