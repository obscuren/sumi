//! Keys for Doom (pure, host-tested): a borrowed screen's key events (USB HID usages, page 7,
//! as `sumi_proto::screen::ScreenInput` carries them) to Doom's key codes (doomgeneric's
//! `doomkeys.h`), queued for `DG_GetKey`; and every key Doom was told is down reported up when
//! the screen is lost (Review Focus 5: the release happens on another console and never comes).
//!
//! The map is doomgeneric's SDL port's: Ctrl fires, Space uses, Shift runs, Alt strafes; letters
//! are lower case, digits and punctuation their ASCII; the arrows, F-keys and the editing keys
//! Doom's own codes. Keys Doom has no code for are dropped.

use alloc::collections::VecDeque;

/// Doom's key codes (`doomkeys.h`).
pub const KEY_RIGHTARROW: u8 = 0xae;
pub const KEY_LEFTARROW: u8 = 0xac;
pub const KEY_UPARROW: u8 = 0xad;
pub const KEY_DOWNARROW: u8 = 0xaf;
pub const KEY_USE: u8 = 0xa2;
pub const KEY_FIRE: u8 = 0xa3;
pub const KEY_ESCAPE: u8 = 27;
pub const KEY_ENTER: u8 = 13;
pub const KEY_TAB: u8 = 9;
pub const KEY_BACKSPACE: u8 = 0x7f;
pub const KEY_PAUSE: u8 = 0xff;
pub const KEY_EQUALS: u8 = 0x3d;
pub const KEY_MINUS: u8 = 0x2d;
pub const KEY_RSHIFT: u8 = 0x80 + 0x36;
pub const KEY_LALT: u8 = 0x80 + 0x38;
pub const KEY_CAPSLOCK: u8 = 0x80 + 0x3a;
pub const KEY_NUMLOCK: u8 = 0x80 + 0x45;
pub const KEY_SCRLCK: u8 = 0x80 + 0x46;
pub const KEY_PRTSCR: u8 = 0x80 + 0x59;
pub const KEY_HOME: u8 = 0x80 + 0x47;
pub const KEY_END: u8 = 0x80 + 0x4f;
pub const KEY_PGUP: u8 = 0x80 + 0x49;
pub const KEY_PGDN: u8 = 0x80 + 0x51;
pub const KEY_INS: u8 = 0x80 + 0x52;
pub const KEY_DEL: u8 = 0x80 + 0x53;
/// F1 to F10 are `0x80 + 0x3b` on; F11 and F12 `0x80 + 0x57` and `0x58`.
const KEY_F1: u8 = 0x80 + 0x3b;
const KEY_F11: u8 = 0x80 + 0x57;
const KEY_F12: u8 = 0x80 + 0x58;

/// `sumi_proto::input::KEY`: the event kind of a key (others, mouse motion and buttons, are
/// not Doom's here).
const KIND_KEY: u16 = 1;

/// Doom's code for the key with HID usage `usage`, if it has one.
pub fn doom_key(usage: u16) -> Option<u8> {
    // Each arm's arithmetic stays within its range: fits a byte.
    let key = match usage {
        0x04..=0x1D => b'a' + (usage - 0x04) as u8,
        0x1E..=0x26 => b'1' + (usage - 0x1E) as u8,
        0x27 => b'0',
        0x28 | 0x58 => KEY_ENTER,
        0x29 => KEY_ESCAPE,
        0x2A => KEY_BACKSPACE,
        0x2B => KEY_TAB,
        0x2C => KEY_USE,
        0x2D => KEY_MINUS,
        0x2E => KEY_EQUALS,
        0x2F => b'[',
        0x30 => b']',
        0x31 => b'\\',
        0x33 => b';',
        0x34 => b'\'',
        0x35 => b'`',
        0x36 => b',',
        0x37 => b'.',
        0x38 => b'/',
        0x39 => KEY_CAPSLOCK,
        0x3A..=0x43 => KEY_F1 + (usage - 0x3A) as u8,
        0x44 => KEY_F11,
        0x45 => KEY_F12,
        0x46 => KEY_PRTSCR,
        0x47 => KEY_SCRLCK,
        0x48 => KEY_PAUSE,
        0x49 => KEY_INS,
        0x4A => KEY_HOME,
        0x4B => KEY_PGUP,
        0x4C => KEY_DEL,
        0x4D => KEY_END,
        0x4E => KEY_PGDN,
        0x4F => KEY_RIGHTARROW,
        0x50 => KEY_LEFTARROW,
        0x51 => KEY_DOWNARROW,
        0x52 => KEY_UPARROW,
        0x53 => KEY_NUMLOCK,
        // The keypad, as `doomkeys.h`'s `KEYP_*` (its 0 and `.` have no code).
        0x54 => b'/',
        0x55 => b'*',
        0x56 => b'-',
        0x57 => b'+',
        0x59 => KEY_END,
        0x5A => KEY_DOWNARROW,
        0x5B => KEY_PGDN,
        0x5C => KEY_LEFTARROW,
        0x5D => b'5',
        0x5E => KEY_RIGHTARROW,
        0x5F => KEY_HOME,
        0x60 => KEY_UPARROW,
        0x61 => KEY_PGUP,
        // Left and right Ctrl, Shift, Alt (the GUI keys have no code).
        0xE0 | 0xE4 => KEY_FIRE,
        0xE1 | 0xE5 => KEY_RSHIFT,
        0xE2 | 0xE6 => KEY_LALT,
        _ => return None,
    };
    Some(key)
}

/// The keys waiting for Doom (`DG_GetKey` takes one at a time) and which Doom was told are down.
pub struct Keys {
    /// `(pressed, key)`, oldest first.
    queue: VecDeque<(bool, u8)>,
    /// Doom was told (or is about to be told: the press is queued) that the key is down.
    held: [bool; 256],
}

impl Default for Keys {
    fn default() -> Self {
        Self::new()
    }
}

impl Keys {
    /// The most presses queued: past it, further presses are dropped (Doom reads a few a tic; a
    /// flood it does not read is not kept). Releases of keys Doom was told are down are always
    /// queued, at most one a key between two presses, so the queue holds at most this many
    /// entries plus 256.
    pub const QUEUE_MAX: usize = 256;

    /// No key down, none waiting.
    pub const fn new() -> Keys {
        Keys {
            queue: VecDeque::new(),
            held: [false; 256],
        }
    }

    /// One input event of the borrow's input channel: `kind`, `code` (a HID usage) and
    /// `value` (1 down, 0 up, 2 autorepeat). Keys Doom has no code for, and other kinds, are
    /// dropped; so is the release of a key Doom was never told is down.
    pub fn event(&mut self, kind: u16, code: u16, value: i32) {
        if kind != KIND_KEY {
            return;
        }
        let Some(key) = doom_key(code) else {
            return;
        };
        let k = usize::from(key);
        if value == 0 {
            if self.held[k] {
                self.held[k] = false;
                self.queue.push_back((false, key));
            }
        } else if self.queue.len() < Self::QUEUE_MAX {
            self.held[k] = true;
            self.queue.push_back((true, key));
        }
    }

    /// The screen was lost (`LOST`): every key Doom was told is down is reported up, as its
    /// release will not come here (Review Focus 5).
    pub fn lost(&mut self) {
        for (k, held) in self.held.iter_mut().enumerate() {
            if *held {
                *held = false;
                // `k` indexes a 256-entry table: a byte.
                self.queue.push_back((false, k as u8));
            }
        }
    }

    /// The next key for Doom: whether it is pressed, and its code.
    pub fn pop(&mut self) -> Option<(bool, u8)> {
        self.queue.pop_front()
    }
}
