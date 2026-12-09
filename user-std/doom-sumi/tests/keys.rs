//! Doom's keys (plan 7.5 Task 3): what `DG_GetKey` hands Doom for the keys of a borrowed
//! screen's input channel (USB HID usages), and that no key stays "held" when its release is
//! lost on switching away (Review Focus 5).

use doom_sumi::keys::{
    KEY_DOWNARROW, KEY_ENTER, KEY_ESCAPE, KEY_FIRE, KEY_LALT, KEY_LEFTARROW, KEY_RIGHTARROW,
    KEY_RSHIFT, KEY_UPARROW, KEY_USE, Keys, doom_key,
};

/// HID usages (page 7) of the keys the tests press.
const ESC: u16 = 0x29;
const ENTER: u16 = 0x28;
const SPACE: u16 = 0x2C;
const RIGHT: u16 = 0x4F;
const LEFT: u16 = 0x50;
const DOWN: u16 = 0x51;
const UP: u16 = 0x52;
const LEFT_CTRL: u16 = 0xE0;
const LEFT_SHIFT: u16 = 0xE1;
const LEFT_ALT: u16 = 0xE2;
const RIGHT_CTRL: u16 = 0xE4;
const A: u16 = 0x04;
const Y: u16 = 0x1C;
const ONE: u16 = 0x1E;
const ZERO: u16 = 0x27;
const F1: u16 = 0x3A;

/// `sumi_proto::input::KEY`: the kind of a key event.
const KEY: u16 = 1;
const DOWN_V: i32 = 1;
const UP_V: i32 = 0;

fn drain(keys: &mut Keys) -> Vec<(bool, u8)> {
    std::iter::from_fn(|| keys.pop()).collect()
}

/// The keys the scripted quit and play use: the arrows, Ctrl (fire), Space (use), Shift (run),
/// Alt (strafe), Esc, Enter, `y`, letters and digits; and keys Doom has no code for.
#[test]
fn keys_map_arrows_ctrl_space() {
    assert_eq!(doom_key(UP), Some(KEY_UPARROW));
    assert_eq!(doom_key(DOWN), Some(KEY_DOWNARROW));
    assert_eq!(doom_key(LEFT), Some(KEY_LEFTARROW));
    assert_eq!(doom_key(RIGHT), Some(KEY_RIGHTARROW));
    assert_eq!(doom_key(LEFT_CTRL), Some(KEY_FIRE));
    assert_eq!(doom_key(RIGHT_CTRL), Some(KEY_FIRE));
    assert_eq!(doom_key(SPACE), Some(KEY_USE));
    assert_eq!(doom_key(LEFT_SHIFT), Some(KEY_RSHIFT));
    assert_eq!(doom_key(LEFT_ALT), Some(KEY_LALT));
    assert_eq!(doom_key(ESC), Some(KEY_ESCAPE));
    assert_eq!(doom_key(ENTER), Some(KEY_ENTER));
    assert_eq!(doom_key(Y), Some(b'y'));
    assert_eq!(doom_key(A), Some(b'a'));
    assert_eq!(doom_key(ONE), Some(b'1'));
    assert_eq!(doom_key(ZERO), Some(b'0'));
    assert_eq!(doom_key(F1), Some(0x80 + 0x3b));
    // Doom's codes are its own: 27 and 13 for Esc and Enter, 0xa0 and up for the rest.
    assert_eq!((KEY_ESCAPE, KEY_ENTER), (27, 13));
    assert_eq!((KEY_UPARROW, KEY_FIRE, KEY_USE), (0xad, 0xa3, 0xa2));
    // No code: Doom is told nothing.
    for usage in [0, 1, 3, 0x62, 0xE3, 0xE7, 0x100, u16::MAX] {
        assert_eq!(doom_key(usage), None, "{usage:#x}");
    }

    // Down and up, in order; autorepeat is another press; other kinds and unknown keys are
    // dropped; a release of a key never pressed is dropped.
    let mut keys = Keys::new();
    keys.event(KEY, UP, DOWN_V);
    keys.event(KEY, UP, 2);
    keys.event(2, 0, 5); // relative motion
    keys.event(KEY, 0xE3, DOWN_V); // left GUI: no code
    keys.event(KEY, UP, UP_V);
    keys.event(KEY, LEFT_CTRL, UP_V);
    keys.event(KEY, SPACE, DOWN_V);
    assert_eq!(
        drain(&mut keys),
        vec![
            (true, KEY_UPARROW),
            (true, KEY_UPARROW),
            (false, KEY_UPARROW),
            (true, KEY_USE),
        ]
    );
    assert_eq!(keys.pop(), None);
}

/// Review Focus 5: on `LOST` every key Doom was told is down is reported up, once; keys
/// already released are not, and a release that comes after (the user lets go on another
/// console and comes back) is not reported twice.
#[test]
fn keys_released_on_lost() {
    let mut keys = Keys::new();
    keys.event(KEY, UP, DOWN_V);
    keys.event(KEY, LEFT_CTRL, DOWN_V);
    keys.event(KEY, A, DOWN_V);
    keys.event(KEY, A, UP_V);
    assert_eq!(drain(&mut keys).len(), 4);
    keys.lost();
    let mut released = drain(&mut keys);
    released.sort_unstable();
    assert_eq!(released, vec![(false, KEY_FIRE), (false, KEY_UPARROW)]);
    // A second `LOST` and late releases report nothing more.
    keys.lost();
    keys.event(KEY, UP, UP_V);
    keys.event(KEY, LEFT_CTRL, UP_V);
    assert_eq!(keys.pop(), None);
    // Pressed again after `REGAINED`: down, and released by the next `LOST`.
    keys.event(KEY, UP, DOWN_V);
    keys.lost();
    assert_eq!(
        drain(&mut keys),
        vec![(true, KEY_UPARROW), (false, KEY_UPARROW)]
    );
    // Not yet read by Doom when lost: the press and its release both reach it, in order.
    keys.event(KEY, RIGHT, DOWN_V);
    keys.lost();
    assert_eq!(
        drain(&mut keys),
        vec![(true, KEY_RIGHTARROW), (false, KEY_RIGHTARROW)]
    );
}

/// The queue is bounded: a flood of presses Doom does not read is cut, yet every key it was
/// told is down can still be released.
#[test]
fn keys_queue_is_bounded() {
    let mut keys = Keys::new();
    for _ in 0..100_000 {
        keys.event(KEY, UP, 2);
    }
    keys.event(KEY, UP, UP_V);
    let all = drain(&mut keys);
    assert!(all.len() <= Keys::QUEUE_MAX + 1, "{}", all.len());
    assert_eq!(all.last(), Some(&(false, KEY_UPARROW)));
}
