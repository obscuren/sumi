//! No output pattern pushes a console past its memory (the final review's Important 1, and the
//! controller's ruling on it): a terminal held by `consoled::history::Bounded` to the default
//! `scrollback` budget, flooded until its history is full several times over with output that
//! makes every cell cost more than a plain one, stays within the heap it had when it was made
//! plus the budget, and still answers (a cursor report: the console is still there).
//!
//! The patterns: a combining mark on every cell; an underline colour (SGR 58) changed on every
//! character; a hyperlink (OSC 8) on every character; and all of these mixed, with wide
//! characters under marks and pushed titles. Apart: the title stack (pushed 10 000 times) and
//! a million marks on one cell, which must not grow the heap at all beyond a few KiB; marked
//! lines inside one synchronised update (DEC 2026), ended by the program or by its timeout;
//! a whole history regrown from empty in one chunk; and a resize under the hold.
//!
//! Measured with `consoled`'s counting allocator, at the consoles boot's 1920×1200 (the grid
//! 238×60), and the marks also at the normal boot's 1280×800. One test, so nothing else in this
//! binary allocates meanwhile.

use consoled::heap::{self, Counting};
use consoled::history::Bounded;
use consoled::screen::{GROWTH_BYTES, grid, history_lines};
use sumi_config::console::SCROLLBACK_DEFAULT as BUDGET;
use sumi_term::screen::Terminal;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// JetBrains Mono at `FONT_MONO_PX` (checked in `history.rs`).
const CELL: (u32, u32) = (8, 19);
/// What the heap may go past the limit by between two reads of it (one `FEED_CHUNK`, or a
/// synchronised update ended at `SYNC_HOLD`), with margin. The regrow case is bounded by the
/// screens instead (`GROWTH_BYTES`; see there).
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
    drop(t);

    regrowing_history_from_empty_is_held();
    a_resize_under_the_hold_is_held();
    synchronised_updates_are_held();
}

/// The peak above `limit` so far, in MiB, for the log.
fn over(limit: usize) -> f64 {
    heap::peak() as f64 / f64::from(1 << 20) - limit as f64 / f64::from(1 << 20)
}

/// A synchronised update (DEC 2026, the final re-review's Important 1): `vte` holds back up
/// to 2 MiB of output after `ESC [ ? 2026 h` and parses it in one go when the update ends,
/// or when its time runs out (`damage` then ends it). Marked lines in one update, ended by
/// the program and left to time out, at both grid sizes: held within the budget all the same,
/// and the screen shows them (the update ends early, it is not lost).
fn synchronised_updates_are_held() {
    let mut out = Vec::new();
    for (w, h) in [(1280, 770), (1920, 1170)] {
        for ended in [true, false] {
            let mut t = console(w, h);
            let limit = t.limit();
            let base = heap::reset_peak();
            t.feed(b"\x1b[?2026h");
            // Just under vte's 2 MiB buffer, so the update is not ended by its size.
            let mut sent = 0;
            let mut i = 0;
            loop {
                line(Pattern::Marks, i, t.cols(), &mut out);
                if sent + out.len() >= (2 << 20) - 64 {
                    break;
                }
                t.feed(&out);
                sent += out.len();
                i += 1;
            }
            t.feed(b"last\r\n");
            if ended {
                t.feed(b"\x1b[?2026l");
            } else {
                // `consoled`'s sync timer fires and `settle` asks for the damage.
                std::thread::sleep(std::time::Duration::from_millis(200));
                let _ = t.damage();
            }
            println!(
                "{w}x{h} synchronised update ({}): {i} marked lines; peak {:.1} MiB above the \
                 terminal's start, {:+.2} MiB past the limit; history {}",
                if ended { "ended" } else { "timed out" },
                (heap::peak() - base) as f64 / f64::from(1 << 20),
                over(limit),
                t.history()
            );
            assert!(
                heap::peak() <= limit + SLACK,
                "{w}x{h} synchronised update ({ended}): peak {} past the limit {limit}",
                heap::peak()
            );
            assert!(t.sync_deadline().is_none(), "the update is over");
            let row = t.rows() - 2;
            assert_eq!(
                (0..4).map(|c| t.cell(row, c).c).collect::<String>(),
                "last",
                "{w}x{h}: the update's output is shown"
            );
            assert!(answers(&mut t));
        }
    }
}

