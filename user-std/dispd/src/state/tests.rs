use super::*;
use crate::keys::usage;
use sumi_proto::screen::{ASPECT_SQUARE, FORMAT_32, MARK_NONE, mods};

const W: u32 = 1920;
const H: u32 = 1170;
const FULL_H: u32 = 1200;

fn state(log_frames: bool) -> State {
    State::new(Config {
        width: W,
        height: H,
        full_height: FULL_H,
        log_frames,
        crash_key: true,
    })
}

fn ticket(n: u8) -> Ticket {
    [n; 16]
}

/// Screens 1–5 and 12 attached as connections 101–105 and 112; the actions taken.
fn attached(log_frames: bool) -> State {
    let mut s = state(log_frames);
    for n in SCREENS {
        assert_eq!(s.attach(100 + u64::from(n), n, ticket(n)), OK);
    }
    s.take();
    s
}

fn key(code: u16, value: i32) -> InputEvent {
    InputEvent {
        time_ns: 7,
        kind: input::KEY,
        code,
        value,
    }
}

/// Presses `codes` in order, then releases them in reverse.
fn chord(s: &mut State, codes: &[u16]) {
    chord_at(s, 7, codes)
}
fn chord_at(s: &mut State, time_ns: u64, codes: &[u16]) {
    for &c in codes {
        s.input(&InputEvent {
            time_ns,
            ..key(c, 1)
        });
    }
    for &c in codes.iter().rev() {
        s.input(&InputEvent {
            time_ns,
            ..key(c, 0)
        });
    }
}
/// Long after everything else, so there was a pause.
const LATER: u64 = 10_000_000_000;

/// The key events (code, value) sent to `conn` in `actions`.
fn keys_to(actions: &[Action], conn: u64) -> Vec<(u16, i32)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                conn: c,
                event: Event::Input(events),
            } if *c == conn => Some(events),
            _ => None,
        })
        .flatten()
        .filter(|e| e.kind == input::KEY)
        .map(|e| (e.code, e.value))
        .collect()
}

fn sent(actions: &[Action], conn: u64, event: &Event) -> bool {
    actions
        .iter()
        .any(|a| matches!(a, Action::Send { conn: c, event: e } if *c == conn && e == event))
}

#[test]
fn attach_once_per_screen() {
    let mut s = state(false);
    assert_eq!(s.front(), LOG_SCREEN);
    assert_eq!(s.attach(1, 2, ticket(2)), OK);
    assert_eq!(s.attach(2, 2, ticket(9)), BUSY, "screen 2 is taken");
    assert_eq!(s.attach(1, 3, ticket(3)), BUSY, "connection 1 is a screen");
    assert_eq!(s.screen_of(1), Some(2));
    assert_eq!(s.screen_of(2), None);
    // Not in front: no `Front`.
    assert!(!sent(&s.take(), 1, &Event::Front));
    // Screen 1 comes forward (R97): `Front`, once the reply is out.
    assert_eq!(s.attach(3, 1, ticket(1)), OK);
    assert!(sent(&s.take(), 3, &Event::Front));
    assert_eq!(s.detach(1), Some(2));
    assert_eq!(s.detach(1), None);
    assert_eq!(s.attach(2, 2, ticket(9)), OK, "free again");
}

/// Review Focus 1: Shift held on 1, Ctrl+Alt+F2, Shift released on 2: screen 1 gets a
/// release of every key still down there (Shift, Ctrl, Alt) with `Back`, and screen 2 never
/// gets a press or release of a key pressed on 1; it gets the modifiers held in `mods`.
#[test]
fn switch_releases_held_keys() {
    let mut s = attached(false);
    s.input(&key(usage::LEFT_SHIFT, 1));
    s.input(&key(0x04, 1)); // `A`, held too
    s.input(&key(usage::LEFT_CTRL, 1));
    s.input(&key(usage::LEFT_ALT, 1));
    let before = s.take();
    assert_eq!(
        keys_to(&before, 101),
        [
            (usage::LEFT_SHIFT, 1),
            (0x04, 1),
            (usage::LEFT_CTRL, 1),
            (usage::LEFT_ALT, 1)
        ]
    );
    s.input(&key(0x3B, 1)); // F2
    let switch = s.take();
    assert_eq!(s.front(), 2);
    let mut released = keys_to(&switch, 101);
    released.sort_unstable();
    assert_eq!(
        released,
        [
            (0x04, 0),
            (usage::LEFT_CTRL, 0),
            (usage::LEFT_SHIFT, 0),
            (usage::LEFT_ALT, 0)
        ]
    );
    // The releases come before `Back`, and `Front` goes to 2.
    let back = switch.iter().position(|a| {
        matches!(
            a,
            Action::Send {
                conn: 101,
                event: Event::Back
            }
        )
    });
    let input = switch.iter().position(|a| {
        matches!(
            a,
            Action::Send {
                conn: 101,
                event: Event::Input(_)
            }
        )
    });
    assert!(input < back && back.is_some(), "{switch:?}");
    assert!(sent(&switch, 102, &Event::Front));
    assert!(switch.contains(&Action::Copy {
        screen: 2,
        rects: vec![s.whole()]
    }));
    assert!(switch.contains(&Action::Row));
    assert!(keys_to(&switch, 102).is_empty(), "F2 is dispd's");
    // Everything is let go on 2, and a key typed there: 2 sees only that key, with the
    // Shift it still holds in `mods`.
    s.input(&key(0x3B, 0));
    s.input(&key(0x05, 1));
    s.input(&key(0x05, 0));
    s.input(&key(usage::LEFT_ALT, 0));
    s.input(&key(usage::LEFT_CTRL, 0));
    s.input(&key(0x04, 2)); // a repeat of `A`, held since screen 1
    s.input(&key(0x04, 0));
    s.input(&key(usage::LEFT_SHIFT, 0));
    let after = s.take();
    assert_eq!(keys_to(&after, 102), [(0x05, 1), (0x05, 0)]);
    assert!(
        keys_to(&after, 101).is_empty(),
        "1 got its releases already"
    );
    let shifted = after.iter().find_map(|a| match a {
        Action::Send {
            conn: 102,
            event: Event::Input(e),
        } => Some(e[0].mods),
        _ => None,
    });
    assert_eq!(shifted, Some(mods::SHIFT | mods::CTRL | mods::ALT));
    // Back on 1: Shift is not down there.
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x3A]);
    s.take();
    assert_eq!(s.front(), 1);
    s.input(&key(0x06, 1));
    let typed = s.take();
    let m = typed.iter().find_map(|a| match a {
        Action::Send {
            conn: 101,
            event: Event::Input(e),
        } => Some(e[0].mods),
        _ => None,
    });
    assert_eq!(m, Some(0));
}

