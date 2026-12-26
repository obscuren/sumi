//! PS/2 keyboard and mouse byte decoders (design spec §13.4), for the `i8042` driver.
//!
//! [`KeyDecoder`] turns scancode set 1 (what the controller sends with translation on) into USB
//! HID usages (page 7) with a down/up flag; [`MouseDecoder`] turns the standard 3-byte packets,
//! or the IntelliMouse 4-byte ones with a wheel, into [`MousePacket`]s. [`KeyReading`] tells
//! whether keys were lost before they could be read.
//!
//! The bytes come from hardware and are untrusted: any sequence is accepted, an unknown code
//! gives nothing, and neither decoder panics, indexes out of bounds or loops. Each `feed` does
//! a bounded amount of work for one byte. Nothing allocates.
#![no_std]

#[cfg(test)]
extern crate std;

/// The prefix of an extended (`E0`) key.
const PREFIX_E0: u8 = 0xE0;
/// The prefix of Pause's sequences (`E1 1D 45` press, `E1 9D C5` release).
const PREFIX_E1: u8 = 0xE1;
/// A break code is its make code with this bit set.
const BREAK: u8 = 0x80;

/// HID usage of Pause (and of Break, Ctrl+Pause, which sends `E0 46`).
const USAGE_PAUSE: u16 = 0x48;

/// One-byte set 1 make codes and their HID usages.
const PLAIN_KEYS: &[(u8, u8)] = &[
    (0x01, 0x29), // Escape
    (0x02, 0x1E), // 1
    (0x03, 0x1F), // 2
    (0x04, 0x20), // 3
    (0x05, 0x21), // 4
    (0x06, 0x22), // 5
    (0x07, 0x23), // 6
    (0x08, 0x24), // 7
    (0x09, 0x25), // 8
    (0x0A, 0x26), // 9
    (0x0B, 0x27), // 0
    (0x0C, 0x2D), // -
    (0x0D, 0x2E), // =
    (0x0E, 0x2A), // Backspace
    (0x0F, 0x2B), // Tab
    (0x10, 0x14), // Q
    (0x11, 0x1A), // W
    (0x12, 0x08), // E
    (0x13, 0x15), // R
    (0x14, 0x17), // T
    (0x15, 0x1C), // Y
    (0x16, 0x18), // U
    (0x17, 0x0C), // I
    (0x18, 0x12), // O
    (0x19, 0x13), // P
    (0x1A, 0x2F), // [
    (0x1B, 0x30), // ]
    (0x1C, 0x28), // Enter
    (0x1D, 0xE0), // Left Control
    (0x1E, 0x04), // A
    (0x1F, 0x16), // S
    (0x20, 0x07), // D
    (0x21, 0x09), // F
    (0x22, 0x0A), // G
    (0x23, 0x0B), // H
    (0x24, 0x0D), // J
    (0x25, 0x0E), // K
    (0x26, 0x0F), // L
    (0x27, 0x33), // ;
    (0x28, 0x34), // '
    (0x29, 0x35), // `
    (0x2A, 0xE1), // Left Shift
    (0x2B, 0x31), // \
    (0x2C, 0x1D), // Z
    (0x2D, 0x1B), // X
    (0x2E, 0x06), // C
    (0x2F, 0x19), // V
    (0x30, 0x05), // B
    (0x31, 0x11), // N
    (0x32, 0x10), // M
    (0x33, 0x36), // ,
    (0x34, 0x37), // .
    (0x35, 0x38), // /
    (0x36, 0xE5), // Right Shift
    (0x37, 0x55), // Keypad *
    (0x38, 0xE2), // Left Alt
    (0x39, 0x2C), // Space
    (0x3A, 0x39), // Caps Lock
    (0x3B, 0x3A), // F1
    (0x3C, 0x3B), // F2
    (0x3D, 0x3C), // F3
    (0x3E, 0x3D), // F4
    (0x3F, 0x3E), // F5
    (0x40, 0x3F), // F6
    (0x41, 0x40), // F7
    (0x42, 0x41), // F8
    (0x43, 0x42), // F9
    (0x44, 0x43), // F10
    (0x45, 0x53), // Num Lock
    (0x46, 0x47), // Scroll Lock
    (0x47, 0x5F), // Keypad 7
    (0x48, 0x60), // Keypad 8
    (0x49, 0x61), // Keypad 9
    (0x4A, 0x56), // Keypad -
    (0x4B, 0x5C), // Keypad 4
    (0x4C, 0x5D), // Keypad 5
    (0x4D, 0x5E), // Keypad 6
    (0x4E, 0x57), // Keypad +
    (0x4F, 0x59), // Keypad 1
    (0x50, 0x5A), // Keypad 2
    (0x51, 0x5B), // Keypad 3
    (0x52, 0x62), // Keypad 0
    (0x53, 0x63), // Keypad .
    (0x54, 0x46), // SysRq: Print Screen with Alt held
    (0x56, 0x64), // Non-US \ |
    (0x57, 0x44), // F11
    (0x58, 0x45), // F12
    (0x70, 0x88), // Katakana/Hiragana
    (0x73, 0x87), // Ro
    (0x79, 0x8A), // Henkan
    (0x7B, 0x8B), // Muhenkan
    (0x7D, 0x89), // Yen
];

