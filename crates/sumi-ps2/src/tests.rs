//! Host tests of the PS/2 decoders: every key of the set 1 table, the `E0`/`E1` sequences,
//! lost keys, mouse packets with and without a wheel, resynchronisation, and random bytes.

use super::*;
use std::vec::Vec;

/// Every one-byte set 1 key and its HID usage (page 7), written out from the set 1 and HID
/// usage tables independently of the decoder's own table.
const PLAIN: &[(u8, u16, &str)] = &[
    (0x01, 0x29, "Escape"),
    (0x02, 0x1E, "1"),
    (0x03, 0x1F, "2"),
    (0x04, 0x20, "3"),
    (0x05, 0x21, "4"),
    (0x06, 0x22, "5"),
    (0x07, 0x23, "6"),
    (0x08, 0x24, "7"),
    (0x09, 0x25, "8"),
    (0x0A, 0x26, "9"),
    (0x0B, 0x27, "0"),
    (0x0C, 0x2D, "-"),
    (0x0D, 0x2E, "="),
    (0x0E, 0x2A, "Backspace"),
    (0x0F, 0x2B, "Tab"),
    (0x10, 0x14, "Q"),
    (0x11, 0x1A, "W"),
    (0x12, 0x08, "E"),
    (0x13, 0x15, "R"),
    (0x14, 0x17, "T"),
    (0x15, 0x1C, "Y"),
    (0x16, 0x18, "U"),
    (0x17, 0x0C, "I"),
    (0x18, 0x12, "O"),
    (0x19, 0x13, "P"),
    (0x1A, 0x2F, "["),
    (0x1B, 0x30, "]"),
    (0x1C, 0x28, "Enter"),
    (0x1D, 0xE0, "Left Control"),
    (0x1E, 0x04, "A"),
    (0x1F, 0x16, "S"),
    (0x20, 0x07, "D"),
    (0x21, 0x09, "F"),
    (0x22, 0x0A, "G"),
    (0x23, 0x0B, "H"),
    (0x24, 0x0D, "J"),
    (0x25, 0x0E, "K"),
    (0x26, 0x0F, "L"),
    (0x27, 0x33, ";"),
    (0x28, 0x34, "'"),
    (0x29, 0x35, "`"),
    (0x2A, 0xE1, "Left Shift"),
    (0x2B, 0x31, "\\"),
    (0x2C, 0x1D, "Z"),
    (0x2D, 0x1B, "X"),
    (0x2E, 0x06, "C"),
    (0x2F, 0x19, "V"),
    (0x30, 0x05, "B"),
    (0x31, 0x11, "N"),
    (0x32, 0x10, "M"),
    (0x33, 0x36, ","),
    (0x34, 0x37, "."),
    (0x35, 0x38, "/"),
    (0x36, 0xE5, "Right Shift"),
    (0x37, 0x55, "Keypad *"),
    (0x38, 0xE2, "Left Alt"),
    (0x39, 0x2C, "Space"),
    (0x3A, 0x39, "Caps Lock"),
    (0x3B, 0x3A, "F1"),
    (0x3C, 0x3B, "F2"),
    (0x3D, 0x3C, "F3"),
    (0x3E, 0x3D, "F4"),
    (0x3F, 0x3E, "F5"),
    (0x40, 0x3F, "F6"),
    (0x41, 0x40, "F7"),
    (0x42, 0x41, "F8"),
    (0x43, 0x42, "F9"),
    (0x44, 0x43, "F10"),
    (0x45, 0x53, "Num Lock"),
    (0x46, 0x47, "Scroll Lock"),
    (0x47, 0x5F, "Keypad 7"),
    (0x48, 0x60, "Keypad 8"),
    (0x49, 0x61, "Keypad 9"),
    (0x4A, 0x56, "Keypad -"),
    (0x4B, 0x5C, "Keypad 4"),
    (0x4C, 0x5D, "Keypad 5"),
    (0x4D, 0x5E, "Keypad 6"),
    (0x4E, 0x57, "Keypad +"),
    (0x4F, 0x59, "Keypad 1"),
    (0x50, 0x5A, "Keypad 2"),
    (0x51, 0x5B, "Keypad 3"),
    (0x52, 0x62, "Keypad 0"),
    (0x53, 0x63, "Keypad ."),
    (0x54, 0x46, "SysRq (Alt+Print Screen)"),
    (0x56, 0x64, "Non-US \\ |"),
    (0x57, 0x44, "F11"),
    (0x58, 0x45, "F12"),
    (0x70, 0x88, "Katakana/Hiragana"),
    (0x73, 0x87, "Ro"),
    (0x79, 0x8A, "Henkan"),
    (0x7B, 0x8B, "Muhenkan"),
    (0x7D, 0x89, "Yen"),
];