/// Ctrl+Alt+F1–F5, F12, Super+F1–F5, Ctrl+Alt+F6 and Ctrl+Alt+Backspace reach no screen
/// (neither press nor release, nor repeat); F6 with its chord changes nothing; plain F6 is
/// a program's.
#[test]
fn own_keys_never_forwarded() {
    let mut s = attached(false);
    let fkeys = [0x3A, 0x3B, 0x3C, 0x3D, 0x3E, usage::F12];
    let mut combos: Vec<Vec<u16>> = Vec::new();
    for f in fkeys {
        combos.push(vec![usage::LEFT_CTRL, usage::LEFT_ALT, f]);
        combos.push(vec![usage::RIGHT_SUPER, f]);
    }
    combos.push(vec![usage::LEFT_CTRL, usage::RIGHT_ALT, usage::F6]);
    combos.push(vec![usage::LEFT_SUPER, usage::F6]);
    combos.push(vec![usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE]);
    for combo in combos {
        let own = *combo.last().unwrap();
        let before = s.front();
        for &c in &combo {
            s.input(&key(c, 1));
        }
        s.input(&key(own, 2));
        for &c in combo.iter().rev() {
            s.input(&key(c, 0));
        }
        let actions = s.take();
        for n in SCREENS {
            let got = keys_to(&actions, 100 + u64::from(n));
            assert!(
                got.iter().all(|&(code, _)| code != own),
                "{combo:x?} reached screen {n}: {got:x?}"
            );
        }
        if own == usage::F6 || own == usage::BACKSPACE {
            assert_eq!(s.front(), before, "{combo:x?} changes nothing");
            assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
        }
    }
    // Plain F6 goes to the screen in front.
    let front = 100 + u64::from(s.front());
    chord(&mut s, &[usage::F6]);
    assert_eq!(keys_to(&s.take(), front), [(usage::F6, 1), (usage::F6, 0)]);
    // The crash key: only with the setting.
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F11]);
    assert!(s.take().contains(&Action::Crash));
    let mut plain = State::new(Config {
        crash_key: false,
        ..s.config
    });
    plain.attach(101, 1, ticket(1));
    plain.take();
    chord(&mut plain, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F11]);
    let actions = plain.take();
    assert!(!actions.contains(&Action::Crash));
    assert!(keys_to(&actions, 101).contains(&(usage::F11, 1)));
}

#[test]
fn mouse_goes_to_the_front_screen() {
    let mut s = attached(false);
    let motion = InputEvent {
        time_ns: 1,
        kind: input::REL,
        code: 0,
        value: -3,
    };
    s.input(&motion);
    let actions = s.take();
    assert!(sent(
        &actions,
        101,
        &Event::Input(vec![ScreenInput {
            time_ns: 1,
            kind: input::REL,
            code: 0,
            value: -3,
            mods: 0
        }])
    ));
    // 100 events: two messages, 64 and 36, in order.
    for i in 0..100 {
        s.input(&InputEvent { value: i, ..motion });
    }
    let actions = s.take();
    let batches: Vec<&Vec<ScreenInput>> = actions
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                event: Event::Input(e),
                ..
            } => Some(e),
            _ => None,
        })
        .collect();
    assert_eq!(batches.len(), 2);
    assert_eq!((batches[0].len(), batches[1].len()), (MAX_INPUTS, 36));
    assert_eq!(batches[1][35].value, 99);
}

/// Damage arriving before `Shown` is merged: two damages, one copy and one `Shown`;
/// 65 rectangles become their bounding box; a screen not in front gets `Shown` and no copy;
/// damage past the screen's edge is cut.
#[test]
fn damage_merged_while_waiting() {
    let mut s = attached(false);
    let r = |x, y, w, h| Rect { x, y, w, h };
    s.damage(101, &[r(0, 0, 10, 10)]);
    s.damage(101, &[r(20, 20, 5, 5), r(1900, 1160, 100, 100)]);
    s.damage(103, &[r(0, 0, 1, 1)]);
    s.damage(999, &[r(0, 0, 1, 1)]);
    let actions = s.take();
    let copies: Vec<&Action> = actions
        .iter()
        .filter(|a| matches!(a, Action::Copy { .. }))
        .collect();
    assert_eq!(
        copies,
        [&Action::Copy {
            screen: 1,
            rects: vec![r(0, 0, 10, 10), r(20, 20, 5, 5), r(1900, 1160, 20, 10)]
        }]
    );
    let shown = |c| {
        actions
            .iter()
            .filter(|a| matches!(a, Action::Send { conn, event: Event::Shown } if *conn == c))
            .count()
    };
    assert_eq!((shown(101), shown(103), shown(102)), (1, 1, 0));
    // The copy comes before its `Shown`.
    let copy = actions
        .iter()
        .position(|a| matches!(a, Action::Copy { .. }));
    let shown_at = actions.iter().position(|a| {
        matches!(
            a,
            Action::Send {
                conn: 101,
                event: Event::Shown
            }
        )
    });
    assert!(copy < shown_at);
    // Nothing pending: nothing to do.
    assert_eq!(s.take(), vec![]);
    // 65 rectangles: their bounding box.
    for i in 0..65 {
        s.damage(101, &[r(i * 10, i, 2, 2)]);
    }
    let actions = s.take();
    assert!(actions.contains(&Action::Copy {
        screen: 1,
        rects: vec![r(0, 0, 642, 66)]
    }));
    // Wholly outside the screen, or empty: nothing to copy, but still `Shown`.
    s.damage(101, &[r(W, 0, 5, 5), r(0, 0, 0, 9)]);
    let actions = s.take();
    assert!(!actions.iter().any(|a| matches!(a, Action::Copy { .. })));
    assert!(sent(&actions, 101, &Event::Shown));
}

/// With `test_log_frames`, the front screen's first whole-screen damage after `Front` is
/// checked, after its copy and before its `Shown`; later damage is not.
#[test]
fn whole_damage_after_front_is_checked() {
    let mut s = attached(true);
    chord(&mut s, &[usage::LEFT_SUPER, 0x3C]);
    s.take();
    assert_eq!(s.front(), 3);
    s.damage(
        103,
        &[Rect {
            x: 0,
            y: 0,
            w: 5,
            h: 5,
        }],
    );
    assert!(
        !s.take().contains(&Action::Check { screen: 3 }),
        "not whole"
    );
    s.damage(103, &[s.whole()]);
    let actions = s.take();
    let copy = actions
        .iter()
        .position(|a| matches!(a, Action::Copy { screen: 3, .. }));
    let check = actions
        .iter()
        .position(|a| *a == Action::Check { screen: 3 });
    let shown = actions.iter().position(|a| {
        matches!(
            a,
            Action::Send {
                conn: 103,
                event: Event::Shown
            }
        )
    });
    assert!(
        copy < check && check < shown && copy.is_some(),
        "{actions:?}"
    );
    s.damage(103, &[s.whole()]);
    assert!(!s.take().contains(&Action::Check { screen: 3 }), "once");
    // Without the setting: never.
    let mut quiet = attached(false);
    chord(&mut quiet, &[usage::LEFT_SUPER, 0x3C]);
    quiet.take();
    quiet.damage(103, &[quiet.whole()]);
    assert!(
        !quiet
            .take()
            .iter()
            .any(|a| matches!(a, Action::Check { .. }))
    );
    // A screen with no program in front is cleared.
    let mut empty = state(true);
    chord(&mut empty, &[usage::LEFT_SUPER, 0x3B]);
    assert!(empty.take().contains(&Action::Clear));
}

