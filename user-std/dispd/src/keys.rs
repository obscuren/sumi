//! `dispd`'s own keys and the modifier state (consoles spec §6.2 point 5, desktop spec §7.4).
//!
//! Keys come from `/dev/kbd0` as HID usages (page 7). [`Modifiers`] keeps which of the eight
//! modifier keys are held, from the presses and releases themselves (never from a screen), and
//! [`own_key`] says which presses are `dispd`'s: Ctrl+Alt+F1–F5 and Super+F1–F5 switch to a
//! console, Ctrl+Alt+F12 and Super+F12 to the log screen, Ctrl+Alt+F6 and Super+F6 do nothing
//! until the desktop exists (the row shows `6 —`), Ctrl+Alt+Backspace takes a borrowed screen
//! back (plan 7c Task 7), and in test images only (`test_crash_key = f11`) Ctrl+Alt+F11
//! crashes `dispd` on purpose (ruling H7). No other key is `dispd`'s: plain F6, Ctrl+F2 or
//! Alt+F2 go to the screen in front.

use sumi_proto::screen::mods;

/// The HID usages (page 7) `dispd` looks at.
pub mod usage {
    pub const ENTER: u16 = 0x28;
    pub const ESCAPE: u16 = 0x29;
    pub const BACKSPACE: u16 = 0x2A;
    pub const TAB: u16 = 0x2B;
    pub const RIGHT: u16 = 0x4F;
    pub const LEFT: u16 = 0x50;
    pub const F1: u16 = 0x3A;
    pub const F5: u16 = 0x3E;
    pub const F6: u16 = 0x3F;
    pub const F11: u16 = 0x44;
    pub const F12: u16 = 0x45;
    pub const KP_ENTER: u16 = 0x58;
    pub const LEFT_CTRL: u16 = 0xE0;
    pub const LEFT_SHIFT: u16 = 0xE1;
    pub const LEFT_ALT: u16 = 0xE2;
    pub const LEFT_SUPER: u16 = 0xE3;
    pub const RIGHT_CTRL: u16 = 0xE4;
    pub const RIGHT_SHIFT: u16 = 0xE5;
    pub const RIGHT_ALT: u16 = 0xE6;
    pub const RIGHT_SUPER: u16 = 0xE7;
}

/// The modifier keys held: one bit per key, left and right apart, so releasing one Shift while
/// the other is held leaves Shift held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    held: u8,
}

/// The bit of a modifier key (usages 0xE0–0xE7), or `None` for any other key.
fn bit(code: u16) -> Option<u8> {
    (usage::LEFT_CTRL..=usage::RIGHT_SUPER)
        .contains(&code)
        .then(|| 1 << (code - usage::LEFT_CTRL))
}

/// Whether `code` is a modifier key, which types nothing by itself.
pub fn is_modifier(code: u16) -> bool {
    bit(code).is_some()
}

impl Modifiers {
    /// Notes a key event: `value` 1 (down) holds a modifier, 0 (up) lets it go; repeats and
    /// other keys change nothing.
    pub fn update(&mut self, code: u16, value: i32) {
        let Some(bit) = bit(code) else { return };
        match value {
            1 => self.held |= bit,
            0 => self.held &= !bit,
            _ => {}
        }
    }

    /// The modifiers held, as the screen protocol's bits ([`mods`]).
    pub fn bits(&self) -> u16 {
        let either = |left: u16, right: u16| {
            let mask = bit(left).unwrap_or(0) | bit(right).unwrap_or(0);
            self.held & mask != 0
        };
        let mut m = 0;
        if either(usage::LEFT_SHIFT, usage::RIGHT_SHIFT) {
            m |= mods::SHIFT;
        }
        if either(usage::LEFT_CTRL, usage::RIGHT_CTRL) {
            m |= mods::CTRL;
        }
        if either(usage::LEFT_ALT, usage::RIGHT_ALT) {
            m |= mods::ALT;
        }
        if either(usage::LEFT_SUPER, usage::RIGHT_SUPER) {
            m |= mods::SUPER;
        }
        m
    }
}

/// What one of `dispd`'s own keys does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Own {
    /// Show screen `n` (1–5, or 12).
    Switch(u8),
    /// Ctrl+Alt+F6 or Super+F6: enter the desktop if it is registered.
    Desktop,
    /// Ctrl+Alt+Backspace: take a borrowed screen back (plan 7c Task 7).
    TakeBack,
    /// Ctrl+Alt+F11 in a test image: crash on purpose.
    Crash,
}