/// Every `E0`-prefixed key and its HID usage.
const EXTENDED: &[(u8, u16, &str)] = &[
    (0x1C, 0x58, "Keypad Enter"),
    (0x1D, 0xE4, "Right Control"),
    (0x20, 0x7F, "Mute"),
    (0x2E, 0x81, "Volume Down"),
    (0x30, 0x80, "Volume Up"),
    (0x35, 0x54, "Keypad /"),
    (0x37, 0x46, "Print Screen"),
    (0x38, 0xE6, "Right Alt"),
    (0x46, 0x48, "Break (Ctrl+Pause)"),
    (0x47, 0x4A, "Home"),
    (0x48, 0x52, "Up"),
    (0x49, 0x4B, "Page Up"),
    (0x4B, 0x50, "Left"),
    (0x4D, 0x4F, "Right"),
    (0x4F, 0x4D, "End"),
    (0x50, 0x51, "Down"),
    (0x51, 0x4E, "Page Down"),
    (0x52, 0x49, "Insert"),
    (0x53, 0x4C, "Delete"),
    (0x5B, 0xE3, "Left GUI"),
    (0x5C, 0xE7, "Right GUI"),
    (0x5D, 0x65, "Menu"),
    (0x5E, 0x66, "Power"),
];

/// Feeds `bytes` and collects every event.
fn keys(dec: &mut KeyDecoder, bytes: &[u8]) -> Vec<(u16, bool)> {
    bytes.iter().filter_map(|&b| dec.feed(b)).collect()
}

#[test]
fn every_plain_key_makes_and_breaks() {
    let mut dec = KeyDecoder::new();
    for &(code, usage, name) in PLAIN {
        assert_eq!(
            dec.feed(code),
            Some((usage, true)),
            "{name} make {code:#04x}"
        );
        assert_eq!(dec.feed(code | 0x80), Some((usage, false)), "{name} break");
    }
}

#[test]
fn every_extended_key_makes_and_breaks() {
    let mut dec = KeyDecoder::new();
    for &(code, usage, name) in EXTENDED {
        assert_eq!(dec.feed(0xE0), None, "{name} prefix");
        assert_eq!(
            dec.feed(code),
            Some((usage, true)),
            "{name} make E0 {code:#04x}"
        );
        assert_eq!(dec.feed(0xE0), None);
        assert_eq!(dec.feed(code | 0x80), Some((usage, false)), "{name} break");
    }
}

#[test]
fn unmapped_codes_give_nothing_and_do_not_disturb_the_next_key() {
    let mut dec = KeyDecoder::new();
    let mapped: Vec<u8> = PLAIN.iter().map(|&(c, _, _)| c).collect();
    for code in 0..0x80u8 {
        if !mapped.contains(&code) {
            assert_eq!(dec.feed(code), None, "{code:#04x}");
            assert_eq!(dec.feed(code | 0x80), None);
        }
    }
    let mapped: Vec<u8> = EXTENDED.iter().map(|&(c, _, _)| c).collect();
    for code in 0..0x80u8 {
        if !mapped.contains(&code) {
            assert_eq!(
                keys(&mut dec, &[0xE0, code, 0xE0, code | 0x80]),
                [],
                "E0 {code:#04x}"
            );
        }
    }
    assert_eq!(dec.feed(0x1E), Some((0x04, true)));
}

