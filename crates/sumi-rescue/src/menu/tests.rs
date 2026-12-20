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

/// Always reachable: the shell; and the device diagnostics and power, which no access
/// refuses but which have no route in this version (6J-7).
const ALWAYS: [Action; 1] = [Action::Shell];
const NO_ROUTE: [Action; 4] = [
    Action::Rescan,
    Action::History,
    Action::Restart,
    Action::ShutDown,
];

/// Inspect's and Check's reason when the pool reads: none once the owner allows the console
/// the administrator's reads ([`ADMIN_READS`]), else [`NO_RECOVERY_READ`].
fn admin_reason() -> Option<&'static str> {
    (!ADMIN_READS).then_some(NO_RECOVERY_READ)
}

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
            for action in NO_ROUTE {
                assert_eq!(
                    reason(&menu, action),
                    Some(NOT_IN_THIS_VERSION),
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
    // The rewind waits for the recovery read first (its preview shows administrators' data).
    assert_eq!(
        reason(&menu, Action::Rewind),
        admin_reason().or(Some(NOT_IN_THIS_VERSION))
    );
    let fresh = Menu::new(Cause::FreshInstall, Access::Admitted, Install::Fresh);
    assert_eq!(reason(&fresh, Action::Provision), Some(NOT_IN_THIS_VERSION));
    assert_eq!(reason(&menu, Action::Browse), None);
    for action in [Action::Inspect, Action::Check] {
        assert_eq!(reason(&menu, action), admin_reason(), "{action:?}");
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
fn guard_states_leave_only_the_shell() {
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
    assert_eq!(reason(&menu, Action::Browse), None);
    for action in [Action::Inspect, Action::Check] {
        assert_eq!(reason(&menu, action), admin_reason(), "{action:?}");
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
    // 6J-6b: the console runs as its own unprivileged identity, so the notice says what anyone
    // may read, files open to everyone, and no more of root's than anyone's (no home or files
    // of its own).
    assert_eq!(
        CONSOLE_ACCESS,
        "Anyone at this console can read, without a password, only files open to everyone. \
         Home folders, private files and service data cannot be read here."
    );
    for gone in ["root", "every file on the disk", "yet", "Other people"] {
        assert!(!CONSOLE_ACCESS.contains(gone), "{gone}");
    }
    assert_eq!(Action::Inspect.notice(), None);
}

#[test]
fn up_and_down_wrap_and_visit_every_item() {
    let mut menu = Menu::new(Cause::Asked, Access::Admitted, Install::Established);
    let n = menu.items().len();
    let first = menu.items().iter().position(|i| i.enabled()).unwrap();
    assert_eq!(menu.focus(), first, "starts on the first enabled item");
    menu.focus = 0;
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
    // Disabled, it shows the read-only preview with the reason (6J-7), once the recovery read
    // allows the preview.
    menu.items[at].reason = Some(NOT_IN_THIS_VERSION);
    let want = if ADMIN_READS {
        Effect::Preview(NOT_IN_THIS_VERSION)
    } else {
        Effect::Disabled(NOT_IN_THIS_VERSION)
    };
    assert_eq!(menu.key(Key::Enter), want);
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

/// 6J-7 (K-R5, 6L-4 ruling 10): the rewind never runs in this version; Enter on it shows the
/// read-only preview exactly when the pool can be read and the recovery read allows it
/// ([`ADMIN_READS`]), with the reason the rewind cannot run (the safety reason on a ReadOnly
/// pool), and explains it as disabled otherwise. No other action previews.
#[test]
fn the_rewind_previews_when_the_pool_reads_and_never_runs() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let mut menu = Menu::new(cause, access, Install::Established);
            let held = menu.access();
            assert_eq!(
                preview_gate(cause, access),
                held.no_read().or(admin_reason())
            );
            let at = menu
                .items()
                .iter()
                .position(|i| i.action == Action::Rewind)
                .unwrap();
            menu.focus = at;
            let why = menu.focused().reason.expect("rewind is never enabled");
            let want = if held.no_read().is_none() && ADMIN_READS {
                Effect::Preview(why)
            } else {
                Effect::Disabled(why)
            };
            assert_eq!(menu.key(Key::Enter), want, "{cause:?} {access:?}");
            for i in 0..menu.items().len() {
                menu.focus = i;
                let effect = menu.key(Key::Enter);
                if i != at {
                    assert!(!matches!(effect, Effect::Preview(_)), "{effect:?}");
                }
                // Nothing that writes runs or asks to confirm.
                if let Effect::Run(a) | Effect::Confirm(a) = effect {
                    assert!(!a.writes(), "{cause:?} {access:?} {a:?}");
                }
            }
        }
    }
    let ro = Menu::new(Cause::Asked, Access::ReadOnly, Install::Established);
    assert_eq!(reason(&ro, Action::Rewind), Access::ReadOnly.no_write());
}

/// 6J-7, pending the owner: while [`ADMIN_READS`] is off, Inspect and Check say the recovery
/// read is not built wherever the pool reads, and a safety reason still wins where it does not;
/// Browse is unaffected. With the switch on they follow the access alone.
#[test]
fn inspect_and_check_wait_for_the_recovery_read() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let menu = Menu::new(cause, access, Install::Established);
            let held = menu.access();
            for action in [Action::Inspect, Action::Check] {
                let want = held.no_read().or(admin_reason());
                assert_eq!(
                    reason(&menu, action),
                    want,
                    "{cause:?} {access:?} {action:?}"
                );
            }
            assert_eq!(reason(&menu, Action::Browse), held.no_read());
        }
    }
    assert!(NO_RECOVERY_READ.ends_with('.') && NO_RECOVERY_READ.len() > 10);
}

/// 6J-7: the administrator's reads stay off until the owner rules (ruling 20, the 6I
/// audience). Turning them on is [`ADMIN_READS`] and this test.
#[test]
fn the_administrators_reads_wait_for_the_owner() {
    const { assert!(!ADMIN_READS) }
}
