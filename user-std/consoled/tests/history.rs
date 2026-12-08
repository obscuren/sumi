//! A console's history fits its budget (task 5 fix round 1): a terminal sized by
//! `history_lines`, flooded with twice the most history a console keeps, full-width lines,
//! takes at most the default `scrollback` budget besides its parser's fixed buffer, at the screen
//! sizes the boots use and across a resize between them: the estimate of a plain cell holds,
//! so plain text never makes `consoled` give up history. Measured with `consoled`'s counting
//! allocator: this test is alone in its binary, so nothing else allocates meanwhile.

use consoled::heap::{self, Counting};
use consoled::history::Bounded;
use consoled::screen::{HISTORY_MAX, PARSER_BYTES, RowCells, grid, history_lines};
use sumi_config::console::SCROLLBACK_DEFAULT as BUDGET;
use sumi_term::screen::Terminal;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The boots' screen areas (the screen less `dispd`'s 30-pixel status row): the normal and
/// services boots' 1280×800, the consoles boot's 1920×1200.
const SCREENS: [(u32, u32); 2] = [(1280, 770), (1920, 1170)];
/// JetBrains Mono at `FONT_MONO_PX` (`GlyphCache::cell_size`, checked below).
const CELL: (u32, u32) = (8, 19);
/// The flood: twice the most history.
const FLOOD: usize = 2 * HISTORY_MAX;

fn flood(t: &mut Terminal) {
    let cols = t.cols();
    let mut line: Vec<u8> = (0..cols).map(|i| b'a' + (i % 26) as u8).collect();
    line.extend_from_slice(b"\r\n");
    for _ in 0..FLOOD {
        t.feed(&line);
    }
}

fn flood_bounded(t: &mut Bounded) {
    let cols = t.cols();
    let mut line: Vec<u8> = (0..cols).map(|i| b'a' + (i % 26) as u8).collect();
    line.extend_from_slice(b"\r\n");
    for _ in 0..FLOOD {
        t.feed(&line);
    }
}

/// Starts a measurement: the peak from now on, above what is live now.
fn start() -> usize {
    heap::reset_peak()
}

#[test]
fn history_at_the_budget_fits() {
    let font = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
    let format = sumi_blit::Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    let glyphs = sumi_glyphs::GlyphCache::new(font, sumi_style::FONT_MONO_PX, format);
    assert_eq!(glyphs.cell_size(), CELL);
    drop(glyphs);

    let grids = SCREENS.map(|(w, h)| grid(w, h, CELL));
    for &(cols, rows) in &grids {
        let lines = history_lines(cols, rows, BUDGET);
        let base = start();
        let mut t = Terminal::new(cols, rows, lines);
        flood(&mut t);
        let peak = heap::peak() - base;
        println!("{cols}x{rows}: {lines} lines of history, {peak} bytes at most");
        assert_eq!(t.history(), lines, "{cols}x{rows}: the history is full");
        assert!(
            peak <= BUDGET + PARSER_BYTES,
            "{cols}x{rows} with {lines} lines took {peak} bytes"
        );
    }
    // A resize either way, as `consoled` makes it (`Bounded::resize`): the history shrinks
    // first, for the rows' memory during and after it.
    for (from, to) in [(grids[0], grids[1]), (grids[1], grids[0])] {
        let base = start();
        let mut cells = RowCells::new(from.0);
        let term = Terminal::new(from.0, from.1, cells.history(from.1, BUDGET));
        // No budget: this measures the estimate, not the hold.
        let mut t = Bounded::new(term, usize::MAX / 2);
        flood_bounded(&mut t);
        cells.resized(to.0);
        t.resize(to.0, to.1, cells.history(to.1, BUDGET));
        flood_bounded(&mut t);
        let peak = heap::peak() - base;
        println!(
            "{from:?} to {to:?}: {} lines of history, {peak} bytes at most",
            t.history()
        );
        assert!(
            peak <= BUDGET + PARSER_BYTES,
            "{from:?} to {to:?} took {peak} bytes"
        );
    }
}