/// Only the marks connection's tickets set marks and users; an unknown ticket is
/// `NOT_FOUND`; a screen's ticket dies with its connection.
#[test]
fn marks_by_ticket() {
    let mut s = attached(true);
    assert_eq!(s.set_mark(&ticket(2), MARK_LOGIN), OK);
    assert_eq!(s.mark(2), Mark::Login);
    let actions = s.take();
    assert!(actions.contains(&Action::Log("screen 2 mark login".into())));
    assert!(!actions.contains(&Action::Row), "2 is not in front");
    assert_eq!(s.set_mark(&ticket(1), MARK_LOGIN), OK);
    assert!(s.take().contains(&Action::Row), "1 is");
    assert_eq!(s.set_mark(&ticket(2), MARK_ADMIN), OK);
    assert_eq!(s.set_mark(&ticket(2), MARK_NONE), OK);
    assert!(s.take().contains(&Action::Log("screen 2 mark none".into())));
    assert_eq!(s.set_mark(&ticket(7), MARK_LOGIN), NOT_FOUND);
    assert_eq!(s.set_user(&ticket(2), "jeff"), OK);
    assert_eq!(s.user(2), "jeff");
    assert_eq!(s.set_user(&ticket(7), "jeff"), NOT_FOUND);
    s.detach(102);
    assert_eq!(s.set_mark(&ticket(2), MARK_LOGIN), NOT_FOUND);
    assert_eq!((s.mark(2), s.user(2)), (Mark::None, ""));
}

/// With `test_log_frames`, a user set on a screen is logged as `screen N user NAME` (and
/// one cleared as `screen N no user`; ruling K21), and only then; an unknown ticket logs
/// nothing.
#[test]
fn user_lines_with_test_log_frames() {
    let mut s = attached(true);
    let _ = s.take();
    assert_eq!(s.set_user(&ticket(2), "test"), OK);
    assert!(s.take().contains(&Action::Log("screen 2 user test".into())));
    assert_eq!(s.set_user(&ticket(2), ""), OK);
    assert!(s.take().contains(&Action::Log("screen 2 no user".into())));
    assert_eq!(s.set_user(&ticket(7), "test"), NOT_FOUND);
    assert!(!s.take().iter().any(|a| matches!(a, Action::Log(_))));
    let mut quiet = attached(false);
    let _ = quiet.take();
    assert_eq!(quiet.set_user(&ticket(2), "test"), OK);
    assert!(!quiet.take().iter().any(|a| matches!(a, Action::Log(_))));
}

/// `Unseen` counts only from the log screen; the test log says `unseen N` for N > 0 and
/// `log seen` when it returns to 0 (ruling H9).
#[test]
fn unseen_from_the_log_screen_only() {
    let mut s = attached(true);
    s.unseen(101, 5);
    assert_eq!(s.unseen_count(), 0);
    s.unseen(112, 3);
    assert_eq!(s.unseen_count(), 3);
    let actions = s.take();
    assert!(actions.contains(&Action::Log("unseen 3".into())));
    assert!(actions.contains(&Action::Row));
    s.unseen(112, 3);
    assert_eq!(s.take(), vec![], "no change, nothing to do");
    s.unseen(112, 0);
    assert!(s.take().contains(&Action::Log("log seen".into())));
}

/// Review Focus 5 (R97): a boot that never gets a console 1 (no Kura pool, so no second stage)
/// shows the log screen, where `kurafsd`'s line is. The log screen is in front from the start;
/// screen 1 attaching brings it forward, unless the user switched first; with nothing
/// attached, switching still works.
#[test]
fn console_one_does_not_cover_a_desktop_or_an_explicit_log_screen() {
    let mut s = state(false);
    s.supervise_desktop(true, 0);
    s.register_desktop().unwrap();
    assert_eq!(s.poll_start(1), Ok(true));
    assert_eq!(s.attach(101, 1, ticket(1)), OK);
    assert_eq!(s.front(), DESKTOP);
    let mut s = state(false);
    chord(&mut s, &[usage::LEFT_SUPER, usage::F12]);
    assert_eq!(s.attach(101, 1, ticket(1)), OK);
    assert_eq!(s.front(), LOG_SCREEN);
}

#[test]
fn log_screen_until_console_one() {
    // At start: the log screen in front. Its program attaching there gets `Front`.
    let mut s = state(true);
    assert_eq!(s.front(), LOG_SCREEN);
    assert_eq!(s.attach(112, LOG_SCREEN, ticket(12)), OK);
    assert!(sent(&s.take(), 112, &Event::Front));
    // Screen 1 attaching brings it forward: 12 gets `Back`, 1 is copied whole and gets
    // `Front` (its answer checked, as after a switch), and the row is drawn.
    assert_eq!(s.attach(101, 1, ticket(1)), OK);
    assert_eq!(s.front(), 1);
    let actions = s.take();
    assert!(sent(&actions, 112, &Event::Back));
    assert!(sent(&actions, 101, &Event::Front));
    assert!(actions.contains(&Action::Copy {
        screen: 1,
        rects: vec![s.whole()],
    }));
    assert!(actions.contains(&Action::Row));
    // Screen 1 again (console 1 restarted) while 1 is in front: in front, as before.
    s.detach(101);
    s.take();
    assert_eq!(s.attach(102, 1, ticket(1)), OK);
    assert_eq!(s.front(), 1);
    assert!(sent(&s.take(), 102, &Event::Front));

    // The user switches to 3 before screen 1 attaches: 3 stays in front after the attach.
    let mut user = state(false);
    assert_eq!(user.attach(112, LOG_SCREEN, ticket(12)), OK);
    chord(&mut user, &[usage::LEFT_SUPER, usage::F1 + 2]); // F3
    assert_eq!(user.front(), 3);
    user.take();
    assert_eq!(user.attach(101, 1, ticket(1)), OK);
    assert_eq!(user.front(), 3);
    let actions = user.take();
    assert!(!sent(&actions, 101, &Event::Front));
    assert!(!sent(&actions, 112, &Event::Back));

    // Nothing attached: a switch to 2 shows 2 (cleared: no program), back to 12 shows 12.
    let mut empty = state(false);
    chord(&mut empty, &[usage::LEFT_SUPER, usage::F1 + 1]); // F2
    assert_eq!(empty.front(), 2);
    assert!(empty.take().contains(&Action::Clear));
    chord(&mut empty, &[usage::LEFT_SUPER, usage::F12]);
    assert_eq!(empty.front(), LOG_SCREEN);
    assert!(empty.take().contains(&Action::Clear));
}

mod borrow;

mod login;
mod power;
mod prompt;
mod waiting;

#[test]
fn first_f6_requests_once_and_never_steals_a_console_on_restart() {
    let mut s = attached(false);
    let f6 = [usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6];
    chord(&mut s, &f6);
    assert!(!s.take_start());
    s.supervise_desktop(false, 1);
    assert!(!s.take_start());
    chord(&mut s, &f6);
    assert!(s.take_start());
    chord(&mut s, &f6);
    assert!(!s.take_start());
    assert_eq!(s.front(), 1);
    s.register_desktop().unwrap();
    assert_eq!(s.poll_start(10), Ok(true));
    assert_eq!(s.front(), 6);
    s.retire_desktop();
    s.register_desktop().unwrap();
    assert_eq!(s.poll_start(11), Ok(false));
    assert_eq!(s.front(), 1);
}

#[test]
fn splash_acknowledges_the_log_without_repainting_over_it() {
    let mut s = state(true);
    s.supervise_desktop(true, 0);
    assert!(s.take_start());
    assert_eq!(s.attach(112, LOG_SCREEN, ticket(LOG_SCREEN)), OK);
    s.damage(112, &[s.whole()]);
    let first = s.take_for_display(true);
    assert!(first.iter().any(|a| matches!(a, Action::Copy { .. })));
    assert!(first.contains(&Action::Check { screen: LOG_SCREEN }));
    assert!(sent(&first, 112, &Event::Shown));
    for count in 1..=1024 {
        s.unseen(112, count);
        s.damage(112, &[s.whole()]);
        let actions = s.take_for_display(true);
        assert!(sent(&actions, 112, &Event::Shown));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::Copy { .. } | Action::Row))
        );
    }
    // A non-splash launch and a cancelled splash both show fresh damage.
    for splash in [false, true] {
        if splash {
            s.cancel_start();
        }
        s.damage(112, &[s.whole()]);
        assert!(
            s.take_for_display(splash)
                .iter()
                .any(|a| matches!(a, Action::Copy { .. }))
        );
    }
}

