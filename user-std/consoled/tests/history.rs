//! A console's history fits its budget (task 5 fix round 1): a terminal sized by
//! `history_lines`, flooded with twice the most history a console keeps, full-width lines,
//! takes at most `HISTORY_BUDGET` bytes besides its parser's fixed buffer, at the screen sizes
//! the boots use and across a resize between them. Measured with a counting allocator: this
//! test is alone in its binary, so nothing else allocates meanwhile.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use consoled::screen::{HISTORY_BUDGET, HISTORY_MAX, RowCells, grid, history_lines};
use sumi_term::screen::Terminal;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to `System`, only counting.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::SeqCst) + layout.size();
        PEAK.fetch_max(live, Ordering::SeqCst);
        // SAFETY: the caller's layout, as `GlobalAlloc::alloc` requires.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        // SAFETY: `ptr` came from `alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The parser's fixed cost: `vte`'s synchronised-update buffer (2 MiB, made with the
/// terminal) and a little state.
const PARSER_BYTES: usize = (2 << 20) + (64 << 10);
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

/// Starts a measurement: the peak from now on, above what is live now.
fn start() -> usize {
    let base = LIVE.load(Ordering::SeqCst);
    PEAK.store(base, Ordering::SeqCst);
    base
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
        let lines = history_lines(cols, rows);
        let base = start();
        let mut t = Terminal::new(cols, rows, lines);
        flood(&mut t);
        let peak = PEAK.load(Ordering::SeqCst) - base;
        println!("{cols}x{rows}: {lines} lines of history, {peak} bytes at most");
        assert_eq!(t.history(), lines, "{cols}x{rows}: the history is full");
        assert!(
            peak <= HISTORY_BUDGET + PARSER_BYTES,
            "{cols}x{rows} with {lines} lines took {peak} bytes"
        );
    }
    // A resize either way: the history is set first, for the rows' memory after it.
    for (from, to) in [(grids[0], grids[1]), (grids[1], grids[0])] {
        let base = start();
        let mut cells = RowCells::new(from.0);
        let mut t = Terminal::new(from.0, from.1, cells.history(from.1));
        flood(&mut t);
        cells.resized(to.0);
        t.set_history(cells.history(to.1));
        t.resize(to.0, to.1);
        flood(&mut t);
        let peak = PEAK.load(Ordering::SeqCst) - base;
        println!(
            "{from:?} to {to:?}: {} lines of history, {peak} bytes at most",
            t.history()
        );
        assert!(
            peak <= HISTORY_BUDGET + PARSER_BYTES,
            "{from:?} to {to:?} took {peak} bytes"
        );
    }
}