#[test]
fn print_screen() {
    let mut dec = KeyDecoder::new();
    // Alone: the fake Left Shift (E0 2A / E0 AA) around it is dropped.
    assert_eq!(keys(&mut dec, &[0xE0, 0x2A, 0xE0, 0x37]), [(0x46, true)]);
    assert_eq!(keys(&mut dec, &[0xE0, 0xB7, 0xE0, 0xAA]), [(0x46, false)]);
    // With Shift held, the keyboard sends only E0 37 / E0 B7.
    assert_eq!(
        keys(&mut dec, &[0x2A, 0xE0, 0x37, 0xE0, 0xB7, 0xAA]),
        [(0xE1, true), (0x46, true), (0x46, false), (0xE1, false)]
    );
    // The fake Right Shift (E0 36 / E0 B6), sent around keypad keys with Num Lock, is dropped.
    assert_eq!(keys(&mut dec, &[0xE0, 0x36, 0xE0, 0xB6]), []);
}

#[test]
fn pause() {
    let mut dec = KeyDecoder::new();
    let pause = [0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5];
    assert_eq!(keys(&mut dec, &pause), [(0x48, true), (0x48, false)]);
    // The press comes as soon as its three bytes are in.
    assert_eq!(keys(&mut dec, &pause[..3]), [(0x48, true)]);
    assert_eq!(keys(&mut dec, &pause[3..]), [(0x48, false)]);
    // Twice in a row, then a plain key: no state left behind.
    assert_eq!(keys(&mut dec, &[pause, pause].concat()).len(), 4);
    assert_eq!(dec.feed(0x10), Some((0x14, true)));
}

#[test]
fn broken_prefix_sequences_recover() {
    let mut dec = KeyDecoder::new();
    // E1 with the wrong bytes after it: nothing, and the next key decodes.
    assert_eq!(keys(&mut dec, &[0xE1, 0x1E, 0x9E]), []);
    assert_eq!(dec.feed(0x1E), Some((0x04, true)));
    // A prefix interrupted by another prefix: the last one counts.
    assert_eq!(keys(&mut dec, &[0xE1, 0xE0, 0x48]), [(0x52, true)]);
    assert_eq!(keys(&mut dec, &[0xE0, 0xE0, 0x48]), [(0x52, true)]);
    assert_eq!(keys(&mut dec, &[0xE0, 0xE1, 0x1D, 0x45]), [(0x48, true)]);
    // A prefix applies to one key only.
    assert_eq!(
        keys(&mut dec, &[0xE0, 0x1D, 0x1D]),
        [(0xE4, true), (0xE0, true)]
    );
}

/// xorshift64*: deterministic, so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn random_key_bytes_never_panic() {
    let mut rng = Rng(0x5EED_0052);
    for _ in 0..10_000 {
        let mut dec = KeyDecoder::new();
        let len = rng.below(64);
        for _ in 0..len {
            // Prefixes often, so the E0 and E1 states are exercised.
            let byte = match rng.below(4) {
                0 => [0xE0, 0xE1][rng.below(2)],
                _ => rng.next() as u8,
            };
            if let Some((usage, _)) = dec.feed(byte) {
                assert!(usage != 0 && usage <= 0xE7, "usage {usage:#x}");
            }
        }
    }
}

// The mouse.

fn packets(dec: &mut MouseDecoder, bytes: &[u8]) -> Vec<MousePacket> {
    bytes.iter().filter_map(|&b| dec.feed(b)).collect()
}

fn packet(dx: i16, dy: i16, wheel: i8, buttons: u8) -> MousePacket {
    MousePacket {
        dx,
        dy,
        wheel,
        buttons,
    }
}

