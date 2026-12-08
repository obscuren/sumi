//! Keys to bytes (spec §10.3): xterm's encodings.

use sumi_term::keys::{KeyModes, KeyOutput, Mods, encode, usage};
use sumi_term::layout::Layout;

fn us() -> &'static Layout {
    Layout::by_name("us").expect("the us layout")
}

fn send(key: u16, mods: Mods) -> Vec<u8> {
    send_in(key, mods, KeyModes::default())
}

fn send_in(key: u16, mods: Mods, modes: KeyModes) -> Vec<u8> {
    encode(key, mods, &modes, us()).as_bytes().to_vec()
}

const KEY_A: u16 = 0x04;
const KEY_C: u16 = 0x06;
const KEY_X: u16 = 0x1B;

#[test]
fn arrows() {
    assert_eq!(send(usage::UP, Mods::NONE), b"\x1b[A");
    assert_eq!(send(usage::DOWN, Mods::NONE), b"\x1b[B");
    assert_eq!(send(usage::RIGHT, Mods::NONE), b"\x1b[C");
    assert_eq!(send(usage::LEFT, Mods::NONE), b"\x1b[D");
    let app = KeyModes {
        app_cursor: true,
        app_keypad: false,
    };
    assert_eq!(send_in(usage::UP, Mods::NONE, app), b"\x1bOA");
    assert_eq!(send(usage::UP, Mods::CTRL), b"\x1b[1;5A");
    assert_eq!(
        send_in(usage::UP, Mods::CTRL, app),
        b"\x1b[1;5A",
        "modifiers win"
    );
    assert_eq!(send(usage::LEFT, Mods::SHIFT | Mods::ALT), b"\x1b[1;4D");
}

#[test]
fn function_and_editing_keys() {
    assert_eq!(send(usage::F1, Mods::NONE), b"\x1bOP");
    assert_eq!(send(usage::F1 + 3, Mods::NONE), b"\x1bOS");
    assert_eq!(send(usage::F1 + 4, Mods::NONE), b"\x1b[15~", "F5");
    assert_eq!(send(usage::F1 + 5, Mods::NONE), b"\x1b[17~");
    assert_eq!(send(usage::F12, Mods::NONE), b"\x1b[24~");
    assert_eq!(send(usage::F1, Mods::SHIFT), b"\x1b[1;2P");
    assert_eq!(send(usage::F1 + 4, Mods::CTRL), b"\x1b[15;5~");
    assert_eq!(send(usage::HOME, Mods::NONE), b"\x1b[H");
    assert_eq!(send(usage::END, Mods::NONE), b"\x1b[F");
    assert_eq!(send(usage::PAGE_UP, Mods::NONE), b"\x1b[5~");
    assert_eq!(send(usage::PAGE_DOWN, Mods::NONE), b"\x1b[6~");
    assert_eq!(send(usage::INSERT, Mods::NONE), b"\x1b[2~");
    assert_eq!(send(usage::DELETE, Mods::NONE), b"\x1b[3~");
}

#[test]
fn controls() {
    assert_eq!(send(KEY_C, Mods::CTRL), [0x03]);
    assert_eq!(send(KEY_A, Mods::CTRL), [0x01]);
    assert_eq!(send(KEY_A, Mods::CTRL | Mods::SHIFT), [0x01]);
    assert_eq!(send(usage::SPACE, Mods::CTRL), [0x00]);
    assert_eq!(send(0x2F, Mods::CTRL), [0x1B], "Ctrl+[");
    assert_eq!(send(0x31, Mods::CTRL), [0x1C], "Ctrl+\\");
    assert_eq!(send(usage::BACKSPACE, Mods::NONE), [0x7F]);
    assert_eq!(send(usage::ENTER, Mods::NONE), b"\r");
    assert_eq!(send(usage::TAB, Mods::NONE), b"\t");
    assert_eq!(send(usage::TAB, Mods::SHIFT), b"\x1b[Z");
    assert_eq!(send(usage::ESCAPE, Mods::NONE), [0x1B]);
}

#[test]
fn alt_prefixes_escape() {
    assert_eq!(send(KEY_X, Mods::ALT), b"\x1bx");
    assert_eq!(send(KEY_X, Mods::ALT | Mods::SHIFT), b"\x1bX");
    assert_eq!(send(KEY_C, Mods::ALT | Mods::CTRL), b"\x1b\x03");
    assert_eq!(send(usage::BACKSPACE, Mods::ALT), b"\x1b\x7f");
}

#[test]
fn characters_follow_the_layout() {
    assert_eq!(send(KEY_A, Mods::NONE), b"a");
    assert_eq!(send(KEY_A, Mods::SHIFT), b"A");
    assert_eq!(send(0x1E, Mods::SHIFT), b"!");
    assert_eq!(send(0x38, Mods::NONE), b"/");
    assert_eq!(send(0x38, Mods::SHIFT), b"?");
    let us = us();
    assert_eq!(us.name(), "us");
    assert_eq!(us.char_for(KEY_A, Mods::SHIFT), Some('A'));
    assert_eq!(us.char_for(usage::F1, Mods::NONE), None);
    assert_eq!(us.char_for(0xFFFF, Mods::NONE), None);
    assert!(Layout::by_name("de").is_none());
}

#[test]
fn keypad_follows_its_mode() {
    assert_eq!(send(usage::KP_1, Mods::NONE), b"1");
    assert_eq!(send(usage::KP_ENTER, Mods::NONE), b"\r");
    let app = KeyModes {
        app_cursor: false,
        app_keypad: true,
    };
    assert_eq!(send_in(usage::KP_1, Mods::NONE, app), b"\x1bOq");
    assert_eq!(send_in(usage::KP_ENTER, Mods::NONE, app), b"\x1bOM");
}

#[test]
fn modifier_keys_and_super_send_nothing() {
    assert_eq!(
        encode(0xE0, Mods::CTRL, &KeyModes::default(), us()),
        KeyOutput::None
    );
    assert_eq!(
        encode(KEY_A, Mods::SUPER, &KeyModes::default(), us()),
        KeyOutput::None
    );
    assert_eq!(
        encode(0x01, Mods::NONE, &KeyModes::default(), us()),
        KeyOutput::None
    );
}

#[test]
fn every_usage_and_modifier_combination_encodes_without_panic() {
    for key in 0..=0x1FFu16 {
        for m in 0..32u8 {
            for modes in [
                KeyModes::default(),
                KeyModes {
                    app_cursor: true,
                    app_keypad: true,
                },
            ] {
                let out = encode(key, Mods(m), &modes, us());
                assert!(out.as_bytes().len() <= 16);
            }
        }
    }
}
