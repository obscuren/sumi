//! The line that the person types, and the pause after a loss.
use super::*;

const MS: u64 = 1_000_000;

/// No window is there. This is only about the line.
const NOTHING: Sight = Sight {
    now: 0,
    owner: None,
    next: None,
    seen: false,
    in_view: false,
    undrawn: false,
    menu: false,
    front: None,
    behind: None,
    front_since: 0,
    shown: 0,
    painted: 0,
    raised: 0,
    raises: 0,
    raises_shown: 0,
    chooser: None,
};
/// One key at `ms`, and whether presses are held back after it.
fn key(p: &mut Keys, ms: u64, code: u16, value: i32) -> bool {
    let e = ScreenInput {
        time_ns: ms * MS,
        kind: KEY,
        code,
        value,
        mods: 0,
    };
    let _ = p.hear(&e, &NOTHING);
    !p.whole()
}
#[test]
fn a_press_half_a_second_after_the_last_key_ends_it() {
    for (next, waits) in [(1499, true), (1500, false)] {
        let mut p = Keys::default();
        assert!(!key(&mut p, 1000, 4, 1));
        assert!(!key(&mut p, 1010, 4, 0));
        p.lose(0);
        assert!(!p.whole());
        assert_eq!(key(&mut p, next, 5, 1), waits);
    }
    // Each press and each repeat starts the half second again. A release
    // does not.
    let mut p = Keys::default();
    p.lose(0);
    for (ms, value) in [(100, 1), (500, 2), (900, 2), (1300, 0)] {
        assert!(key(&mut p, ms, 4, value));
    }
    assert!(key(&mut p, 1399, 5, 1) && key(&mut p, 1400, 5, 0));
    assert!(!key(&mut p, 1899, 5, 1));
}
#[test]
fn a_key_that_is_down_holds_it() {
    let mut p = Keys::default();
    key(&mut p, 100, 0xe1, 1);
    p.lose(0);
    assert!(key(&mut p, 900, 4, 1) && key(&mut p, 900, 4, 0));
    assert!(key(&mut p, 1000, 0xe1, 0));
    // The same key again: its release was lost, or it would hold for ever.
    assert!(key(&mut p, 1000, 4, 1));
    assert!(!key(&mut p, 1500, 4, 1));
    // Codes that no key has.
    assert!(!key(&mut p, 1500, 256, 1) && !key(&mut p, 1500, u16::MAX, 0));
}
#[test]
fn a_key_that_hangs_does_not_hold_it() {
    // Repeating or not. A modifier can hold it for ever.
    for (code, value, waits) in [(4, 0, false), (4, 2, false), (0xe1, 0, true)] {
        let mut p = Keys::default();
        key(&mut p, 100, code, 1);
        p.lose(0);
        for ms in (600..10_100).step_by(100) {
            if value == 2 {
                key(&mut p, ms, code, value);
            }
        }
        // Another key does not count before the ten seconds are over.
        assert!(key(&mut p, 10_099, 5, 1) && key(&mut p, 10_099, 5, 0));
        for ms in (10_100..10_700).step_by(30) {
            if value == 2 {
                key(&mut p, ms, code, value);
            }
        }
        assert_eq!(key(&mut p, 10_700, 5, 1), waits, "{code:#x} {value}");
    }
}
#[test]
fn what_makes_a_hole_in_a_line() {
    for (kind, code, value, hole) in [
        (KEY, 4, 1, true),
        (KEY, 4, 2, true),
        (KEY, 4, 0, false),
        (KEY, 0xdf, 1, true),
        (KEY, 0xe0, 1, false),
        (KEY, 0xe1, 2, false),
        (sumi_proto::input::BUTTON, 1, 1, false),
    ] {
        assert_eq!(types(kind, code, value), hole, "{kind} {code} {value}");
    }
}
/// windowd can be behind. Nobody could see the loss before it happened, so a
/// gap between two older keys is no pause.
#[test]
fn the_pause_begins_with_the_loss_if_that_is_later() {
    for (next, waits) in [(4499, true), (4500, false)] {
        let mut p = Keys::default();
        key(&mut p, 1000, 4, 1);
        key(&mut p, 1000, 4, 0);
        p.lose(4000 * MS);
        assert!(key(&mut p, 1550, 5, 1) && key(&mut p, 1550, 5, 0));
        assert_eq!(key(&mut p, next, 6, 1), waits);
    }
    // Clocks of two processors can differ a little.
    let mut p = Keys::default();
    key(&mut p, 1000, 4, 1);
    key(&mut p, 1000, 4, 0);
    p.lose(900 * MS);
    assert!(key(&mut p, 1499, 5, 1));
    let mut p = Keys::default();
    key(&mut p, 1000, 4, 1);
    key(&mut p, 990, 5, 1);
    p.lose(0);
    assert_eq!(p.lost_deadline(), 1500 * MS);
}
#[test]
fn a_new_epoch_ends_it_and_the_line_for_the_log_stays() {
    let mut p = Keys::default();
    key(&mut p, 100, 4, 1);
    assert!(p.whole() && p.lost_deadline() == u64::MAX && !p.take_lost(u64::MAX));
    p.lose(0);
    p.epoch();
    assert!(p.whole());
    assert!(!p.take_lost(PAUSE_NS - 1) && p.take_lost(PAUSE_NS));
    p.lose(0);
    assert!(!key(&mut p, 600, 5, 1));
    // What was started before it is not waited for either.
    p.start(None, 700 * MS, &NOTHING);
    assert!(!p.whole());
    p.epoch();
    assert!(p.whole());
}
#[test]
fn one_line_for_all_that_was_lost_until_the_pause() {
    let mut p = Keys::default();
    key(&mut p, 100, 4, 1);
    p.lose(0);
    key(&mut p, 300, 5, 1);
    p.lose(0);
    assert_eq!(p.lost_deadline(), 800 * MS);
    assert!(!p.take_lost(800 * MS - 1) && p.take_lost(800 * MS));
    assert!(!p.take_lost(u64::MAX) && p.lost_deadline() == u64::MAX);
    // The pause itself goes on until the next press.
    assert!(!p.whole());
}