/// [`PLAIN_KEYS`] as a table indexed by make code; 0 where nothing is mapped.
const PLAIN: [u8; 0x80] = {
    let mut t = [0u8; 0x80];
    let mut i = 0;
    while i < PLAIN_KEYS.len() {
        // Every code in the list is below 0x80 (a make code); the build fails otherwise.
        t[PLAIN_KEYS[i].0 as usize] = PLAIN_KEYS[i].1;
        i += 1;
    }
    t
};

/// `E0`-prefixed make code → HID usage; codes not listed map to nothing. `E0 2A` and `E0 36`
/// (the "fake shifts" the keyboard sends around Print Screen and the navigation keys) are
/// deliberately absent, so they are dropped.
const EXTENDED: &[(u8, u8)] = &[
    (0x1C, 0x58), // Keypad Enter
    (0x1D, 0xE4), // Right Control
    (0x20, 0x7F), // Mute
    (0x2E, 0x81), // Volume Down
    (0x30, 0x80), // Volume Up
    (0x35, 0x54), // Keypad /
    (0x37, 0x46), // Print Screen
    (0x38, 0xE6), // Right Alt
    (0x46, 0x48), // Break (Ctrl+Pause): reported as Pause
    (0x47, 0x4A), // Home
    (0x48, 0x52), // Up
    (0x49, 0x4B), // Page Up
    (0x4B, 0x50), // Left
    (0x4D, 0x4F), // Right
    (0x4F, 0x4D), // End
    (0x50, 0x51), // Down
    (0x51, 0x4E), // Page Down
    (0x52, 0x49), // Insert
    (0x53, 0x4C), // Delete
    (0x5B, 0xE3), // Left GUI
    (0x5C, 0xE7), // Right GUI
    (0x5D, 0x65), // Menu
    (0x5E, 0x66), // Power
];

/// The bytes that wait for the driver at most. A PS/2 keyboard has room for 16, and QEMU's too,
/// which drops what comes then and says nothing.
pub const KEYBOARD_ROOM: usize = 16;

/// What a keyboard sends in place of the keys that it had no room for: 0x00, or 0xFF in set 1
/// and after the controller's translation. Some send it also for more keys at once than they
/// can tell apart. A key is missing then too.
const KEYS_LOST: [u8; 2] = [0x00, 0xFF];

/// The keyboard's bytes in one reading of the controller, from the first until it has no more.
///
/// If they are as many as there is room for, nobody can tell whether one more came, so that
/// counts as a loss. With fewer nothing was dropped. A driver that reads in time sees one key
/// or two. It takes a stop in which eight letters, four capitals or four arrows are typed, or in
/// which an arrow is held for about 0.3 s: each of its repeats is two bytes.
#[derive(Clone, Debug, Default)]
pub struct KeyReading {
    bytes: usize,
    told: bool,
}

impl KeyReading {
    pub const fn new() -> Self {
        KeyReading {
            bytes: 0,
            told: false,
        }
    }

    /// Counts the next byte from the keyboard, whatever it means.
    pub fn take(&mut self, byte: u8) {
        self.bytes = self.bytes.saturating_add(1);
        self.told |= KEYS_LOST.contains(&byte);
    }

    /// The driver stops reading for now, and the controller may have `more`. Whether keys were
    /// lost, or may have been. The count goes on only if there is more and no loss: a full
    /// keyboard that is read in two parts is one reading.
    pub fn pause(&mut self, more: bool) -> bool {
        let lost = self.told || self.bytes >= KEYBOARD_ROOM;
        if lost || !more {
            *self = KeyReading::new();
        }
        lost
    }
}

/// Where a [`KeyDecoder`] is within a multi-byte sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyState {
    /// Between keys.
    Idle,
    /// After `E0`.
    E0,
    /// After `E1`.
    E1,
    /// After `E1` and this byte.
    E1Then(u8),
}

/// Decodes scancode set 1, one byte at a time, into HID usages (page 7).
///
/// One-byte codes and `E0`-prefixed codes map through the tables above; Pause's 3-byte
/// sequences give usage 0x48 down (`E1 1D 45`) and up (`E1 9D C5`), and Print Screen (`E0 2A E0
/// 37`, released by `E0 B7 E0 AA`) gives usage 0x46, its fake shifts dropped. A prefix that is
/// followed by another prefix is forgotten in favour of the new one, and a prefix applies to
/// one code only. Auto-repeat (a make for a key already down) is the caller's to recognise.
#[derive(Clone, Debug)]
pub struct KeyDecoder {
    state: KeyState,
}

