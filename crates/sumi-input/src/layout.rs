//! Keyboard layouts: compiled-in tables of HID usage (keyboard page 7) to characters, and the
//! modifier bits that choose among a key's characters. Only `us` exists in phase 7 (spec §6.2
//! point 5); `console.conf`'s `keyboard` names one. Here rather than in `sumi-term` because
//! `dispd`'s admin box (plan 7d Task 5) reads a password with it and has no terminal.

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

impl core::ops::BitOr for Mods {
    type Output = Mods;
    fn bitor(self, rhs: Mods) -> Mods {
        Mods(self.0 | rhs.0)
    }
}

/// What one key types: plain, with Shift, with AltGr.
#[derive(Clone, Copy)]
struct Entry {
    plain: Option<char>,
    shift: Option<char>,
    altgr: Option<char>,
}

const NONE: Entry = Entry {
    plain: None,
    shift: None,
    altgr: None,
};

/// One more than the highest usage a layout table covers (Non-US `\`, 0x64).
const TABLE_LEN: usize = 0x65;

/// A keyboard layout.
pub struct Layout {
    name: &'static str,
    table: [Entry; TABLE_LEN],
}

impl Layout {
    /// The layout called `name` (`us`), if there is one.
    pub fn by_name(name: &str) -> Option<&'static Layout> {
        match name {
            "us" => Some(&US),
            _ => None,
        }
    }

    /// The layout's name.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The character the key `usage` types with `mods` (Shift and AltGr count; Ctrl, Alt and
    /// Super do not choose a character), or `None` for a key that types none.
    pub fn char_for(&self, usage: u16, mods: Mods) -> Option<char> {
        let e = self.table.get(usize::from(usage))?;
        if mods.contains(Mods::ALTGR)
            && let Some(c) = e.altgr
        {
            return Some(c);
        }
        if mods.contains(Mods::SHIFT) {
            e.shift.or(e.plain)
        } else {
            e.plain
        }
    }
}

const fn set(t: &mut [Entry; TABLE_LEN], usage: usize, plain: char, shift: char) {
    t[usage] = Entry {
        plain: Some(plain),
        shift: Some(shift),
        altgr: None,
    };
}

const fn us_table() -> [Entry; TABLE_LEN] {
    let mut t = [NONE; TABLE_LEN];
    // a–z: usages 0x04–0x1D.
    let mut i = 0;
    while i < 26 {
        set(
            &mut t,
            0x04 + i,
            (b'a' + i as u8) as char,
            (b'A' + i as u8) as char,
        );
        i += 1;
    }
    // 1–9, 0: usages 0x1E–0x27.
    let digits = b"1234567890";
    let shifted = b"!@#$%^&*()";
    let mut i = 0;
    while i < 10 {
        set(&mut t, 0x1E + i, digits[i] as char, shifted[i] as char);
        i += 1;
    }
    set(&mut t, 0x2C, ' ', ' ');
    set(&mut t, 0x2D, '-', '_');
    set(&mut t, 0x2E, '=', '+');
    set(&mut t, 0x2F, '[', '{');
    set(&mut t, 0x30, ']', '}');
    set(&mut t, 0x31, '\\', '|');
    set(&mut t, 0x32, '#', '~'); // Non-US # (ISO keyboards).
    set(&mut t, 0x33, ';', ':');
    set(&mut t, 0x34, '\'', '"');
    set(&mut t, 0x35, '`', '~');
    set(&mut t, 0x36, ',', '<');
    set(&mut t, 0x37, '.', '>');
    set(&mut t, 0x38, '/', '?');
    set(&mut t, 0x64, '\\', '|'); // Non-US \ (ISO keyboards).
    t
}

static US: Layout = Layout {
    name: "us",
    table: us_table(),
};