#[test]
fn recovery_log_replaces_a_detached_console_without_entering_shutdown() {
    for detached in [true, false] {
        let mut s = attached(false);
        assert_eq!(s.front(), 1);
        if detached {
            assert_eq!(s.detach(101), Some(1));
            assert!(s.take().contains(&Action::Clear));
        }
        assert_eq!(s.show_recovery_log(10), OK);
        assert_eq!(s.front(), LOG_SCREEN);
        let actions = s.take();
        assert!(sent(&actions, 112, &Event::Front));
        assert!(actions.contains(&Action::Copy {
            screen: LOG_SCREEN,
            rects: vec![s.whole()],
        }));
        if !detached {
            assert_eq!(s.detach(101), Some(1));
            assert!(!s.take().contains(&Action::Clear));
        }
        assert!(!s.shutting_down());
        assert_eq!(s.attach(201, 1, ticket(1)), OK);
        assert_eq!(s.front(), LOG_SCREEN);
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
        assert_eq!(s.front(), 1);
    }
}

#[test]
fn recovery_log_cancels_the_splash_and_pending_foreground_switch() {
    let mut s = state(false);
    s.require_login();
    s.supervise_login_boot(0);
    assert!(s.splash_visible());
    assert_eq!(s.show_recovery_log(1), OK);
    assert!(!s.splash_visible());
    assert!(!s.take_start());
    assert_eq!(s.start_deadline(), None);
    assert_eq!(s.attach(112, LOG_SCREEN, ticket(LOG_SCREEN)), OK);
    assert!(sent(&s.take(), 112, &Event::Front));
    s.register_desktop().unwrap();
    assert_eq!(s.poll_start(2), Ok(false));
    assert_eq!(s.attach(101, 1, ticket(1)), OK);
    assert_eq!(s.front(), LOG_SCREEN);
    s.going_down(3);
    assert_eq!(s.show_recovery_log(4), BUSY);
    assert!(s.shutting_down());
    assert_eq!(s.front(), LOG_SCREEN);
}

#[test]
fn shutdown_during_a_splash_keeps_the_log_despite_late_registration() {
    let mut s = state(false);
    s.supervise_desktop(true, 0);
    assert!(s.take_start());
    assert!(s.splash_visible());
    s.going_down(1);
    assert_eq!(s.attach(101, 1, ticket(1)), OK);
    assert_eq!(s.front(), LOG_SCREEN);
    assert!(!s.splash_visible());
    assert_eq!(s.start_deadline(), None);
    s.register_desktop().unwrap();
    assert_eq!(s.poll_start(2), Ok(false));
    assert_eq!(s.front(), LOG_SCREEN);
}

#[test]
fn boot_deadline_escape_disconnect_and_function_keys_cancel_foregrounding() {
    for case in 0..5 {
        let mut s = attached(false);
        s.supervise_desktop(true, 1);
        assert!(s.take_start());
        match case {
            0 => assert!(s.poll_start(s.start_deadline().unwrap()).is_err()),
            1 => chord(&mut s, &[usage::ESCAPE]),
            2 => s.device_lost(),
            3 => chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x3a]),
            _ => s.cancel_start(),
        }
        assert_eq!(s.front(), if case == 1 { 12 } else { 1 });
        s.register_desktop().unwrap();
        assert_eq!(s.poll_start(100), Ok(false));
        assert_ne!(s.front(), 6);
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
        assert_eq!(s.front(), 6);
    }
}

#[test]
fn desktop_is_not_a_console_and_switches_are_ordered() {
    let mut s = attached(false);
    assert_eq!(s.attach(106, 6, ticket(6)), NOT_FOUND);
    assert_eq!(s.register_desktop(), Ok(()));
    assert_eq!(s.register_desktop(), Err(BUSY));
    assert_eq!(s.front(), 1);
    assert!(!s.pending_state().unwrap().enabled);
    s.take();
    s.input(&key(usage::LEFT_CTRL, 1));
    s.input(&key(usage::LEFT_ALT, 1));
    for f in [usage::F6, 0x3a, usage::F12, usage::F6] {
        s.input(&key(f, 1));
        s.input(&key(f, 2));
        s.input(&key(f, 0));
    }
    assert_eq!(s.front(), 6);
    let actions = s.take();
    let changes: Vec<_> = actions
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                conn,
                event: Event::Back,
            } => Some(-(*conn as i64)),
            Action::Send {
                conn,
                event: Event::Front,
            } => Some(*conn as i64),
            Action::Clear => Some(6),
            _ => None,
        })
        .collect();
    assert_eq!(changes, [-101, 6, 101, -101, 112, -112, 6]);
    assert!(keys_to(&actions, 101).contains(&(usage::LEFT_CTRL, 0)));
    assert_eq!(s.pending_state().unwrap().epoch, 4);
    s.sent_state();
    assert!(s.take_input().is_none());
    s.retire_desktop();
    assert_eq!(s.front(), 1);
    assert!(!s.has_desktop());
}
#[test]
fn trusted_prompt_and_loss_reset_the_seat() {
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(3, 0);
    chord(&mut s, &[usage::LEFT_SUPER, usage::F6]);
    s.sent_state();
    s.input(&key(4, 1));
    let asked = Asked {
        program: "test".into(),
        user: "guest".into(),
        action: "check".into(),
    };
    assert_eq!(s.prompt(9, &[0; 16], asked.clone()), OK);
    assert_eq!(s.mark(6), Mark::Admin);
    assert!(!s.pending_state().unwrap().enabled);
    s.sent_state();
    assert!(s.take_input().is_none());
    assert_eq!(s.take().last(), Some(&Action::Box { screen: 6 }));
    s.prompt_gone(9);
    assert!(s.pending_state().unwrap().enabled);
    let epoch = s.pending_state().unwrap().epoch;
    s.sent_state();
    s.input(&key(4, 0));
    for _ in 0..=crate::room::ROOM {
        s.input(&InputEvent {
            time_ns: LATER,
            ..key(4, 1)
        });
    }
    assert!(s.pending_state().unwrap().epoch > epoch);
    s.device_lost();
    assert!(s.take_input().is_none());
    for id in 10..12 {
        assert_eq!(s.prompt(id, &[0; 16], asked.clone()), OK);
    }
    s.retire_desktop();
    assert_eq!(s.front(), 3);
    assert_eq!(
        s.take()
            .iter()
            .filter(|a| matches!(
                a,
                Action::Answer {
                    answer: Answer::Cancelled,
                    ..
                }
            ))
            .count(),
        2
    );
    s.register_desktop().unwrap();
    s.retire_desktop();
    assert_eq!(s.front(), 3);
}