impl KeyDecoder {
    pub const fn new() -> Self {
        KeyDecoder {
            state: KeyState::Idle,
        }
    }

    /// Takes the next byte from the keyboard; returns `(usage, down)` when it completes a key
    /// that maps to a usage, and `None` otherwise (a prefix, the middle of a sequence, or a code
    /// with no usage).
    pub fn feed(&mut self, byte: u8) -> Option<(u16, bool)> {
        match byte {
            PREFIX_E0 => {
                self.state = KeyState::E0;
                return None;
            }
            PREFIX_E1 => {
                self.state = KeyState::E1;
                return None;
            }
            _ => {}
        }
        let down = byte & BREAK == 0;
        let code = byte & !BREAK;
        match self.state {
            KeyState::Idle => usage(PLAIN[code as usize]).map(|u| (u, down)),
            KeyState::E0 => {
                self.state = KeyState::Idle;
                EXTENDED
                    .iter()
                    .find(|&&(c, _)| c == code)
                    .and_then(|&(_, u)| usage(u))
                    .map(|u| (u, down))
            }
            KeyState::E1 => {
                self.state = KeyState::E1Then(byte);
                None
            }
            KeyState::E1Then(first) => {
                self.state = KeyState::Idle;
                // Both bytes must agree on make or break: 1D 45 or 9D C5.
                let first_down = first & BREAK == 0;
                (first & !BREAK == 0x1D && code == 0x45 && first_down == down)
                    .then_some((USAGE_PAUSE, down))
            }
        }
    }
}

impl Default for KeyDecoder {
    fn default() -> Self {
        Self::new()
    }
}

/// A table entry as a usage: 0 means unmapped.
fn usage(entry: u8) -> Option<u16> {
    (entry != 0).then_some(u16::from(entry))
}

/// One mouse report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MousePacket {
    /// Horizontal movement, right positive: −256..=255.
    pub dx: i16,
    /// Vertical movement, down positive (PS/2's own is up positive): −255..=256.
    pub dy: i16,
    /// Wheel movement, the device's own sign (positive: rolled toward the user); 0 without a
    /// wheel.
    pub wheel: i8,
    /// Bit 0 left, bit 1 right, bit 2 middle.
    pub buttons: u8,
}

/// The first byte's bits.
const FIRST_BUTTONS: u8 = 0x07;
const FIRST_ALWAYS_ONE: u8 = 1 << 3;
const FIRST_X_SIGN: u8 = 1 << 4;
const FIRST_Y_SIGN: u8 = 1 << 5;
const FIRST_X_OVERFLOW: u8 = 1 << 6;
const FIRST_Y_OVERFLOW: u8 = 1 << 7;

/// Assembles mouse packets: 3 bytes, or 4 with the IntelliMouse wheel.
///
/// Bytes are dropped until one has bit 3 set (which every packet's first byte has), so a stream
/// that starts in the middle of a packet resynchronises. A movement that overflowed is reported
/// as the largest one in its direction.
#[derive(Clone, Debug)]
pub struct MouseDecoder {
    /// 3 or 4.
    len: usize,
    bytes: [u8; 4],
    /// How many bytes of the current packet are in.
    have: usize,
}

impl MouseDecoder {
    /// A decoder for 4-byte packets if `wheel` (the mouse answered "get id" with 3), else
    /// 3-byte ones.
    pub const fn new(wheel: bool) -> Self {
        MouseDecoder {
            len: if wheel { 4 } else { 3 },
            bytes: [0; 4],
            have: 0,
        }
    }

    /// Takes the next byte from the mouse; returns the packet it completes, if any.
    pub fn feed(&mut self, byte: u8) -> Option<MousePacket> {
        if self.have == 0 && byte & FIRST_ALWAYS_ONE == 0 {
            return None;
        }
        // `have < len <= 4` here: it is reset to 0 whenever it reaches `len`.
        self.bytes[self.have] = byte;
        self.have += 1;
        if self.have < self.len {
            return None;
        }
        self.have = 0;
        let [first, x, y, z] = self.bytes;
        let dx = axis(x, first & FIRST_X_SIGN != 0, first & FIRST_X_OVERFLOW != 0);
        let up = axis(y, first & FIRST_Y_SIGN != 0, first & FIRST_Y_OVERFLOW != 0);
        Some(MousePacket {
            dx,
            dy: -up,
            wheel: if self.len == 4 { z as i8 } else { 0 },
            buttons: first & FIRST_BUTTONS,
        })
    }
}

/// A 9-bit two's complement movement (`sign` is its ninth bit): −256..=255, saturated in the
/// sign's direction on `overflow`.
fn axis(low: u8, sign: bool, overflow: bool) -> i16 {
    match (overflow, sign) {
        (true, true) => -256,
        (true, false) => 255,
        (false, true) => i16::from(low) - 256,
        (false, false) => i16::from(low),
    }
}

#[cfg(test)]
mod tests;