#[test]
fn three_byte_packets() {
    let mut dec = MouseDecoder::new(false);
    // Right 5, up 3 (PS/2's y is up positive), left button.
    assert_eq!(dec.feed(0x09), None);
    assert_eq!(dec.feed(0x05), None);
    assert_eq!(dec.feed(0x03), Some(packet(5, -3, 0, 1)));
    // Left 1 (x sign), down 2 (y sign), right and middle buttons.
    assert_eq!(
        packets(&mut dec, &[0x3E, 0xFF, 0xFE]),
        [packet(-1, 2, 0, 6)]
    );
    // The extremes of the 9-bit range: -256 and +255.
    assert_eq!(
        packets(&mut dec, &[0x18, 0x00, 0xFF]),
        [packet(-256, -255, 0, 0)]
    );
    assert_eq!(
        packets(&mut dec, &[0x28, 0xFF, 0x00]),
        [packet(255, 256, 0, 0)]
    );
}

#[test]
fn overflow_saturates_in_the_sign_direction() {
    let mut dec = MouseDecoder::new(false);
    // X overflow right, Y overflow down.
    assert_eq!(
        packets(&mut dec, &[0xE8, 0x12, 0x34]),
        [packet(255, 256, 0, 0)]
    );
    // X overflow left, Y overflow up.
    assert_eq!(
        packets(&mut dec, &[0xD8, 0x12, 0x34]),
        [packet(-256, -255, 0, 0)]
    );
}

#[test]
fn four_byte_wheel_packets() {
    let mut dec = MouseDecoder::new(true);
    // Up 1, wheel one notch toward the user (+1) then away (-1).
    assert_eq!(dec.feed(0x08), None);
    assert_eq!(dec.feed(0x00), None);
    assert_eq!(dec.feed(0x01), None);
    assert_eq!(dec.feed(0x01), Some(packet(0, -1, 1, 0)));
    assert_eq!(
        packets(&mut dec, &[0x0C, 0x02, 0x00, 0xFF]),
        [packet(2, 0, -1, 4)]
    );
    // Without a wheel the fourth byte would be the next packet's first.
    let mut dec = MouseDecoder::new(false);
    assert_eq!(
        packets(&mut dec, &[0x08, 0x00, 0x01, 0x09, 0x00, 0x00]).len(),
        2
    );
}

#[test]
fn a_stream_starting_mid_packet_resynchronises() {
    let mut dec = MouseDecoder::new(false);
    // The tail of a packet (bit 3 clear in both bytes), then whole packets.
    let stream = [0x05, 0x02, 0x09, 0x01, 0x02, 0x08, 0x03, 0x04];
    assert_eq!(
        packets(&mut dec, &stream),
        [packet(1, -2, 0, 1), packet(3, -4, 0, 0)]
    );

    let mut dec = MouseDecoder::new(true);
    let stream = [
        0x00, 0x07, 0x01, 0x08, 0x01, 0x01, 0x00, 0x0A, 0x00, 0x00, 0x00,
    ];
    assert_eq!(
        packets(&mut dec, &stream),
        [packet(1, -1, 0, 0), packet(0, 0, 0, 2)]
    );
}

#[test]
fn random_mouse_bytes_never_panic() {
    let mut rng = Rng(0x5EED_0053);
    for i in 0..10_000 {
        let mut dec = MouseDecoder::new(i % 2 == 0);
        let len = rng.below(64);
        for _ in 0..len {
            if let Some(p) = dec.feed(rng.next() as u8) {
                assert!((-256..=255).contains(&p.dx) && (-255..=256).contains(&p.dy));
                assert!(p.buttons <= 7);
            }
        }
    }
}