#[test]
fn prompt_interrupts_a_submission_and_lost_button_is_reset() {
    use crate::seat::{Presentation, Target};
    use sumi_proto::window::SeatDamage;
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 1);
    let epoch = s.pending_state().unwrap().epoch;
    s.sent_state();
    let mut copy = Presentation::default();
    copy.submit(
        SeatDamage {
            epoch,
            submission: 1,
            damage: screen::Damage {
                rects: vec![s.whole()],
            },
        },
        W,
        H,
        epoch,
    )
    .unwrap();
    s.input(&InputEvent {
        time_ns: 2,
        kind: input::BUTTON,
        code: 1,
        value: 1,
    });
    assert_eq!(s.take_input().unwrap().epoch, epoch);
    // The mouse disappears before the release.
    s.device_lost();
    assert!(s.pending_state().unwrap().epoch > epoch);
    assert_eq!(
        s.prompt(
            9,
            &[0; 16],
            Asked {
                program: "test".into(),
                user: "guest".into(),
                action: "check".into()
            }
        ),
        OK
    );
    let state = s.pending_state().unwrap();
    assert!(!state.enabled);
    assert_eq!(s.take().last(), Some(&Action::Box { screen: 6 }));
    copy.step(
        &state,
        Target {
            fb: &mut [],
            visible_rows: 0,
            pitch: W as usize,
            width: W as usize,
            scratch: &mut vec![],
        },
        |_, _| panic!("covered seat read"),
        || panic!("no presentation"),
    )
    .unwrap();
    assert!(!copy.owed.unwrap().presented);
    s.prompt_gone(9);
    assert!(s.pending_state().unwrap().enabled);
    for _ in 0..64 {
        s.retire_desktop();
        s.register_desktop().unwrap();
        assert_eq!(s.front(), 1);
    }
}

#[test]
fn two_busy_images_survive_a_blocked_release_and_a_switch() {
    use crate::seat::{Presentation, Target};
    use sumi_proto::window::{SeatState, seat};
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 1);
    let initial = s.pending_state().unwrap();
    s.sent_state();
    let mut copy = Presentation::default();
    let epoch = initial.epoch;
    let submit = |submission, slot| seat::Submit {
        generation: 7,
        epoch,
        slot,
        submission,
        damage: screen::Damage {
            rects: vec![screen::Rect {
                x: 1,
                y: 1,
                w: 1,
                h: 1,
            }],
        },
    };
    assert_eq!(
        copy.enqueue(submit(1, 0), 6, W, H, epoch),
        Err(sumi_proto::BAD_MESSAGE)
    );
    copy.enqueue(submit(1, 0), 7, W, H, epoch).unwrap();
    assert_eq!(
        copy.enqueue(submit(1, 1), 7, W, H, epoch),
        Err(sumi_proto::BAD_MESSAGE)
    );
    assert_eq!(
        copy.enqueue(submit(2, 0), 7, W, H, epoch),
        Err(sumi_proto::BUSY)
    );
    copy.enqueue(submit(2, 1), 7, W, H, epoch).unwrap();
    assert_eq!(
        copy.enqueue(submit(3, 0), 7, W, H, epoch),
        Err(sumi_proto::BUSY)
    );
    let mut scratch = vec![];
    let mut fb = vec![0; W as usize * 2];
    let target = Target {
        fb: &mut fb,
        visible_rows: 2,
        pitch: W as usize,
        width: W as usize,
        scratch: &mut scratch,
    };
    assert!(
        copy.step(
            &initial,
            target,
            |_, data| {
                data.fill(3);
                Ok(())
            },
            || 19
        )
        .unwrap()
    );
    assert_eq!(fb[W as usize + 1], 0x03030303);
    copy.completed.take().unwrap();
    copy.finished(33);
    let mut events = vec![];
    let mut buf = [0; 2048];
    assert!(
        copy.flush(
            &mut s,
            &mut buf,
            |msg| {
                if !events.is_empty() {
                    return Err("blocked");
                }
                events.push(msg.to_vec());
                Ok(())
            },
            || "bad"
        )
        .is_err()
    );
    let first = seat::Outcome::decode(&events[0]).unwrap();
    assert_eq!(
        (
            first.slot,
            first.submission,
            first.copy_ns,
            first.backend_ns
        ),
        (0, 1, 19, 33)
    );
    assert_eq!(copy.slot(), 0);
    s.switch(1, 2);
    let covered = s.pending_state().unwrap();
    assert!(!covered.enabled);
    let mut deliver = |copy: &mut Presentation| {
        copy.flush(
            &mut s,
            &mut buf,
            |m| {
                events.push(m.to_vec());
                Ok(())
            },
            || "bad",
        )
        .unwrap();
    };
    deliver(&mut copy);
    assert_eq!(copy.slot(), 1);
    let target = Target {
        fb: &mut [],
        visible_rows: 0,
        pitch: W as usize,
        width: W as usize,
        scratch: &mut scratch,
    };
    assert!(
        copy.step(
            &covered,
            target,
            |_, _| panic!("queued read after switch"),
            || panic!("stale clock")
        )
        .unwrap()
    );
    assert!(copy.completed.is_none());
    deliver(&mut copy);
    deliver(&mut copy);
    assert_eq!(events.len(), 5);
    assert_eq!(SeatState::decode(&events[1]).unwrap().epoch, covered.epoch);
    assert_eq!(seat::Release::decode(&events[2]).unwrap().submission, 1);
    let skipped = seat::Outcome::decode(&events[3]).unwrap();
    assert_eq!(
        (skipped.submission, skipped.slot, skipped.epoch),
        (2, 1, epoch)
    );
    assert!(!skipped.presented);
    assert_eq!(seat::Release::decode(&events[4]).unwrap().submission, 2);
}

#[test]
fn blocked_seat_preserves_state_and_exactly_one_outcome() {
    use crate::seat::Presentation;
    use sumi_proto::window::{SeatInput, SeatShown, SeatState};
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 0);
    let mut copy = Presentation::default();
    let mut buf = [0; 2048];
    copy.owed = Some(SeatShown {
        submission: 1,
        presented: false,
        time_ns: 0,
    });
    assert!(
        copy.flush(&mut s, &mut buf, |_| Err("full"), || "bad")
            .is_err()
    );
    s.switch(1, 1);
    s.switch(6, 2);
    let epoch = s.pending_state().unwrap().epoch;
    let mut messages = vec![];
    copy.flush(
        &mut s,
        &mut buf,
        |m| {
            messages.push(m.to_vec());
            Ok(())
        },
        || "bad",
    )
    .unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(SeatState::decode(&messages[0]).unwrap().epoch, epoch);
    assert_eq!(SeatShown::decode(&messages[1]).unwrap().submission, 1);
    s.input(&key(4, 1));
    assert!(
        copy.flush(&mut s, &mut buf, |_| Err("full"), || "bad")
            .is_err()
    );
    // A full channel is no loss: the press waits, and its release goes with it.
    assert!(s.pending_state().is_none());
    s.input(&key(4, 0));
    copy.flush(
        &mut s,
        &mut buf,
        |m| {
            messages.push(m.to_vec());
            Ok(())
        },
        || "bad",
    )
    .unwrap();
    assert_eq!(messages.len(), 3);
    let input = SeatInput::decode(&messages[2]).unwrap();
    assert_eq!((input.epoch, input.input.events.len()), (epoch, 2));
    s.retire_desktop();
    assert_eq!(s.front(), 1);
}

fn mouse(value: i32) -> InputEvent {
    InputEvent {
        kind: input::BUTTON,
        code: 1,
        value,
        time_ns: 10,
    }
}

