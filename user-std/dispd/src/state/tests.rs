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
    for &c in codes {
        s.input(&key(c, 1));
    }
    for &c in codes.iter().rev() {
        s.input(&key(c, 0));
    }
}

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
    assert_eq!(s.front(), 1);
    assert_eq!(s.attach(1, 2, ticket(2)), OK);
    assert_eq!(s.attach(2, 2, ticket(9)), BUSY, "screen 2 is taken");
    assert_eq!(s.attach(1, 3, ticket(3)), BUSY, "connection 1 is a screen");
    assert_eq!(s.screen_of(1), Some(2));
    assert_eq!(s.screen_of(2), None);
    // Not in front: no `Front`.
    assert!(!sent(&s.take(), 1, &Event::Front));
    // In front: `Front`, once the reply is out.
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

mod borrow;

mod prompt;
