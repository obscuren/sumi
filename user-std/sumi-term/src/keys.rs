//! Keys to bytes: what a terminal program reads for a key press, xterm style (spec §10.3).
//!
//! A [`Key`] is a HID usage (keyboard page 7), as `sumi-input` reports it. Characters come
//! from the keyboard [`Layout`]; the keys that make none (arrows, function keys, …) have
//! xterm's escape sequences, with the modifier parameter (`ESC [ 1 ; 5 A` for Ctrl+Up) and
//! the application cursor and keypad modes.
//!
//! Caps Lock is not a modifier here: the caller folds it into [`Mods::SHIFT`] for letters if
//! it wants it (phase 7's consoles do not).

use arrayvec::ArrayVec;

use crate::layout::Layout;

/// A key: a HID usage on the keyboard page (7).
pub type Key = u16;

/// HID usages the encoder knows by name.
pub mod usage {
    pub const ENTER: u16 = 0x28;
    pub const ESCAPE: u16 = 0x29;
    pub const BACKSPACE: u16 = 0x2A;
    pub const TAB: u16 = 0x2B;
    pub const SPACE: u16 = 0x2C;
    pub const F1: u16 = 0x3A;
    pub const F12: u16 = 0x45;
    pub const INSERT: u16 = 0x49;
    pub const HOME: u16 = 0x4A;
    pub const PAGE_UP: u16 = 0x4B;
    pub const DELETE: u16 = 0x4C;
    pub const END: u16 = 0x4D;
    pub const PAGE_DOWN: u16 = 0x4E;
    pub const RIGHT: u16 = 0x4F;
    pub const LEFT: u16 = 0x50;
    pub const DOWN: u16 = 0x51;
    pub const UP: u16 = 0x52;
    pub const KP_SLASH: u16 = 0x54;
    pub const KP_ENTER: u16 = 0x58;
    pub const KP_1: u16 = 0x59;
    pub const KP_0: u16 = 0x62;
    pub const KP_DOT: u16 = 0x63;
    /// The first modifier usage (Left Ctrl); 0xE0–0xE7 are the modifier keys.
    pub const MODIFIERS_FIRST: u16 = 0xE0;
    pub const MODIFIERS_LAST: u16 = 0xE7;
}

/// The modifier keys held, as bits (left and right keys of a kind are one bit).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods(pub u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const SHIFT: Mods = Mods(1);
    pub const CTRL: Mods = Mods(2);
    pub const ALT: Mods = Mods(4);
    pub const SUPER: Mods = Mods(8);
    /// Right Alt on layouts that have a third level (the `us` layout has none).
    pub const ALTGR: Mods = Mods(16);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Mods {
    type Output = Mods;
    fn bitor(self, rhs: Mods) -> Mods {
        Mods(self.0 | rhs.0)
    }
}

/// The terminal modes that change what keys send.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModes {
    /// DECCKM: arrows, Home and End send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
    /// DECKPAM: the keypad sends `ESC O x` sequences instead of its characters.
    pub app_keypad: bool,
}

/// What a key press sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyOutput {
    Bytes(ArrayVec<u8, 16>),
    /// The key sends nothing (a modifier, a key with no meaning here, Super+key).
    None,
}

impl KeyOutput {
    /// The bytes, empty for [`KeyOutput::None`].
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            KeyOutput::Bytes(b) => b,
            KeyOutput::None => &[],
        }
    }
}

fn bytes(parts: &[&[u8]]) -> KeyOutput {
    let mut out = ArrayVec::new();
    for p in parts {
        // Every caller's total is below 16; a longer one is dropped rather than a panic.
        if out.try_extend_from_slice(p).is_err() {
            return KeyOutput::None;
        }
    }
    KeyOutput::Bytes(out)
}

/// xterm's modifier parameter: 1 + Shift 1 + Alt 2 + Ctrl 4 + Super 8; 1 means none.
fn param(mods: Mods) -> u8 {
    1 + u8::from(mods.contains(Mods::SHIFT))
        + 2 * u8::from(mods.contains(Mods::ALT))
        + 4 * u8::from(mods.contains(Mods::CTRL))
        + 8 * u8::from(mods.contains(Mods::SUPER))
}

/// `ESC [ <final>`, `ESC O <final>` in application mode, or `ESC [ 1 ; <m> <final>` with
/// modifiers (cursor keys, Home, End, F1–F4 with modifiers).
fn cursor_key(final_byte: u8, mods: Mods, app: bool) -> KeyOutput {
    let m = param(mods);
    if m > 1 {
        let digits = decimal(u32::from(m));
        bytes(&[b"\x1b[1;", digits.as_slice(), &[final_byte]])
    } else if app {
        bytes(&[b"\x1bO", &[final_byte]])
    } else {
        bytes(&[b"\x1b[", &[final_byte]])
    }
}

/// `ESC [ <n> ~`, or `ESC [ <n> ; <m> ~` with modifiers (Insert, Delete, PgUp, PgDn, F5–F12).
fn tilde_key(n: u8, mods: Mods) -> KeyOutput {
    let n = decimal(u32::from(n));
    let m = param(mods);
    if m > 1 {
        let m = decimal(u32::from(m));
        bytes(&[b"\x1b[", n.as_slice(), b";", m.as_slice(), b"~"])
    } else {
        bytes(&[b"\x1b[", n.as_slice(), b"~"])
    }
}

