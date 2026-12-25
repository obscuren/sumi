//! A program's output reaches the terminal in pieces, and a piece can end inside a letter. The
//! terminal must do the same wherever the pieces end. These tests try every place, for the
//! parser (`vte`, invariant T12) and for the screen.

use alacritty_terminal::vte::{Params, Parser, Perform};
use sumi_term::screen::Terminal;

/// Letters of one to four bytes, another one for each place in a row, so that a lost letter and
/// a letter in a wrong place are both seen.
const LETTERS: [[&str; 4]; 4] = [
    ["a", "b", "c", "d"],
    ["é", "я", "λ", "ü"],
    ["€", "ế", "ก", "—"],
    ["𝐀", "𐍈", "𝛑", "𐐷"],
];

/// What is not a letter, and can be beside one or be cut itself: bytes that are not UTF-8,
/// control characters of one and two bytes, and escape sequences.
const OTHERS: [&[u8]; 18] = [
    b"\x80",
    b"\x9b",
    b"\xc3",
    b"\xe2\x82",
    b"\xf0\x9f\x98",
    b"\xc0\xaf",
    b"\xed\xa0\x80",
    b"\xff",
    b"\r\n",
    "\u{85}".as_bytes(),
    "\u{9b}".as_bytes(),
    "\u{9f}".as_bytes(),
    "\u{a0}".as_bytes(),
    b"\x1b",
    b"\x1b[31m",
    b"\x1b[2;5H",
    "\x1b]0;é\x07".as_bytes(),
    "\x1bPqé\x1b\\".as_bytes(),
];

/// All that the parser tells the terminal, in order.
#[derive(Default)]
struct Told(Vec<String>);

impl Perform for Told {
    fn print(&mut self, c: char) {
        self.0.push(format!("print {c:?}"));
    }
    fn execute(&mut self, byte: u8) {
        self.0.push(format!("execute {byte:#x}"));
    }
    fn hook(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        self.0.push(format!(
            "hook {params:?} {intermediates:?} {ignore} {action:?}"
        ));
    }
    fn put(&mut self, byte: u8) {
        self.0.push(format!("put {byte:#x}"));
    }
    fn unhook(&mut self) {
        self.0.push("unhook".into());
    }
    fn osc_dispatch(&mut self, params: &[&[u8]], bell: bool) {
        self.0.push(format!("osc {params:?} {bell}"));
    }
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        self.0.push(format!(
            "csi {params:?} {intermediates:?} {ignore} {action:?}"
        ));
    }
    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        self.0
            .push(format!("esc {intermediates:?} {ignore} {byte:#x}"));
    }
}

fn told(pieces: &[&[u8]]) -> Vec<String> {
    let mut parser = <Parser>::new();
    let mut told = Told::default();
    for piece in pieces {
        parser.advance(&mut told, piece);
    }
    // A letter still open at the end is seen in what follows it.
    parser.advance(&mut told, b"\x1b[m");
    told.0
}

/// Calls `f` with `row` in two pieces and in three, for every place, and in single bytes.
fn in_pieces(row: &[u8], mut f: impl FnMut(&[&[u8]])) {
    for first in 1..row.len() {
        let (a, rest) = row.split_at(first);
        f(&[a, rest]);
        for second in 1..rest.len() {
            let (b, c) = rest.split_at(second);
            f(&[a, b, c]);
        }
    }
    f(&row.chunks(1).collect::<Vec<_>>());
}

/// Calls `f` with every row of one to `most` parts. `part` gives those that can be at a place.
fn rows(most: usize, part: &dyn Fn(usize) -> Vec<&'static [u8]>, f: &mut dyn FnMut(&[u8])) {
    let mut before = vec![Vec::new()];
    for place in 0..most {
        let mut now = Vec::new();
        for row in &before {
            for part in part(place) {
                let row = [row.as_slice(), part].concat();
                f(&row);
                now.push(row);
            }
        }
        before = now;
    }
}

fn letters(place: usize) -> Vec<&'static [u8]> {
    LETTERS.iter().map(|l| l[place].as_bytes()).collect()
}

fn letters_and_others(place: usize) -> Vec<&'static [u8]> {
    let mut all = letters(place);
    all.extend(OTHERS);
    all
}

fn same_in_pieces(row: &[u8]) {
    let whole = told(&[row]);
    in_pieces(row, |pieces| {
        assert_eq!(told(pieces), whole, "{:?}", pieces_shown(pieces));
    });
}

fn pieces_shown(pieces: &[&[u8]]) -> Vec<String> {
    pieces
        .iter()
        .map(|p| p.escape_ascii().to_string())
        .collect()
}

#[test]
fn a_letter_after_a_split_one_is_kept() {
    for text in ["éaé", "я и", "λ ό", "é\né"] {
        same_in_pieces(text.as_bytes());
    }
}

#[test]
fn rows_of_four_letters_in_pieces() {
    rows(4, &letters, &mut same_in_pieces);
}

#[test]
fn rows_with_control_sequences_and_bytes_that_are_no_text_in_pieces() {
    rows(3, &letters_and_others, &mut same_in_pieces);
}

/// The same through [`Terminal::feed`], which does not call the parser as the tests above do.
#[test]
fn the_screen_shows_every_letter_of_a_text_in_pieces() {
    let mut t = Terminal::new(20, 2, 0);
    rows(4, &letters, &mut |row| {
        let text = std::str::from_utf8(row).unwrap();
        in_pieces(row, |pieces| {
            t.feed(b"\x1bc");
            for piece in pieces {
                t.feed(piece);
            }
            let shown: String = (0..t.cols()).map(|c| t.cell(0, c).c).collect();
            assert_eq!(shown.trim_end(), text, "{:?}", pieces_shown(pieces));
        });
    });
}