#[test]
fn disconnected_controls_need_a_break_even_with_a_new_decoder() {
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.input(&key(usage::LEFT_SUPER, 1));
    s.input(&key(4, 1));
    s.input(&mouse(1));
    s.take();
    s.disconnected();
    let released = keys_to(&s.take(), 101);
    assert_eq!(released, [(4, 0), (usage::LEFT_SUPER, 0)]);
    s.device_lost(); // reopen
    s.input(&key(usage::LEFT_SUPER, 1));
    s.input(&key(4, 1));
    s.input(&key(4, 2));
    s.input(&mouse(1));
    s.input(&mouse(0));
    s.input(&key(usage::LEFT_SUPER, 0));
    s.input(&key(4, 0));
    assert!(s.take().is_empty());
    chord_at(&mut s, LATER, &[4]);
    assert_eq!(keys_to(&s.take(), 101), [(4, 1), (4, 0)]);
}

#[test]
fn a_blocked_button_release_waits_and_goes_before_the_motion() {
    use crate::seat::Presentation;
    use sumi_proto::window::SeatInput;
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 0);
    s.sent_state();
    let mut p = Presentation::default();
    let mut buf = [0; 2048];
    s.input(&mouse(1));
    s.input(&key(usage::LEFT_SUPER, 1));
    let before = s.take_input().unwrap().epoch;
    s.input(&mouse(0));
    for _ in 0..2 {
        assert!(
            p.flush(&mut s, &mut buf, |_| Err("blocked"), || "bad")
                .is_err()
        );
        assert!(s.pending_state().is_none());
    }
    s.input(&key(usage::LEFT_SUPER, 2));
    s.input(&key(usage::LEFT_SUPER, 0));
    // It is up already.
    s.input(&mouse(0));
    s.input(&InputEvent {
        kind: input::REL,
        code: 0,
        value: 1,
        time_ns: 12,
    });
    let mut sent = vec![];
    p.flush(
        &mut s,
        &mut buf,
        |b| {
            sent.push(b.to_vec());
            Ok(())
        },
        || "bad",
    )
    .unwrap();
    assert_eq!(sent.len(), 1);
    let input = SeatInput::decode(&sent[0]).unwrap();
    assert_eq!(input.epoch, before);
    let events: Vec<_> = input
        .input
        .events
        .iter()
        .map(|e| (e.kind, e.code, e.value, e.mods))
        .collect();
    assert_eq!(
        events,
        [
            (input::BUTTON, 1, 0, mods::SUPER),
            (input::KEY, usage::LEFT_SUPER, 2, mods::SUPER),
            (input::KEY, usage::LEFT_SUPER, 0, 0),
            (input::REL, 0, 1, 0),
        ]
    );
}

#[test]
fn in_band_reset_cannot_invoke_a_shortcut_or_confirm_a_prompt() {
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.input(&key(usage::LEFT_SUPER, 1));
    s.reset_reader(false);
    s.input(&key(usage::LEFT_SUPER, 2));
    chord(&mut s, &[usage::F6]);
    assert_eq!(s.front(), 1);
    let asked = Asked {
        program: "test".into(),
        user: "guest".into(),
        action: "check".into(),
    };
    assert_eq!(s.prompt(7, &[0; 16], asked), OK);
    s.has_been_read();
    chord_at(&mut s, LATER, &[4]);
    s.take();
    s.reset_reader(false);
    s.has_been_read();
    for code in [usage::BACKSPACE, usage::ENTER, 4] {
        s.input(&key(code, 2));
        s.input(&key(code, 0));
    }
    assert_eq!(s.shown_box(1).unwrap().typed, 1);
    assert!(s.take().is_empty());
}

#[test]
fn submit_pointer_reserves_both_credits_and_waits_for_its_image() {
    use crate::seat::Presentation;
    use sumi_proto::{scanout::Command, window::seat};
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(DESKTOP, 1);
    let state = s.pending_state().unwrap();
    s.sent_state();
    let epoch = state.epoch;
    let full = s.whole();
    let frame = |submission, slot| seat::Submit {
        generation: 7,
        epoch,
        submission,
        slot,
        damage: screen::Damage { rects: vec![full] },
    };
    let pointer = |serial| seat::Pointer {
        generation: 7,
        epoch,
        serial,
        x: 1,
        y: 2,
        ink: 3,
        paper: 4,
        picking: false,
    };
    let mut copy = Presentation::default();
    let enqueue =
        |copy: &mut Presentation, f, p| copy.enqueue_with_pointer(f, Some(p), 7, W, H, epoch);
    assert_eq!(
        enqueue(&mut copy, frame(1, 0), pointer(1)),
        Err(BAD_MESSAGE)
    );
    copy.pointer = Some(Default::default());
    assert_eq!(
        enqueue(&mut copy, frame(1, 0), seat::Pointer { x: W, ..pointer(1) }),
        Err(BAD_MESSAGE)
    );
    assert_eq!(
        enqueue(
            &mut copy,
            frame(1, 0),
            seat::Pointer {
                epoch: epoch + 1,
                ..pointer(1)
            }
        ),
        Err(BAD_MESSAGE)
    );
    assert!(!copy.active());
    copy.enqueue(frame(1, 0), 7, W, H, epoch).unwrap();
    let (first, _) = copy.direct(&state).unwrap();
    copy.retire_direct(first, true, 10, 12).unwrap();
    let mut buf = [0; 512];
    copy.flush(
        &mut s,
        &mut buf,
        |b| seat::DirectDone::decode(b).map(drop),
        || BAD_MESSAGE,
    )
    .unwrap();
    let plane = copy.pointer.as_mut().unwrap();
    plane.enqueue(pointer(1), 7, epoch, (W, H)).unwrap();
    plane.issue(Some(epoch), 14, |_| Some(())).unwrap();
    plane.finish(true, 15).unwrap();
    plane
        .flush(
            &mut buf,
            |b| seat::PointerDone::decode(b).map(drop),
            || BAD_MESSAGE,
        )
        .unwrap();

    copy.enqueue(frame(2, 1), 7, W, H, epoch).unwrap();
    assert_eq!(enqueue(&mut copy, frame(3, 1), pointer(2)), Err(BUSY));
    assert_eq!(
        enqueue(&mut copy, frame(3, 0), pointer(1)),
        Err(BAD_MESSAGE)
    );
    let n = seat::SubmitPointer::new(frame(3, 0), pointer(2))
        .encode(&mut buf)
        .unwrap();
    let (f, p) = seat::SubmitPointer::decode(&buf[..n]).unwrap().parts();
    enqueue(&mut copy, f, p).unwrap();
    assert!(!copy.pointer_ready(), "earlier image is first in FIFO");
    let (second, _) = copy.direct(&state).unwrap();
    copy.retire_direct(second, true, 17, 18).unwrap();
    assert!(!copy.pointer_ready());
    copy.flush(
        &mut s,
        &mut buf,
        |b| seat::DirectDone::decode(b).map(drop),
        || BAD_MESSAGE,
    )
    .unwrap();
    assert!(copy.pointer_ready());
    let (third, _) = copy.direct(&state).unwrap();
    let (cmd, _) = copy
        .pointer
        .as_mut()
        .unwrap()
        .issue::<()>(Some(epoch), 20, |_| panic!("unexpected upload"))
        .unwrap();
    assert!(matches!(cmd, Command::Move { visible: true, .. }));
    assert_eq!(copy.retire_post(second, 20, 23), Err(BAD_MESSAGE));
    assert_eq!(copy.retire_post(third, 19, 23), Err(BAD_MESSAGE));
    assert!(copy.owed.is_none());
    assert_eq!(copy.retire_post(third, 20, 23), Ok(pointer(2)));
    assert_eq!(copy.retire_post(third, 20, 23), Err(BAD_MESSAGE));
    // Atomic backpressure retains both credits and never duplicates
    // either acknowledgement on retry.
    assert_eq!(
        copy.flush(
            &mut s,
            &mut buf,
            |b| {
                seat::PostDone::decode(b)?;
                Err(BUSY)
            },
            || BAD_MESSAGE
        ),
        Err(BUSY)
    );
    assert!(copy.owed.is_some());
    assert!(copy.pointer.as_ref().unwrap().busy());
    let mut replies = vec![];
    for _ in 0..2 {
        copy.flush(
            &mut s,
            &mut buf,
            |b| {
                replies.push(seat::PostDone::decode(b)?);
                Ok(())
            },
            || BAD_MESSAGE,
        )
        .unwrap();
    }
    assert_eq!(replies.len(), 1);
    let (image, done) = replies[0].parts();
    assert_eq!(
        (
            image.submission,
            image.ready_ns,
            image.backend_ns,
            image.released_ns
        ),
        (3, 20, 23, 23)
    );
    assert_eq!(
        [done],
        [seat::PointerDone {
            generation: 7,
            epoch,
            serial: 2,
            presented: true,
            ready_ns: 20,
            backend_ns: 23,
        }]
    );
}

