//! No output pattern pushes a console past its memory (the final review's Important 1, and the
//! controller's ruling on it): a terminal held by `consoled::history::Bounded` to the default
//! `scrollback` budget, flooded until its history is full several times over with output that
//! makes every cell cost more than a plain one, stays within the heap it had when it was made
//! plus the budget, and still answers (a cursor report: the console is still there).
//!
//! The patterns: a combining mark on every cell; an underline colour (SGR 58) changed on every
//! character; a hyperlink (OSC 8) on every character; and all of these mixed, with wide
//! characters under marks and pushed titles. Apart: the title stack (pushed 10 000 times) and
//! a million marks on one cell, which must not grow the heap at all beyond a few KiB.
//!
//! Measured with `consoled`'s counting allocator, at the consoles boot's 1920×1200 (the grid
//! 238×60), and the marks also at the normal boot's 1280×800. One test, so nothing else in this
//! binary allocates meanwhile.

use consoled::heap::{self, Counting};
use consoled::history::Bounded;
use consoled::screen::{grid, history_lines};
use sumi_config::console::SCROLLBACK_DEFAULT as BUDGET;
use sumi_term::screen::Terminal;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// JetBrains Mono at `FONT_MONO_PX` (checked in `history.rs`).
const CELL: (u32, u32) = (8, 19);
/// What the heap may go past the limit by: what one `FEED_CHUNK` allocates before the heap is
/// read again, with margin.
const SLACK: usize = 1 << 20;
/// A hyperlink's address, 64 bytes.
const URI: &str = "https://example.org/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[derive(Clone, Copy, Debug)]
enum Pattern {
    Marks,
    UnderlineColour,
    Hyperlinks,
    Mixed,
}

/// Line `i` of `pattern`, `cols` cells wide, ended by `\r\n`, into `out`.
fn line(pattern: Pattern, i: usize, cols: usize, out: &mut Vec<u8>) {
    out.clear();
    let pattern = match pattern {
        Pattern::Mixed => match i % 5 {
            0 => Pattern::Marks,
            1 => Pattern::UnderlineColour,
            2 => Pattern::Hyperlinks,
            3 => {
                // Wide characters, each with two marks (the most a cell keeps) and a third.
                for _ in 0..cols / 2 {
                    out.extend_from_slice("漢\u{0301}\u{0302}\u{0303}".as_bytes());
                }
                out.extend_from_slice(b"\r\n");
                return;
            }
            _ => {
                // A title pushed, and a plain line.
                out.extend_from_slice(b"\x1b]0;");
                out.extend(std::iter::repeat_n(b't', 1000));
                out.extend_from_slice(b"\x07\x1b[22t");
                out.extend(std::iter::repeat_n(b'p', cols));
                out.extend_from_slice(b"\r\n");
                return;
            }
        },
        p => p,
    };
    for col in 0..cols {
        match pattern {
            Pattern::Marks => out.extend_from_slice("e\u{0301}".as_bytes()),
            Pattern::UnderlineColour => {
                out.extend_from_slice(format!("\x1b[58;5;{}mx", 1 + col % 2).as_bytes());
            }
            Pattern::Hyperlinks => {
                out.extend_from_slice(format!("\x1b]8;id={i}-{col};{URI}\x1b\\x").as_bytes());
            }
            Pattern::Mixed => unreachable!(),
        }
    }
    out.extend_from_slice(b"\x1b]8;;\x1b\\\x1b[59m\r\n");
}

/// A terminal for a `w`×`h` screen area as `consoled` makes it, held to the default budget.
fn console(w: u32, h: u32) -> Bounded {
    let (cols, rows) = grid(w, h, CELL);
    let term = Terminal::new(cols, rows, history_lines(cols, rows, BUDGET));
    Bounded::new(term, BUDGET)
}

/// The terminal answers a cursor report: it is still there and parsing.
fn answers(t: &mut Bounded) -> bool {
    t.feed(b"\x1b[6n");
    t.take_replies().ends_with(b"R")
}

#[test]
fn no_output_pattern_passes_the_budget() {
    let mut out = Vec::with_capacity(64 << 10);
    let mut cases = vec![(1280, 770, Pattern::Marks)];
    for p in [
        Pattern::Marks,
        Pattern::UnderlineColour,
        Pattern::Hyperlinks,
        Pattern::Mixed,
    ] {
        cases.push((1920, 1170, p));
    }
    for (w, h, pattern) in cases {
        let mut t = console(w, h);
        let limit = t.limit();
        let base = heap::reset_peak();
        let start = history_lines(t.cols(), t.rows(), BUDGET);
        // Enough lines to fill the history and the spare rows twice.
        let lines = 2 * (start + t.rows() + 1_000);
        for i in 0..lines {
            line(pattern, i, t.cols(), &mut out);
            t.feed(&out);
        }
        let peak = heap::peak();
        println!(
            "{w}x{h} {pattern:?}: {lines} lines; peak {:.1} MiB above the terminal's start \
             (budget {} MiB); history {start} lines at first, {} at the end",
            (peak - base) as f64 / f64::from(1 << 20),
            BUDGET >> 20,
            t.history()
        );
        assert!(
            peak <= limit + SLACK,
            "{w}x{h} {pattern:?}: peak {peak} past the limit {limit}"
        );
        assert!(answers(&mut t), "{w}x{h} {pattern:?}: no cursor report");
        drop(t);
    }

    // The title stack: 10 000 pushes of 1000-byte titles keep a few at most.
    let mut t = console(1920, 1170);
    let base = heap::reset_peak();
    let mut title = b"\x1b]0;".to_vec();
    title.extend(std::iter::repeat_n(b't', 1000));
    title.extend_from_slice(b"\x07\x1b[22t");
    for _ in 0..10_000 {
        t.feed(&title);
    }
    let grew = heap::live().saturating_sub(base);
    println!("title stack: {grew} bytes kept");
    assert!(grew <= 64 << 10, "the title stack kept {grew} bytes");
    assert!(answers(&mut t));
    drop(t);

    // A million marks on one cell: the cell keeps two.
    let mut t = console(1920, 1170);
    let mut marks = b"e".to_vec();
    for _ in 0..1 << 20 {
        marks.extend_from_slice("\u{0301}".as_bytes());
    }
    let base = heap::reset_peak();
    t.feed(&marks);
    let grew = heap::peak().saturating_sub(base);
    println!("a million marks on one cell: peak {grew} bytes above the start");
    assert!(grew <= 16 << 10, "one cell's marks took {grew} bytes");
    assert_eq!(t.zerowidth(0, 0).len(), 2);
    assert!(answers(&mut t));
}