/// Whether pressing `code` with the modifiers `held` (screen protocol bits) is one of
/// `dispd`'s keys, and which; `crash_key` is the test setting `test_crash_key = f11`.
pub fn own_key(code: u16, held: u16, crash_key: bool) -> Option<Own> {
    let ctrl_alt = held & (mods::CTRL | mods::ALT) == mods::CTRL | mods::ALT;
    let chord = ctrl_alt || held & mods::SUPER != 0;
    match code {
        // F1–F5: five usages in a row, so the console is 1–5.
        usage::F1..=usage::F5 if chord => Some(Own::Switch((code - usage::F1 + 1) as u8)),
        usage::F6 if chord => Some(Own::Desktop),
        usage::F12 if chord => Some(Own::Switch(sumi_proto::screen::LOG_SCREEN)),
        usage::BACKSPACE if ctrl_alt => Some(Own::TakeBack),
        usage::F11 if ctrl_alt && crash_key => Some(Own::Crash),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eight_keys_are_modifiers() {
        for code in 0..=0xff {
            assert_eq!(
                is_modifier(code),
                (0xe0..=0xe7).contains(&code),
                "{code:#x}"
            );
        }
    }

    #[test]
    fn modifiers_follow_both_keys_of_a_pair() {
        let mut m = Modifiers::default();
        m.update(usage::LEFT_SHIFT, 1);
        m.update(usage::RIGHT_SHIFT, 1);
        assert_eq!(m.bits(), mods::SHIFT);
        m.update(usage::LEFT_SHIFT, 0);
        assert_eq!(m.bits(), mods::SHIFT, "the right Shift is still held");
        m.update(usage::RIGHT_SHIFT, 2);
        m.update(usage::RIGHT_SHIFT, 0);
        assert_eq!(m.bits(), 0);
        for (code, bits) in [
            (usage::LEFT_CTRL, mods::CTRL),
            (usage::RIGHT_CTRL, mods::CTRL),
            (usage::LEFT_ALT, mods::ALT),
            (usage::RIGHT_ALT, mods::ALT),
            (usage::LEFT_SUPER, mods::SUPER),
            (usage::RIGHT_SUPER, mods::SUPER),
        ] {
            let mut m = Modifiers::default();
            m.update(code, 1);
            assert_eq!(m.bits(), bits, "{code:#x}");
        }
        // Other keys, and other values, change nothing.
        let mut m = Modifiers::default();
        m.update(0x04, 1);
        m.update(usage::LEFT_CTRL, 7);
        assert_eq!(m, Modifiers::default());
    }

    #[test]
    fn own_keys_need_their_chord() {
        let ca = mods::CTRL | mods::ALT;
        for n in 1..=5u16 {
            let f = usage::F1 + n - 1;
            assert_eq!(own_key(f, ca, false), Some(Own::Switch(n as u8)));
            assert_eq!(own_key(f, mods::SUPER, false), Some(Own::Switch(n as u8)));
            assert_eq!(
                own_key(f, ca | mods::SHIFT, false),
                Some(Own::Switch(n as u8))
            );
            for alone in [
                0,
                mods::CTRL,
                mods::ALT,
                mods::SHIFT,
                mods::CTRL | mods::SHIFT,
            ] {
                assert_eq!(own_key(f, alone, false), None, "F{n} with {alone}");
            }
        }
        assert_eq!(own_key(usage::F12, ca, false), Some(Own::Switch(12)));
        assert_eq!(
            own_key(usage::F12, mods::SUPER, false),
            Some(Own::Switch(12))
        );
        assert_eq!(own_key(usage::F6, ca, false), Some(Own::Desktop));
        assert_eq!(own_key(usage::F6, mods::SUPER, false), Some(Own::Desktop));
        assert_eq!(
            own_key(usage::F6, 0, false),
            None,
            "plain F6 is a program's"
        );
        assert_eq!(own_key(usage::BACKSPACE, ca, false), Some(Own::TakeBack));
        assert_eq!(own_key(usage::BACKSPACE, mods::SUPER, false), None);
        assert_eq!(own_key(usage::BACKSPACE, mods::CTRL, false), None);
        // The crash key only in a test image, and only with Ctrl+Alt.
        assert_eq!(own_key(usage::F11, ca, false), None);
        assert_eq!(own_key(usage::F11, ca, true), Some(Own::Crash));
        assert_eq!(own_key(usage::F11, mods::SUPER, true), None);
        for f in [0x40u16, 0x41, 0x42, 0x43] {
            assert_eq!(own_key(f, ca, true), None, "F7–F10 are the programs'");
        }
    }
}