#[test]
fn loss_before_a_queued_console_switch_blocks_both_key_and_click() {
    let mut s = attached(false);
    s.require_visible_prompt();
    s.register_desktop().unwrap();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    assert_eq!(s.front(), DESKTOP);
    s.take();
    s.sent_state();

    let mut seat = crate::seat::Presentation::default();
    assert_eq!(
        seat.flush_control(
            true,
            &mut s,
            &mut [0; 512],
            |_| panic!("old seat write"),
            || BAD_MESSAGE
        ),
        Ok(false)
    );
    // A zero-deadline port wait may still return a queued input packet.
    s.output_lost();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
    s.input(&key(4, 1));
    s.input(&mouse(1));
    let actions = s.take_for_display(false);
    assert_eq!(s.front(), 1);
    assert!(sent(&actions, 101, &Event::Front));
    let presses: Vec<_> = actions
        .iter()
        .filter_map(|a| match a {
            Action::Send {
                conn: 101,
                event: Event::Input(events),
            } => Some(events),
            _ => None,
        })
        .flatten()
        .filter(|e| e.value == 1)
        .map(|e| (e.kind, e.code))
        .collect();
    assert!(presses.is_empty(), "presses sent to console 1: {presses:?}");
}

#[test]
fn failed_pointer_publish_suppresses_input_until_output_withdrawal() {
    use crate::seat::Presentation;
    use sumi_proto::window::{SeatInput, SeatState, seat};

    for failed in [true, false] {
        let mut s = attached(false);
        s.register_desktop().unwrap();
        s.switch(DESKTOP, 1);
        let epoch = s.pending_state().unwrap().epoch;
        s.sent_state();
        let mut copy = Presentation::default();
        let plane = copy.pointer.get_or_insert_default();
        plane.displayed(epoch);
        let request = seat::Pointer {
            generation: 7,
            epoch,
            serial: 1,
            x: 10,
            y: 20,
            ink: 3,
            paper: 4,
            picking: false,
        };
        plane.enqueue(request, 7, epoch, (W, H)).unwrap();
        let command = plane.issue(Some(epoch), 14, |_| Some(())).unwrap();
        s.input(&key(4, 1));
        s.input(&mouse(1));
        // A failed driver write or wait registration sets reset_needed.
        // The loop can attempt control delivery before it takes that loss.
        let publish = |_| if failed { Err(BUSY) } else { Ok(()) };
        let loss_pending = publish(command).is_err();
        let mut buf = [0; 512];
        let mut sent = vec![];
        let mut flush =
            |copy: &mut Presentation, s: &mut State, pending, sent: &mut Vec<Vec<u8>>| {
                copy.flush_control(
                    pending,
                    s,
                    &mut buf,
                    |b| {
                        sent.push(b.to_vec());
                        Ok(())
                    },
                    || BAD_MESSAGE,
                )
                .unwrap()
            };
        flush(&mut copy, &mut s, loss_pending, &mut sent);
        if !failed {
            assert_eq!(sent.len(), 1);
            let input = SeatInput::decode(&sent[0]).unwrap();
            assert_eq!((input.epoch, input.input.events.len()), (epoch, 2));
            continue;
        }
        assert!(
            sent.is_empty(),
            "old-epoch input escaped after a failed publish"
        );
        s.input(&key(5, 1));
        assert!(!flush(&mut copy, &mut s, loss_pending, &mut sent));
        assert!(sent.is_empty());
        s.output_lost();
        copy.pointer.as_mut().unwrap().withdrawn();
        copy.backend_lost();
        assert!(flush(&mut copy, &mut s, false, &mut sent));
        assert_eq!(sent.len(), 2);
        let withdrawn = SeatState::decode(&sent[0]).unwrap();
        assert!(!withdrawn.enabled && withdrawn.epoch > epoch);
        let done = seat::PointerDone::decode(&sent[1]).unwrap();
        assert!(!done.presented && done.epoch == epoch);
        assert!(s.take_input().is_none());
    }
}

