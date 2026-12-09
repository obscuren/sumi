//! The line discipline (spec §12.3).

use sumi_term::discipline::{Discipline, DisciplineOut, KeyInput, LINE_MAX, SessionEvent};
use sumi_term::modes::Modes;

fn bytes(s: &str) -> KeyInput {
    KeyInput::Bytes(s.as_bytes().to_vec())
}

/// Runs keys through a discipline and gathers what it echoes, delivers and says.
fn run(modes: &Modes, keys: Vec<KeyInput>) -> (Vec<u8>, Vec<u8>, Vec<DisciplineOut>) {
    let mut d = Discipline::new();
    run_with(&mut d, modes, keys)
}

fn run_with(
    d: &mut Discipline,
    modes: &Modes,
    keys: Vec<KeyInput>,
) -> (Vec<u8>, Vec<u8>, Vec<DisciplineOut>) {
    let (mut echo, mut delivered, mut other) = (Vec::new(), Vec::new(), Vec::new());
    for k in keys {
        for out in d.key(modes, k) {
            match out {
                DisciplineOut::Echo(b) => echo.extend(b),
                DisciplineOut::Deliver(b) => delivered.extend(b),
                o => other.push(o),
            }
        }
    }
    (echo, delivered, other)
}

#[test]
fn a_line_is_edited_echoed_and_delivered() {
    let keys = vec![
        bytes("a"),
        bytes("b"),
        bytes("\x7f"),
        bytes("c"),
        bytes("\r"),
    ];
    let (echo, delivered, other) = run(&Modes::COOKED, keys);
    assert_eq!(echo, b"ab\x08 \x08c\r\n");
    assert_eq!(delivered, b"ac\n");
    assert!(other.is_empty());
}

#[test]
fn ctrl_u_clears_the_line() {
    let (echo, delivered, _) = run(
        &Modes::COOKED,
        vec![bytes("xyz"), bytes("\x15"), bytes("\r")],
    );
    assert_eq!(echo, b"xyz\x08 \x08\x08 \x08\x08 \x08\r\n");
    assert_eq!(delivered, b"\n");
}

#[test]
fn ctrl_w_removes_the_last_word() {
    let mut d = Discipline::new();
    let (echo, _, _) = run_with(
        &mut d,
        &Modes::COOKED,
        vec![bytes("ls -la  "), bytes("\x17")],
    );
    assert_eq!(d.line(), b"ls ");
    // 8 typed characters echoed, then "-la  " (5) erased.
    assert_eq!(echo.len(), 8 + 5 * 3);
    run_with(&mut d, &Modes::COOKED, vec![bytes("\x17")]);
    assert_eq!(d.line(), b"");
}

#[test]
fn ctrl_d_ends_input_on_an_empty_line_and_delivers_otherwise() {
    let (_, delivered, other) = run(&Modes::COOKED, vec![KeyInput::EndOfLine]);
    assert!(delivered.is_empty());
    assert_eq!(other, vec![DisciplineOut::EndOfInput]);
    let (_, delivered, other) = run(&Modes::COOKED, vec![bytes("xy"), KeyInput::EndOfLine]);
    assert_eq!(
        delivered, b"xy",
        "no newline: the program reads what was typed"
    );
    assert!(other.is_empty());
    let mut d = Discipline::new();
    run_with(
        &mut d,
        &Modes::COOKED,
        vec![bytes("xy"), KeyInput::EndOfLine],
    );
    assert_eq!(d.line(), b"", "and the line is empty after it");
}

#[test]
fn keys_as_events_make_events_and_drop_the_line() {
    for (key, event) in [
        (KeyInput::Interrupt, SessionEvent::Interrupt),
        (KeyInput::Suspend, SessionEvent::Suspend),
        (KeyInput::Quit, SessionEvent::Quit),
    ] {
        let mut d = Discipline::new();
        let (_, delivered, other) =
            run_with(&mut d, &Modes::COOKED, vec![bytes("xy"), key, bytes("\r")]);
        assert_eq!(other, vec![DisciplineOut::Event(event)]);
        assert_eq!(delivered, b"\n", "xy was dropped");
    }
}

#[test]
fn raw_mode_delivers_everything() {
    let (echo, delivered, other) = run(
        &Modes::RAW,
        vec![
            KeyInput::Interrupt,
            bytes("a"),
            bytes("\x1b[A"),
            KeyInput::EndOfLine,
            KeyInput::Suspend,
        ],
    );
    assert_eq!(delivered, b"\x03a\x1b[A\x04\x1a");
    assert!(echo.is_empty() && other.is_empty());
    let out = Discipline::new().key(&Modes::RAW, KeyInput::Interrupt);
    assert_eq!(out, vec![DisciplineOut::Deliver(vec![0x03])]);
}