/// What one reading gives after `typed` waited: the keyboard keeps 16 bytes and drops what comes
/// then without a word, as QEMU does.
fn read_after(typed: &[u8]) -> (Vec<(u16, bool)>, bool) {
    let mut dec = KeyDecoder::new();
    let mut reading = KeyReading::new();
    let mut got = Vec::new();
    for &byte in typed.iter().take(16) {
        reading.take(byte);
        got.extend(dec.feed(byte));
    }
    (got, reading.pause(false))
}
/// `n` letters, each pressed and let go.
fn typed(n: usize) -> Vec<u8> {
    (0x10..)
        .take(n)
        .flat_map(|make| [make, make | 0x80])
        .collect()
}

/// The line that the owner of a slow machine typed ahead: its Return was gone.
#[test]
fn a_dropped_return_is_told() {
    let mut line = typed(8);
    line.extend([0x1C, 0x9C]);
    let (got, lost) = read_after(&line);
    assert!(!got.contains(&(0x28, true)));
    assert_eq!(got.len(), 16, "nothing else shows it");
    assert!(lost);
}

/// Whatever was dropped is told, and up to seven keys never are.
#[test]
fn no_drop_goes_untold_and_few_keys_are_no_loss() {
    for n in 0..40 {
        let all = typed(n);
        let (_, lost) = read_after(&all);
        assert!(lost || all.len() <= 16, "{n} keys");
        // Eight keys fill it, and look the same whether or not a ninth was dropped.
        assert_eq!(lost, n >= 8, "{n} keys");
    }
}

/// Keys with a prefix and with Shift are longer. The count is of bytes, as the room is.
#[test]
fn a_chord_fills_the_room_with_fewer_keys() {
    let up = [0xE0, 0x48, 0xE0, 0xC8];
    assert!(!read_after(&up.repeat(3)).1);
    assert!(read_after(&up.repeat(4)).1);
    // The last byte that fits is a prefix. What follows it is gone.
    let mut cut = typed(7);
    cut.extend([0x39, 0xE0, 0x5B]);
    let (got, lost) = read_after(&cut);
    assert!(lost && !got.contains(&(0xE3, true)));
}

/// A keyboard that has no more room itself says so with a byte, 0x00 or 0xFF by its set of codes.
#[test]
fn a_keyboard_that_says_that_it_lost_keys_is_believed() {
    for code in [0x00, 0xFF] {
        assert!(read_after(&[0x1E, 0x9E, code, 0x1E, 0x9E]).1);
        assert!(read_after(&[code]).1);
        assert_eq!(KeyDecoder::new().feed(code), None);
    }
    for code in 0x01..=0xFE {
        assert!(!read_after(&[code]).1, "{code:#x}");
    }
}

/// Each key is read as it comes, for as long as the person types.
#[test]
fn typing_that_is_read_in_time_is_never_a_loss() {
    for byte in typed(100) {
        assert!(!read_after(&[byte]).1);
    }
}

/// The driver reads a part and comes back for the rest.
#[test]
fn a_full_keyboard_that_is_read_in_two_parts_is_told_once() {
    let line = typed(8);
    for cut in 0..=line.len() {
        let mut reading = KeyReading::new();
        let mut told = 0;
        for (part, more) in [(&line[..cut], true), (&line[cut..], false)] {
            part.iter().for_each(|&byte| reading.take(byte));
            told += usize::from(reading.pause(more));
        }
        assert_eq!(told, 1, "cut at {cut}");
        assert!(!reading.pause(false), "the next one begins at nothing");
    }
}

/// What was read before the controller was empty does not count for later keys.
#[test]
fn keys_that_were_read_in_time_do_not_add_up() {
    let mut reading = KeyReading::new();
    for byte in typed(100) {
        reading.take(byte);
        assert!(!reading.pause(false));
    }
}

/// The keyboard repeats an arrow with its prefix.
#[test]
fn a_held_arrow_fills_the_room_with_eight_repeats() {
    assert!(!read_after(&[0xE0, 0x48].repeat(7)).1);
    assert!(read_after(&[0xE0, 0x48].repeat(8)).1);
    assert!(!read_after(&[0x1E; 15]).1);
    assert!(read_after(&[0x1E; 16]).1);
}
