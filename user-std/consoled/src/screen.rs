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
