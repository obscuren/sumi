//! The console's screen (spec §6.3, §23): **one buffer**, drawn only between `Shown` and the
//! next `Damage` (plan 7c Review Focus 2), so `dispd` never copies a half-drawn line.
//!
//! [`Screen`] says when the program may draw and what: the terminal's changed cells are
//! collected ([`Screen::damage`], merged per row, so the collection is bounded by the
//! screen's rows) while a `Damage` waits for its `Shown`; [`Screen::take`] hands them over
//! once it may draw again. `Front` owes `dispd` a whole-screen `Damage` (ruling H6), sent
//! once any draw in progress is shown. The cursor blinks only while in front.
//!
//! Also here: the cell grid a screen of a given size holds ([`grid`]), the `Damage`
//! rectangles of what was drawn ([`damage_rects`], at most `MAX_RECTS`), and the scroll keys.
//!
//! No system calls.

use sumi_proto::screen::{MAX_RECTS, Rect};
use sumi_term::keys::{Mods, usage};
use sumi_term::screen::CellRange;

/// The padding around the cells, in pixels (`sumi_style::TERM_PADDING_PX`).
pub const PADDING: u32 = sumi_style::TERM_PADDING_PX as u32;
/// The most columns and rows a console makes, whatever screen it is given (a screen's size
/// comes from `dispd`, a peer: the terminal allocates columns × rows cells).
pub const MAX_COLS: usize = 512;
pub const MAX_ROWS: usize = 256;
/// The largest screen a console maps, in pixels (`stride` × `height`): 64 Mi pixels.
pub const MAX_PIXELS: u64 = 1 << 26;

/// The most lines of history a console keeps (spec §10: "e.g. 10 000 lines").
pub const HISTORY_MAX: usize = 10_000;
/// The bytes of one cell (`alacritty_terminal`'s `Cell`, at most 24 bytes: its own check).
/// A cell with marks has extra storage besides; [`crate::history::Bounded`] holds the real
/// total to the budget.
pub const CELL_BYTES: usize = 24;
/// The bytes of a row besides its cells: its `Row` in the grid's list (a `Vec` and a count, 32
/// bytes, and the list's spare capacity, as much again at most) and its cells' heap chunk
/// header, rounded up.
pub const ROW_BYTES: usize = 80;
/// The rows the emulator allocates ahead of the lines in use, at most (`MAX_CACHE_SIZE` in
/// `alacritty_terminal`'s grid storage: it grows by 64 rows at a time, SUMI.md patch 12).
pub const SPARE_ROWS: usize = 64;
/// The parser's fixed cost: `vte`'s synchronised-update buffer (2 MiB, made with the
/// terminal) and a little state.
pub const PARSER_BYTES: usize = (2 << 20) + (64 << 10);
/// The heap a console may grow to besides its terminal's budget once it runs: the glyph cache
/// (at most 4096 glyphs), the jobs' and messages' buffers, and the slack of one
/// [`crate::history::FEED_CHUNK`] parsed past the limit.
pub const GROWTH_BYTES: usize = 2 << 20;
/// The log screen's kept records besides (10 000 of at most 440 bytes of text and a tag:
/// [`crate::logview::KEEP`]), with margin.
pub const LOG_RECORDS_BYTES: usize = 6 << 20;
/// A console's memory outside its heap, and the heap's own overhead: the program's image (about
/// 1 MiB), the work thread's 1 MiB stack, the main thread's and the thread-local blocks, and
/// margin for the heap's chunk headers and its 64 KiB growth steps.
pub const PROGRAM_BYTES: usize = 4 << 20;
/// The smallest budget [`fitting_budget`] halves to.
pub const BUDGET_FLOOR: usize = 256 << 10;

/// The lines of history a console keeps whose rows hold `cols` cells, with `rows` rows on
/// screen: as many as fit `budget` bytes (the `scrollback` setting) with the screen's rows
/// twice (the main and the alternate screen) and the spare rows, at most [`HISTORY_MAX`].
pub fn history_lines(cols: usize, rows: usize, budget: usize) -> usize {
    let line = cols * CELL_BYTES + ROW_BYTES;
    (budget / line)
        .saturating_sub(2 * rows + SPARE_ROWS)
        .min(HISTORY_MAX)
}