#[test]
fn echo_off_delivers_without_echo() {
    let modes = Modes {
        echo: false,
        ..Modes::COOKED
    };
    let (echo, delivered, _) = run(&modes, vec![bytes("hi"), bytes("\x7f"), bytes("\r")]);
    assert!(echo.is_empty());
    assert_eq!(delivered, b"h\n");
}

#[test]
fn a_long_line_is_capped() {
    let mut d = Discipline::new();
    let long = "x".repeat(5000);
    let (echo, _, _) = run_with(&mut d, &Modes::COOKED, vec![bytes(&long)]);
    assert_eq!(d.line().len(), LINE_MAX);
    assert_eq!(echo.len(), LINE_MAX, "past the cap nothing echoes");
    // Backspace still works past it, and the newline is always delivered.
    run_with(&mut d, &Modes::COOKED, vec![bytes("\x7f"), bytes("y")]);
    assert_eq!(d.line().len(), LINE_MAX);
    let (_, delivered, _) = run_with(&mut d, &Modes::COOKED, vec![bytes("\r")]);
    assert_eq!(delivered.len(), LINE_MAX + 1);
    assert_eq!(delivered.last(), Some(&b'\n'));
}

#[test]
fn wide_characters_are_erased_by_their_width() {
    let mut d = Discipline::new();
    let (echo, _, _) = run_with(
        &mut d,
        &Modes::COOKED,
        vec![bytes("\u{3042}"), bytes("\x7f")],
    );
    assert_eq!(echo, "\u{3042}\x08\x08  \x08\x08".as_bytes());
    assert_eq!(d.line(), b"");
}

#[test]
fn escape_sequences_are_not_line_text() {
    let mut d = Discipline::new();
    let (echo, _, _) = run_with(&mut d, &Modes::COOKED, vec![bytes("a"), bytes("\x1b[A")]);
    assert_eq!(d.line(), b"a");
    assert_eq!(echo, b"a");
}

#[test]
fn non_canonical_echo_delivers_each_key() {
    let modes = Modes {
        canonical: false,
        echo: true,
        ..Modes::COOKED
    };
    let (echo, delivered, _) = run(&modes, vec![bytes("a"), bytes("\r")]);
    assert_eq!(echo, b"a\r\n");
    assert_eq!(delivered, b"a\r");
}

#[test]
fn classifying_key_bytes() {
    assert_eq!(KeyInput::from_bytes(&[3]), KeyInput::Interrupt);
    assert_eq!(KeyInput::from_bytes(&[0x1A]), KeyInput::Suspend);
    assert_eq!(KeyInput::from_bytes(&[0x1C]), KeyInput::Quit);
    assert_eq!(KeyInput::from_bytes(&[4]), KeyInput::EndOfLine);
    assert_eq!(KeyInput::from_bytes(b"a"), bytes("a"));
    assert_eq!(KeyInput::from_bytes(b"\x1b[A"), bytes("\x1b[A"));
}

#[test]
fn arbitrary_bytes_never_panic() {
    let mut d = Discipline::new();
    let mut x: u32 = 0x9E37_79B9;
    for i in 0..10_000 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let n = (x % 9) as usize;
        let chunk: Vec<u8> = (0..n).map(|k| (x >> (k * 3)) as u8).collect();
        let modes = Modes {
            canonical: i % 3 != 0,
            echo: i % 5 != 0,
            keys_as_events: i % 7 != 0,
            map_newline: true,
        };
        d.key(&modes, KeyInput::from_bytes(&chunk));
        assert!(d.line().len() <= LINE_MAX);
    }
}

/// Ruling T3c-I1: a line any character of which was stored with echo off is marked unseen
/// until it is delivered, cleared or erased to nothing; keys typed with echo on do not unmark
/// it.
#[test]
fn a_line_typed_with_echo_off_is_marked_unseen() {
    let quiet = Modes {
        echo: false,
        ..Modes::COOKED
    };
    let mut d = Discipline::new();
    d.key(&Modes::COOKED, bytes("ab"));
    assert!(!d.unseen());
    d.key(&quiet, bytes("c"));
    assert!(d.unseen());
    d.key(&Modes::COOKED, bytes("d"));
    assert!(
        d.unseen(),
        "seen keys after unseen ones leave the line unseen"
    );
    d.key(&Modes::COOKED, bytes("\r"));
    assert!(!d.unseen(), "a delivered line is gone");
    d.key(&quiet, bytes("x"));
    d.clear();
    assert!(!d.unseen());
    d.key(&quiet, bytes("x"));
    d.key(&quiet, bytes("\u{8}"));
    assert!(!d.unseen(), "a line erased to nothing holds nothing unseen");
    // Erasing only some of it leaves it unseen.
    d.key(&quiet, bytes("xy"));
    d.key(&Modes::COOKED, bytes("\u{8}"));
    assert!(d.unseen());
}
