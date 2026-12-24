//! Names for the keys and the modifier keys, for [`Scene::key`](crate::Scene::key),
//! [`View::on_key`](crate::View::on_key) and [`Shortcut`](crate::Shortcut).
//!
//! A key is a place on the keyboard, numbered as in the table of USB for keyboards. A letter or a
//! digit is named after what its key gives with the US layout. With another layout, such as Dvorak,
//! the same place may give another letter. So a [`Shortcut`](crate::Shortcut) with [`S`] is at
//! another letter there, while the menu still says Ctrl+S. What a person writes comes by
//! [`View::on_text`](crate::View::on_text).
//!
//! ```
//! use kami::{keys, prelude::*};
//!
//! let picked = State::new(vec![1]);
//! let list = picked.clone();
//! let mut scene = Scene::new(move |_| {
//!     let rows = vec![(1, "North Paper".into()), (2, "Ink & Co".into())];
//!     FileTree::new(rows, list.binding()).autofocus(true)
//! });
//! scene.update(300, 200, 1)?;
//! scene.key(keys::DOWN, 0, false);
//! assert_eq!(picked.get(), [2]);
//! # Ok::<(), kami::Error>(())
//! ```
//!
//! ```
//! use kami::{Schema, Shortcut, Spec, keys, prelude::*};
//!
//! let save_as = Spec::new(Command::SaveAs, "Save As", Schema::None)?.shortcut(Shortcut {
//!     key: keys::S,
//!     modifiers: keys::CTRL | keys::SHIFT,
//! });
//! # Ok::<(), kami::Reject>(())
//! ```
pub use sumi_proto::screen::mods::{ALT, CTRL, SHIFT, SUPER};

pub const A: u16 = 0x04;
pub const B: u16 = 0x05;
pub const C: u16 = 0x06;
pub const D: u16 = 0x07;
pub const E: u16 = 0x08;
pub const F: u16 = 0x09;
pub const G: u16 = 0x0a;
pub const H: u16 = 0x0b;
pub const I: u16 = 0x0c;
pub const J: u16 = 0x0d;
pub const K: u16 = 0x0e;
pub const L: u16 = 0x0f;
pub const M: u16 = 0x10;
pub const N: u16 = 0x11;
pub const O: u16 = 0x12;
pub const P: u16 = 0x13;
pub const Q: u16 = 0x14;
pub const R: u16 = 0x15;
pub const S: u16 = 0x16;
pub const T: u16 = 0x17;
pub const U: u16 = 0x18;
pub const V: u16 = 0x19;
pub const W: u16 = 0x1a;
pub const X: u16 = 0x1b;
pub const Y: u16 = 0x1c;
pub const Z: u16 = 0x1d;
pub const DIGIT_1: u16 = 0x1e;
pub const DIGIT_2: u16 = 0x1f;
pub const DIGIT_3: u16 = 0x20;
pub const DIGIT_4: u16 = 0x21;
pub const DIGIT_5: u16 = 0x22;
pub const DIGIT_6: u16 = 0x23;
pub const DIGIT_7: u16 = 0x24;
pub const DIGIT_8: u16 = 0x25;
pub const DIGIT_9: u16 = 0x26;
pub const DIGIT_0: u16 = 0x27;
pub const RETURN: u16 = 0x28;
pub const ESCAPE: u16 = 0x29;
pub const BACKSPACE: u16 = 0x2a;
pub const TAB: u16 = 0x2b;
pub const SPACE: u16 = 0x2c;
pub const F1: u16 = 0x3a;
pub const F2: u16 = 0x3b;
pub const F3: u16 = 0x3c;
pub const F4: u16 = 0x3d;
pub const F5: u16 = 0x3e;
pub const F6: u16 = 0x3f;
pub const F7: u16 = 0x40;
pub const F8: u16 = 0x41;
pub const F9: u16 = 0x42;
pub const F10: u16 = 0x43;
pub const F11: u16 = 0x44;
pub const F12: u16 = 0x45;
pub const INSERT: u16 = 0x49;
pub const HOME: u16 = 0x4a;
pub const PAGE_UP: u16 = 0x4b;
pub const DELETE: u16 = 0x4c;
pub const END: u16 = 0x4d;
pub const PAGE_DOWN: u16 = 0x4e;
pub const RIGHT: u16 = 0x4f;
pub const LEFT: u16 = 0x50;
pub const DOWN: u16 = 0x51;
pub const UP: u16 = 0x52;
/// The key that opens a menu, as Shift+F10 does.
pub const MENU: u16 = 0x65;

#[cfg(test)]
mod tests {
    use super::*;

    /// In the order of the table of USB, "Keyboard/Keypad Page (0x07)". A wrong number would only be
    /// noticed by who presses that key.
    #[test]
    fn keys_have_the_numbers_of_usb() {
        #[rustfmt::skip]
        let rows: [(u16, &[u16]); 6] = [
            (0x04, &[A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z]),
            (0x1e, &[DIGIT_1, DIGIT_2, DIGIT_3, DIGIT_4, DIGIT_5, DIGIT_6, DIGIT_7, DIGIT_8, DIGIT_9, DIGIT_0]),
            (0x28, &[RETURN, ESCAPE, BACKSPACE, TAB, SPACE]),
            (0x3a, &[F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12]),
            (0x49, &[INSERT, HOME, PAGE_UP, DELETE, END, PAGE_DOWN, RIGHT, LEFT, DOWN, UP]),
            (0x65, &[MENU]),
        ];
        for (first, keys) in rows {
            let numbers: Vec<u16> = (first..).take(keys.len()).collect();
            assert_eq!(keys, numbers)
        }
    }
}