/// The budget that fits the console's memory, checked at start (the `scrollback` setting may
/// be larger than its `frames` cap holds): `budget` if `fits(budget + extra)` (a reservation of
/// that many bytes succeeds), else halved until it does, down to [`BUDGET_FLOOR`]. The second
/// value is the warning to log once when the budget was cut (`scrollback 64M does not fit;
/// using 16M`).
pub fn fitting_budget(
    budget: usize,
    extra: usize,
    mut fits: impl FnMut(usize) -> bool,
) -> (usize, Option<String>) {
    let mut b = budget;
    while !fits(b.saturating_add(extra)) && b > BUDGET_FLOOR {
        b = (b / 2).max(BUDGET_FLOOR);
    }
    let warning = (b != budget).then(|| {
        format!(
            "scrollback {} does not fit; using {}",
            size_text(budget),
            size_text(b)
        )
    });
    (b, warning)
}

/// `bytes` as the setting writes it: `20M`, `512K`, or bytes.
pub fn size_text(bytes: usize) -> String {
    if bytes.is_multiple_of(1 << 20) {
        format!("{}M", bytes >> 20)
    } else if bytes.is_multiple_of(1 << 10) {
        format!("{}K", bytes >> 10)
    } else {
        format!("{bytes}")
    }
}

/// The most cells a terminal's rows may hold memory for, which sets its history
/// ([`RowCells::history`]): the columns it was made with, and more after a resize. A row
/// keeps its memory when its line gets narrower, and a row that grows (or takes the text a
/// narrower line wrapped onto it) may get up to twice what it needs, as a `Vec` grows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowCells(usize);

impl RowCells {
    /// A terminal made `cols` wide.
    pub fn new(cols: usize) -> RowCells {
        RowCells(cols)
    }

    /// Its lines become `cols` wide (from another width).
    pub fn resized(&mut self, cols: usize) {
        self.0 = self.0.max(cols).max((2 * cols).min(2 * self.0));
    }

    pub fn cells(&self) -> usize {
        self.0
    }

    /// The lines of history it keeps with `rows` rows on screen and `budget` bytes
    /// ([`history_lines`]).
    pub fn history(&self, rows: usize, budget: usize) -> usize {
        history_lines(self.0, rows, budget)
    }
}

/// What to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Draw {
    /// Everything: the background and every cell.
    Whole,
    /// These cell ranges (one per row, top to bottom).
    Cells(Vec<CellRange>),
}

/// When the console may draw (see the module docs).
#[derive(Debug)]
pub struct Screen {
    rows: usize,
    /// A `Damage` was sent and its `Shown` has not come.
    waiting: bool,
    /// A whole-screen draw is owed.
    whole: bool,
    /// Per row, the changed columns collected meanwhile.
    pending: Vec<Option<(usize, usize)>>,
    front: bool,
    cursor_on: bool,
}

impl Screen {
    /// A screen of `rows` rows, just attached: it owes a whole draw.
    pub fn new(rows: usize) -> Screen {
        let mut s = Screen {
            rows: 0,
            waiting: false,
            whole: true,
            pending: Vec::new(),
            front: false,
            cursor_on: true,
        };
        s.attached(rows);
        s
    }

    /// A new buffer (attached again, or resized to `rows`): nothing waits, a whole draw is
    /// owed, and the screen is behind until `Front`.
    pub fn attached(&mut self, rows: usize) {
        self.rows = rows.min(MAX_ROWS);
        self.waiting = false;
        self.whole = true;
        self.pending = vec![None; self.rows];
        // In front only once `dispd` says so (`Front`).
        self.front = false;
        self.cursor_on = true;
    }

    /// A `Damage` could not be sent: nothing waits for it, and the next draw is whole.
    pub fn redraw(&mut self) {
        self.waiting = false;
        self.whole = true;
    }

    /// Cells changed: collect them.
    pub fn damage(&mut self, ranges: &[CellRange]) {
        for r in ranges {
            if r.left > r.right {
                continue;
            }
            if let Some(slot) = self.pending.get_mut(r.row) {
                *slot = Some(match *slot {
                    Some((l, rt)) => (l.min(r.left), rt.max(r.right)),
                    None => (r.left, r.right),
                });
            }
        }
    }