/// History regrown from empty in one `FEED_CHUNK` (the final re-review's Minor): both screens
/// full of two-mark cells and the history full, then `ESC [ 3 J` empties it, and one chunk
/// of 4096 newlines scrolls the whole history back at once (about 19 MiB of rows).
fn regrowing_history_from_empty_is_held() {
    let mut out = Vec::new();
    for (w, h) in [(1280, 770), (1920, 1170)] {
        let mut t = console(w, h);
        let limit = t.limit();
        let lines = history_lines(t.cols(), t.rows(), BUDGET);
        let fill = |t: &mut Bounded, out: &mut Vec<u8>| {
            for _ in 0..t.rows() {
                out.clear();
                for _ in 0..t.cols() {
                    out.extend_from_slice("e\u{0301}\u{0302}".as_bytes());
                }
                out.extend_from_slice(b"\r\n");
                t.feed(out);
            }
        };
        fill(&mut t, &mut out);
        t.feed(b"\x1b[?1049h");
        fill(&mut t, &mut out);
        t.feed(b"\x1b[?1049l");
        for _ in 0..lines + t.rows() {
            t.feed(b"plain\r\n");
        }
        fill(&mut t, &mut out);
        t.feed(b"\x1b[3J");
        t.set_history(lines);
        let base = heap::reset_peak();
        t.feed(&[b'\n'; 4096]);
        println!(
            "{w}x{h} history regrown from empty: peak {:.1} MiB above the clear, {:+.2} MiB \
             past the limit; history {}",
            (heap::peak() - base) as f64 / f64::from(1 << 20),
            over(limit),
            t.history()
        );
        // Not within `SLACK`: the chunk regrows rows the budget counts, but the screens'
        // marks (two a cell, above the 24 bytes the estimate gives a cell) were live before
        // it, so the heap passes the limit by what they cost less the estimate's spare, until
        // the hold after the chunk. That is bounded by the screens, not the output, and
        // `GROWTH_BYTES`, which the start-time check reserves, holds it.
        assert!(
            heap::peak() <= limit + GROWTH_BYTES,
            "{w}x{h} regrown history: peak {} past the limit {limit}",
            heap::peak()
        );
        assert!(answers(&mut t));
    }
}

/// A resize under the hold (the final re-review's Minor): a history held below its lines by
/// marks, then 238 → 158 columns and back, as a move between the two screens would.
fn a_resize_under_the_hold_is_held() {
    let mut out = Vec::new();
    let mut t = console(1920, 1170);
    let limit = t.limit();
    let lines = 2 * (history_lines(t.cols(), t.rows(), BUDGET) + t.rows());
    for i in 0..lines {
        line(Pattern::Marks, i, t.cols(), &mut out);
        t.feed(&out);
    }
    let held = t.history();
    let base = heap::reset_peak();
    for (w, h) in [(1280, 770), (1920, 1170)] {
        let (cols, rows) = grid(w, h, CELL);
        t.resize(cols, rows, history_lines(cols, rows, BUDGET));
    }
    println!(
        "resize 238 -> 158 -> 238 columns under the hold (history {held}): peak {:.1} MiB \
         above the start, {:+.2} MiB past the limit; history {}",
        (heap::peak() - base) as f64 / f64::from(1 << 20),
        over(limit),
        t.history()
    );
    assert!(
        heap::peak() <= limit + SLACK,
        "resize under the hold: peak {} past the limit {limit}",
        heap::peak()
    );
    assert!(answers(&mut t));
}
