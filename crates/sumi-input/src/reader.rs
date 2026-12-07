//! What a reader of the input protocol makes of the events (the `devdemo` program; phase 7's
//! console will want the same): a key's name, and mouse motion summed over an interval.
//! Host-tested here so that the reader keeps only system calls.

use sumi_proto::input::{BUTTON, InputEvent, REL};

/// HID usages (page 7) of the letters `a` to `z` (0x04–0x1D) and of the digits `1` to `9`, then
/// `0` (0x1E–0x27).
const LETTERS: [&str; 26] = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z",
];
const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];

/// The name of the key with HID usage `usage` (page 7), for the keys a log line can name
/// plainly: letters, digits, Enter, Space, the arrows and the modifiers (Shift, Ctrl and Alt
/// on both sides). `None` for any other key; a reader shows its usage instead.
pub fn key_name(usage: u16) -> Option<&'static str> {
    let name = match usage {
        0x04..=0x1D => LETTERS[usize::from(usage - 0x04)],
        0x1E..=0x27 => DIGITS[usize::from(usage - 0x1E)],
        0x28 => "enter",
        0x2C => "space",
        0x4F => "right",
        0x50 => "left",
        0x51 => "down",
        0x52 => "up",
        0xE0 => "left-ctrl",
        0xE1 => "left-shift",
        0xE2 => "left-alt",
        0xE4 => "right-ctrl",
        0xE5 => "right-shift",
        0xE6 => "right-alt",
        _ => return None,
    };
    Some(name)
}

/// Mouse motion summed since the last [`Motion::take`], and the buttons held.
#[derive(Clone, Debug, Default)]
pub struct Motion {
    dx: i32,
    dy: i32,
    /// The buttons held now: bit 0 left, bit 1 right, bit 2 middle.
    buttons: u8,
    /// The buttons held at any moment since the last `take`.
    held: u8,
    /// Whether an event counted since the last `take`.
    pending: bool,
}

/// What [`Motion::take`] reports: the motion summed over the interval (saturating), and the
/// buttons held at any moment of it (bit 0 left, bit 1 right, bit 2 middle), so that a click
/// within one interval shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub dx: i32,
    pub dy: i32,
    pub buttons: u8,
}

impl Motion {
    /// No motion, no button held.
    pub const fn new() -> Motion {
        Motion {
            dx: 0,
            dy: 0,
            buttons: 0,
            held: 0,
            pending: false,
        }
    }

    /// Counts `event`: `REL` x and y add to the sums, `BUTTON` left, right and middle set or
    /// clear their bit. Whether it counted: anything else (the wheel, other codes and kinds)
    /// is ignored.
    pub fn add(&mut self, event: &InputEvent) -> bool {
        match (event.kind, event.code) {
            (REL, 0) => self.dx = self.dx.saturating_add(event.value),
            (REL, 1) => self.dy = self.dy.saturating_add(event.value),
            (BUTTON, code @ 1..=3) => {
                let bit = 1u8 << (code - 1);
                if event.value != 0 {
                    self.buttons |= bit;
                    self.held |= bit;
                } else {
                    self.buttons &= !bit;
                }
            }
            _ => return false,
        }
        self.pending = true;
        true
    }

    /// The interval's summary if any event counted since the last call (`None` otherwise),
    /// starting a new interval: the sums go back to 0, and the buttons still held count as
    /// held in it.
    pub fn take(&mut self) -> Option<Summary> {
        if !self.pending {
            return None;
        }
        let summary = Summary {
            dx: self.dx,
            dy: self.dy,
            buttons: self.held,
        };
        self.dx = 0;
        self.dy = 0;
        self.held = self.buttons;
        self.pending = false;
        Some(summary)
    }
}