    /// `Shown`: the last `Damage` is on the screen (or the screen is not in front).
    pub fn shown(&mut self) {
        self.waiting = false;
    }

    /// `Front`: a whole draw is owed; the cursor starts its blink shown.
    pub fn front(&mut self) {
        self.front = true;
        self.whole = true;
        self.cursor_on = true;
    }

    /// `Back`: the cursor stops blinking, shown.
    pub fn back(&mut self) {
        self.front = false;
        self.cursor_on = true;
    }

    /// Whether the screen is in front.
    pub fn is_front(&self) -> bool {
        self.front
    }

    /// Whether a `Damage` waits for its `Shown`.
    pub fn is_waiting(&self) -> bool {
        self.waiting
    }

    /// Whether the cursor is drawn now.
    pub fn cursor_on(&self) -> bool {
        self.cursor_on
    }

    /// The blink timer fired: in front, the cursor turns on or off (true: its cell must be
    /// drawn again); behind, nothing changes.
    pub fn blink(&mut self) -> bool {
        if self.front {
            self.cursor_on = !self.cursor_on;
        }
        self.front
    }

    /// What to draw now, if it may draw and anything changed; it then waits for `Shown`
    /// (the caller sends the `Damage` of what it drew).
    pub fn take(&mut self) -> Option<Draw> {
        if self.waiting {
            return None;
        }
        let draw = if self.whole {
            self.pending.fill(None);
            Draw::Whole
        } else {
            let cells: Vec<CellRange> = self
                .pending
                .iter_mut()
                .enumerate()
                .filter_map(|(row, slot)| {
                    slot.take()
                        .map(|(left, right)| CellRange { row, left, right })
                })
                .collect();
            if cells.is_empty() {
                return None;
            }
            Draw::Cells(cells)
        };
        self.whole = false;
        self.waiting = true;
        Some(draw)
    }
}

/// The grid of a `width` × `height` pixel screen with `cell`-sized cells inside the padding:
/// at least 2 × 1, at most [`MAX_COLS`] × [`MAX_ROWS`].
pub fn grid(width: u32, height: u32, cell: (u32, u32)) -> (usize, usize) {
    let fit = |px: u32, cell: u32| {
        let inner = px.saturating_sub(2 * PADDING);
        inner.checked_div(cell).unwrap_or(0) as usize
    };
    (
        fit(width, cell.0).clamp(2, MAX_COLS),
        fit(height, cell.1).clamp(1, MAX_ROWS),
    )
}

/// The `Damage` rectangles of `drawn` (pixel rectangles, one per drawn range): rectangles of
/// neighbouring rows with the same columns are joined, and more than `MAX_RECTS` become their
/// bounding box. Empty rectangles are dropped.
pub fn damage_rects(drawn: &[sumi_blit::Rect]) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for r in drawn.iter().filter(|r| r.w > 0 && r.h > 0) {
        if let Some(last) = out.last_mut()
            && last.x == r.x
            && last.w == r.w
            && last.y.checked_add(last.h) == Some(r.y)
        {
            last.h += r.h;
            continue;
        }
        out.push(Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        });
    }
    if out.len() > MAX_RECTS {
        let x = out.iter().map(|r| r.x).min().unwrap_or(0);
        let y = out.iter().map(|r| r.y).min().unwrap_or(0);
        let right = out
            .iter()
            .map(|r| r.x.saturating_add(r.w))
            .max()
            .unwrap_or(0);
        let bottom = out
            .iter()
            .map(|r| r.y.saturating_add(r.h))
            .max()
            .unwrap_or(0);
        out = vec![Rect {
            x,
            y,
            w: right - x,
            h: bottom - y,
        }];
    }
    out
}

/// Shift+PgUp and Shift+PgDn scroll the view a page: +1 up into the history, −1 down; other
/// keys are `None` (and return the view to the bottom).
pub fn scroll_key(usage: u16, mods: Mods) -> Option<i32> {
    if mods != Mods::SHIFT {
        return None;
    }
    match usage {
        usage::PAGE_UP => Some(1),
        usage::PAGE_DOWN => Some(-1),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