fn decimal(n: u32) -> ArrayVec<u8, 10> {
    let mut digits = ArrayVec::<u8, 10>::new();
    let mut n = n;
    loop {
        digits.insert(0, b'0' + (n % 10) as u8);
        n /= 10;
        if n == 0 {
            return digits;
        }
    }
}

/// Encodes a key press: the bytes the foreground program reads.
pub fn encode(key: Key, mods: Mods, modes: &KeyModes, layout: &Layout) -> KeyOutput {
    use usage::*;
    // Super is the compositor's: nothing for the program. Modifier keys alone send nothing.
    if mods.contains(Mods::SUPER) || (MODIFIERS_FIRST..=MODIFIERS_LAST).contains(&key) {
        return KeyOutput::None;
    }
    let alt_prefix = mods.contains(Mods::ALT) && !mods.contains(Mods::ALTGR);
    let alt: &[u8] = if alt_prefix { b"\x1b" } else { b"" };
    match key {
        UP => cursor_key(b'A', mods, modes.app_cursor),
        DOWN => cursor_key(b'B', mods, modes.app_cursor),
        RIGHT => cursor_key(b'C', mods, modes.app_cursor),
        LEFT => cursor_key(b'D', mods, modes.app_cursor),
        HOME => cursor_key(b'H', mods, modes.app_cursor),
        END => cursor_key(b'F', mods, modes.app_cursor),
        INSERT => tilde_key(2, mods),
        DELETE => tilde_key(3, mods),
        PAGE_UP => tilde_key(5, mods),
        PAGE_DOWN => tilde_key(6, mods),
        F1..=F12 => function_key((key - F1) as u8, mods),
        ENTER => bytes(&[alt, b"\r"]),
        ESCAPE => bytes(&[alt, b"\x1b"]),
        BACKSPACE => {
            let b: &[u8] = if mods.contains(Mods::CTRL) {
                b"\x08"
            } else {
                b"\x7f"
            };
            bytes(&[alt, b])
        }
        TAB if mods.contains(Mods::SHIFT) => bytes(&[alt, b"\x1b[Z"]),
        TAB => bytes(&[alt, b"\t"]),
        KP_SLASH..=KP_DOT => keypad(key, mods, modes, alt),
        _ => match layout.char_for(key, mods) {
            Some(c) => typed(c, mods, alt),
            None => KeyOutput::None,
        },
    }
}

/// F1–F4 are `ESC O P`–`S` (modified: `ESC [ 1 ; m P`–`S`); F5–F12 are `ESC [ n ~`.
fn function_key(index: u8, mods: Mods) -> KeyOutput {
    const TILDE: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
    match index {
        0..=3 => cursor_key_ss3(b'P' + index, mods),
        _ => tilde_key(TILDE[usize::from(index - 4)], mods),
    }
}

fn cursor_key_ss3(final_byte: u8, mods: Mods) -> KeyOutput {
    // Always SS3 unmodified (`app` = true), `ESC [ 1 ; m x` with modifiers.
    cursor_key(final_byte, mods, true)
}

/// The keypad: its characters, or `ESC O x` in application keypad mode.
fn keypad(key: Key, mods: Mods, modes: &KeyModes, alt: &[u8]) -> KeyOutput {
    use usage::*;
    // (character, application-mode final byte)
    let (c, app): (u8, u8) = match key {
        KP_SLASH => (b'/', b'o'),
        0x55 => (b'*', b'j'),
        0x56 => (b'-', b'm'),
        0x57 => (b'+', b'k'),
        KP_ENTER => (b'\r', b'M'),
        KP_1..=0x61 => (b'1' + (key - KP_1) as u8, b'q' + (key - KP_1) as u8),
        KP_0 => (b'0', b'p'),
        KP_DOT => (b'.', b'n'),
        _ => return KeyOutput::None,
    };
    if modes.app_keypad && !mods.contains(Mods::SHIFT) {
        bytes(&[alt, b"\x1bO", &[app]])
    } else {
        bytes(&[alt, &[c]])
    }
}

/// A typed character: Ctrl turns it into a control byte; Alt prefixes ESC.
fn typed(c: char, mods: Mods, alt: &[u8]) -> KeyOutput {
    if mods.contains(Mods::CTRL)
        && let Some(b) = control_byte(c)
    {
        return bytes(&[alt, &[b]]);
    }
    let mut utf8 = [0u8; 4];
    bytes(&[alt, c.encode_utf8(&mut utf8).as_bytes()])
}

/// xterm's Ctrl mapping: letters and `@[\]^_` to 0x00–0x1F, Space to 0x00, `?` to DEL.
fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        'A'..='Z' => Some(c as u8 - b'A' + 1),
        '@' | ' ' | '2' => Some(0x00),
        '[' | '3' => Some(0x1B),
        '\\' | '4' => Some(0x1C),
        ']' | '5' => Some(0x1D),
        '^' | '6' => Some(0x1E),
        '_' | '/' | '7' => Some(0x1F),
        '?' | '8' => Some(0x7F),
        _ => None,
    }
}