#[test]
fn pointer_credit_and_input_are_independent_of_the_direct_image_loan() {
    use crate::seat::Presentation;
    use sumi_proto::{
        scanout::Command,
        window::{SeatInput, SeatState, seat},
    };
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(DESKTOP, 1);
    let current = s.pending_state().unwrap();
    let epoch = current.epoch;
    s.sent_state();
    let mut copy = Presentation::default();
    copy.pointer = Some(Default::default());
    let full = s.whole();
    let submit = |submission, slot| seat::Submit {
        generation: 42,
        slot,
        epoch,
        submission,
        damage: screen::Damage { rects: vec![full] },
    };
    copy.enqueue(submit(1, 0), 42, W, H, epoch).unwrap();
    copy.enqueue(submit(2, 1), 42, W, H, epoch).unwrap();
    let (frame, _) = copy.direct(&current).unwrap();
    copy.retire_direct(frame, true, 10, 12).unwrap();
    let mut buf = [0; 512];
    copy.flush(
        &mut s,
        &mut buf,
        |b| {
            assert_eq!(seat::DirectDone::decode(b)?.submission, 1);
            Ok(())
        },
        || BAD_MESSAGE,
    )
    .unwrap();
    let next = copy.direct(&current).unwrap();
    let pointer = |serial| seat::Pointer {
        generation: 42,
        epoch,
        serial,
        x: 1,
        y: 2,
        ink: 3,
        paper: 4,
        picking: false,
    };
    let plane = copy.pointer.as_mut().unwrap();
    plane.enqueue(pointer(1), 42, epoch, (W, H)).unwrap();
    assert!(matches!(
        plane.issue(Some(epoch), 14, |_| Some(())),
        Some((Command::Cursor { .. }, _))
    ));
    s.input(&mouse(1));
    copy.flush_ready(
        &mut s,
        &mut buf,
        |b| {
            assert_eq!(SeatInput::decode(b)?.epoch, epoch);
            Ok(())
        },
        || BAD_MESSAGE,
        false,
    )
    .unwrap();
    copy.pointer.as_mut().unwrap().finish(true, 15).unwrap();
    assert_eq!(
        copy.flush_ready(&mut s, &mut buf, |_| Err(BUSY), || BAD_MESSAGE, false),
        Err(BUSY)
    );
    assert_eq!(
        copy.pointer
            .as_mut()
            .unwrap()
            .enqueue(pointer(2), 42, epoch, (W, H)),
        Err(BUSY)
    );
    let mut messages = vec![];
    let mut send = |b: &[u8]| {
        messages.push(b.to_vec());
        Ok(())
    };
    copy.flush_ready(&mut s, &mut buf, &mut send, || BAD_MESSAGE, false)
        .unwrap();
    assert_eq!(copy.direct(&current).unwrap(), next);
    let plane = copy.pointer.as_mut().unwrap();
    plane.enqueue(pointer(2), 42, epoch, (W, H)).unwrap();
    assert!(matches!(
        plane.issue::<()>(Some(epoch), 17, |_| panic!()),
        Some((Command::Move { .. }, None))
    ));
    s.switch(1, 18);
    copy.flush_ready(&mut s, &mut buf, &mut send, || BAD_MESSAGE, false)
        .unwrap();
    // The device barrier has retired the old image and plane.
    assert!(copy.pointer.as_mut().unwrap().withdrawn());
    for _ in 0..2 {
        copy.flush_ready(&mut s, &mut buf, &mut send, || BAD_MESSAGE, false)
            .unwrap();
    }
    assert_eq!(messages.len(), 3);
    let accepted = seat::PointerDone::decode(&messages[0]).unwrap();
    assert_eq!(
        (accepted.serial, accepted.ready_ns, accepted.backend_ns),
        (1, 14, 15)
    );
    assert!(!SeatState::decode(&messages[1]).unwrap().enabled);
    let stale = seat::PointerDone::decode(&messages[2]).unwrap();
    assert_eq!(
        (stale.serial, stale.epoch, stale.presented),
        (2, epoch, false)
    );
    assert!(copy.direct(&s.desktop_state().unwrap()).is_none());
    assert_eq!(
        (copy.slot(), copy.read_bytes, copy.written_bytes),
        (1, 0, 0)
    );
}

#[test]
fn no_direct_release_until_reader_proof_even_after_a_switch() {
    use crate::seat::Presentation;
    use sumi_proto::scanout::pool::{CAP_PAIR, CAP_POOL, Request};
    use sumi_proto::window::{SeatState, seat};
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 1);
    let current = s.pending_state().unwrap();
    s.sent_state();
    let epoch = current.epoch;
    let mut p = Presentation::default();
    let submit = |submission, slot| seat::Submit {
        generation: 5,
        epoch,
        slot,
        submission,
        damage: screen::Damage {
            rects: vec![
                screen::Rect {
                    x: 3,
                    y: 1,
                    w: 2,
                    h: 2,
                },
                screen::Rect {
                    x: 1,
                    y: 4,
                    w: 2,
                    h: 1,
                },
            ],
        },
    };
    p.enqueue(submit(1, 0), 5, W, H, epoch).unwrap();
    let (f, damage) = p.direct(&current).unwrap();
    assert_eq!(
        damage.bounds,
        screen::Rect {
            x: 1,
            y: 1,
            w: 4,
            h: 4
        }
    );
    assert!(matches!(
        damage.request(f, 9, CAP_POOL | CAP_PAIR),
        Request::Pair { damage, .. }
            if damage.as_slice() == submit(1, 0).damage.rects.as_slice()
    ));
    p.enqueue(submit(2, 1), 5, W, H, epoch).unwrap();
    s.switch(1, 2);
    assert!(p.direct(&s.desktop_state().unwrap()).is_none());
    let mut events = vec![];
    let mut buf = [0; 2048];
    let mut flush = |p: &mut Presentation, ready| {
        p.flush_ready(
            &mut s,
            &mut buf,
            |b| {
                events.push(b.to_vec());
                Ok(())
            },
            || (),
            ready,
        )
    };
    flush(&mut p, false).unwrap();
    assert!(
        p.retire_direct(
            crate::scanout::Frame {
                epoch: epoch + 1,
                ..f
            },
            false,
            15,
            20
        )
        .is_err()
    );
    flush(&mut p, false).unwrap();
    p.retire_direct(f, false, 15, 21).unwrap();
    assert!(p.retire_direct(f, false, 15, 21).is_err());
    assert_eq!(p.slot(), 0);
    flush(&mut p, true).unwrap();
    assert_eq!(events.len(), 3);
    assert!(!SeatState::decode(&events[0]).unwrap().enabled);
    assert!(!seat::Outcome::decode(&events[1]).unwrap().presented);
    assert_eq!(seat::Release::decode(&events[2]).unwrap().slot, 0);
    assert_eq!((p.slot(), p.read_bytes, p.written_bytes), (1, 0, 0));
}

#[test]
fn button_released_during_output_loss_is_not_stuck() {
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 0);
    s.sent_state();
    s.input(&mouse(1));
    s.output_lost();
    s.input(&mouse(0));
    assert!(s.take_input().is_none());
    assert!(s.output_restored());
    s.sent_state();
    s.replacement_painted();
    s.replacement_displayed(5);
    s.input(&mouse(1));
    s.input(&mouse(0));
    assert_eq!(s.take_input().unwrap().input.events.len(), 2);
}

#[test]
fn shutdown_during_a_lost_reader_keeps_the_log_through_rebind() {
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 0);
    s.output_lost();
    s.going_down(1);
    assert!(s.output_restored());
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    assert_eq!(s.front(), LOG_SCREEN);
    assert!(!s.desktop_state().unwrap().enabled);
}

#[test]
fn direct_success_retries_one_atomic_packet_with_explicit_release_and_no_copy_time() {
    use crate::seat::Presentation;
    use sumi_proto::window::seat;
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 1);
    let current = s.pending_state().unwrap();
    s.sent_state();
    let mut p = Presentation::default();
    let epoch = current.epoch;
    let submit = |submission, slot| seat::Submit {
        generation: 42,
        epoch,
        submission,
        slot,
        damage: screen::Damage {
            rects: vec![s.whole()],
        },
    };
    p.enqueue(submit(1, 0), 42, W, H, epoch).unwrap();
    let (frame, _) = p.direct(&current).unwrap();
    p.enqueue(submit(2, 1), 42, W, H, epoch).unwrap();
    p.retire_direct(frame, true, 15, 21).unwrap();
    let mut buf = [0; 128];
    let mut original = Vec::new();
    assert_eq!(
        p.flush(
            &mut s,
            &mut buf,
            |b| {
                original.extend_from_slice(b);
                Err(BUSY)
            },
            || BAD_MESSAGE
        ),
        Err(BUSY)
    );
    assert_eq!(p.slot(), 0);
    let mut packets = vec![];
    p.flush(
        &mut s,
        &mut buf,
        |b| {
            packets.push(b.to_vec());
            Ok(())
        },
        || BAD_MESSAGE,
    )
    .unwrap();
    assert_eq!(packets, [original]);
    let d = seat::DirectDone::decode(&packets[0]).unwrap();
    assert_eq!(
        (d.generation, d.epoch, d.submission, d.slot),
        (42, epoch, 1, 0)
    );
    assert_eq!((d.ready_ns, d.backend_ns, d.released_ns), (15, 21, 21));
    assert!(seat::Outcome::decode(&packets[0]).is_err());
    assert_eq!(p.slot(), 1);
}
