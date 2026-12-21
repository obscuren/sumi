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

/// Without the private channel to init, only the shell is always available.
const ALWAYS: [Action; 1] = [Action::Shell];
const NO_ROUTE: [Action; 4] = [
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
fn export_opens_a_confirmation_only_on_a_readable_source() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let mut menu = Menu::new(cause, access, Install::Established);
            while menu.focused().action != Action::Export {
                menu.key(Key::Down);
            }
            let expected = match menu.access().no_read() {
                Some(why) => Effect::Disabled(why),
                None => Effect::Confirm(Action::Export),
            };
            assert_eq!(menu.key(Key::Enter), expected, "{cause:?} {access:?}");
        }
    }
}

#[test]
fn later_increments_say_not_in_this_version() {
    let menu = Menu::new(Cause::Asked, Access::Admitted, Install::Established);
    for action in [Action::Repair, Action::Format, Action::EraseInstall] {
        assert_eq!(
            reason(&menu, action),
            Some(NOT_IN_THIS_VERSION),
            "{action:?}"
        );
    }
    for action in [Action::Trial, Action::Rewind, Action::Reinstall] {
        assert_eq!(reason(&menu, action), Some(LOCAL_ONLY));
    }
    let fresh = Menu::new(Cause::FreshInstall, Access::Admitted, Install::Fresh);
    assert_eq!(reason(&fresh, Action::Provision), Some(NOT_IN_THIS_VERSION));
    assert_eq!(reason(&menu, Action::Browse), None);
    for action in [Action::Inspect, Action::Check] {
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
    assert_eq!(reason(&menu, Action::Export), None);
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
    // A user can make a home searchable. Its location alone does not make it private.
    assert_eq!(
        CONSOLE_ACCESS,
        "Anyone at this console can read, without a password, only files open to everyone. \
         Private homes, private files and service data cannot be read here."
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
    assert_eq!(menu.focused().action, Action::Browse);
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
    // With no write, Enter can only request a protected read.
    menu.items[at].reason = Some(NOT_IN_THIS_VERSION);
    assert_eq!(menu.key(Key::Enter), Effect::Preview(NOT_IN_THIS_VERSION));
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

/// K-R5 permits requesting a read-only list and preview only on a readable pool.
/// The rewind itself remains disabled, with the safety reason on ReadOnly.
#[test]
fn without_local_control_rewind_only_previews_on_a_readable_pool() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let mut menu = Menu::new(cause, access, Install::Established);
            let held = menu.access();
            assert_eq!(preview_gate(cause, access), held.no_read());
            let at = menu
                .items()
                .iter()
                .position(|i| i.action == Action::Rewind)
                .unwrap();
            menu.focus = at;
            let why = menu.focused().reason.expect("no route for a change");
            let want = if held.no_read().is_none() {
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
                // No writer runs. Only the export destination can be
                // offered for confirmation when the pool is readable.
                match effect {
                    Effect::Run(a) => assert!(!a.writes(), "{cause:?} {access:?} {a:?}"),
                    Effect::Confirm(a) => {
                        assert_eq!(a, Action::Export);
                        assert_eq!(held.no_read(), None);
                    }
                    _ => {}
                }
            }
        }
    }
    let ro = Menu::new(Cause::Asked, Access::ReadOnly, Install::Established);
    assert_eq!(reason(&ro, Action::Rewind), Access::ReadOnly.no_write());
}

/// A readable pool lets the operator request a report even if the
/// verifier will decline. Only the server can authorize that request.
#[test]
fn inspect_check_and_browse_require_a_readable_pool() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let mut menu = Menu::new(cause, access, Install::Established);
            let why = menu.access().no_read();
            for action in [Action::Inspect, Action::Check, Action::Browse] {
                assert_eq!(
                    reason(&menu, action),
                    why,
                    "{cause:?} {access:?} {action:?}"
                );
                menu.focus = menu.items.iter().position(|i| i.action == action).unwrap();
                let want = why.map_or(Effect::Run(action), Effect::Disabled);
                assert_eq!(
                    menu.key(Key::Enter),
                    want,
                    "{cause:?} {access:?} {action:?}"
                );
            }
        }
    }
}

#[test]
fn the_default_never_starts_a_scan_or_prompts_for_a_password() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            let mut menu = Menu::new(cause, access, Install::Established).with_control();
            let default = if menu.access().no_read().is_none() {
                Action::Browse
            } else {
                Action::Shell
            };
            assert_eq!(menu.focused().action, default);
            assert_eq!(menu.key(Key::Enter), Effect::Run(default));
        }
    }
}

/// An explicitly fresh installation still needs setup, even on the
/// local console. Never route a missing administrator to reinstall.
#[test]
fn no_reinstall_of_a_fresh_installation() {
    for cause in [Cause::Asked, Cause::FreshInstall] {
        let menu = Menu::new(cause, Access::Admitted, Install::Fresh).with_control();
        assert_eq!(reason(&menu, Action::Reinstall), Some(ONLY_ESTABLISHED));
        for other in [Action::Format, Action::EraseInstall] {
            assert!(!menu.item(other).enabled());
        }
    }
}

/// A rescue session can propose a source change only after admission.
/// Every keyboard route starts a new review, never the action itself.
#[test]
fn only_admission_on_the_control_console_can_offer_a_change() {
    for cause in Cause::ALL {
        for access in ACCESSES {
            for action in [Action::Trial, Action::Rewind, Action::Reinstall] {
                let mut menu = Menu::new(cause, access, Install::Established).with_control();
                menu.focus = menu.items.iter().position(|i| i.action == action).unwrap();
                let held = menu.access();
                let want = match held.no_write() {
                    None if action == Action::Reinstall && cause == Cause::FreshInstall => {
                        Effect::Disabled(ONLY_ESTABLISHED)
                    }
                    None => Effect::Confirm(action),
                    Some(why) if action == Action::Rewind && held.no_read().is_none() => {
                        Effect::Preview(why)
                    }
                    Some(why) => Effect::Disabled(why),
                };
                assert_eq!(menu.key(Key::Enter), want, "{cause:?} {access:?}");
            }
        }
    }
}
