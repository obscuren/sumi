//! A console's terminal held to its memory budget **by measurement** (the final fix wave; the
//! final review's Important 1): [`Bounded`] wraps [`Terminal`], and after every
//! [`FEED_CHUNK`] bytes it parses it reads the process's live heap ([`crate::heap`]). While
//! that is above the limit (the heap when the terminal was made, plus the budget: the
//! `scrollback` setting), it gives up history, an eighth at a time, until it is under or there
//! is none left. So no output pattern pushes a console past its cap, whatever a cell costs:
//! marks, a wide character, or anything a later `alacritty_terminal` stores per cell. The
//! line count [`crate::screen::history_lines`] gives is only where the history starts.
//!
//! A synchronised update (DEC 2026) would otherwise parse up to 2 MiB in one go, past the
//! hold: it is ended once it holds back [`SYNC_HOLD`] bytes, and the end of one whose time ran
//! out ([`Bounded::damage`]) is held too.
//!
//! A history given up stays given up until [`Bounded::set_history`] is called again (a new
//! size, or a new session).
//!
//! Reading the terminal goes through `Deref`; everything that may allocate goes through
//! [`Bounded`]'s own methods.

use std::ops::Deref;

use sumi_term::screen::{CellRange, Terminal};

use crate::heap;

/// The most bytes parsed before the heap is read again. One chunk can allocate a lot: 4096
/// newlines (or `CSI n S`) regrow a whole emptied history at once, about 7 MiB of rows at
/// 1920×1200 at the default budget. The bound holds all the same because those rows are what the budget counts
/// (`history_lines`), and the estimate leaves about 1 MiB of it over; what can pass the limit
/// until the hold after the chunk is what the cells already live cost beyond the estimate's
/// 24 bytes, which is bounded by the screens (two marks a cell at most, patch 12): measured
/// +1.6 MiB at 1920×1200 with both screens marked (`floods.rs`), inside the `GROWTH_BYTES`
/// the start-time check reserves. Anything else a chunk adds per byte (a marked cell is
/// about 100 bytes for 3 bytes of output) is a little over 100 KiB.
pub const FEED_CHUNK: usize = 4096;

/// The most output a synchronised update (DEC 2026) may hold back before it is ended early.
/// `vte` keeps up to 2 MiB of an update unparsed and parses it in one go at its end, past
/// any hold; ending it at 16 KiB (at most a chunk more) keeps one parse to about 0.7 MiB even
/// with a mark on every cell. The screen just shows the update sooner, in pieces.
pub const SYNC_HOLD: usize = 16 << 10;

/// A terminal whose memory stays within a budget (see the module docs).
pub struct Bounded {
    term: Terminal,
    /// The live heap when the terminal was made (or the budget last set).
    base: usize,
    budget: usize,
    /// History was given up since the last [`Bounded::set_history`]: the lines left, until
    /// [`Bounded::take_trimmed`] reports it.
    trimmed: Option<usize>,
    /// Whether a trim was reported since the last [`Bounded::set_history`].
    reported: bool,
    /// Avoid asking the parser for damage on idle frame callbacks.
    /// The parser always counts the current cursor cell as damaged.
    changed: bool,
    age: u64,
}

impl Deref for Bounded {
    type Target = Terminal;

    fn deref(&self) -> &Terminal {
        &self.term
    }
}

impl Bounded {
    /// `term`, held from now on to the heap live now plus `budget` bytes.
    pub fn new(term: Terminal, budget: usize) -> Bounded {
        Bounded {
            term,
            base: heap::live(),
            budget,
            trimmed: None,
            reported: false,
            changed: true,
            age: 0,
        }
    }

    /// It is another number after all that may have changed the text. [`Bounded::changes`] names
    /// only what is to be drawn: nothing while a synchronised update is in progress, and nothing
    /// out of view. A client that must know whether a text is still the same asks this.
    pub fn age(&self) -> u64 {
        self.age
    }

    /// The heap bytes the process may hold before history is given up.
    pub fn limit(&self) -> usize {
        self.base.saturating_add(self.budget)
    }

    pub fn budget(&self) -> usize {
        self.budget
    }

    /// A new budget (the start-time check found the old one does not fit).
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.hold();
    }

    /// Parses what a program printed, reading the heap after each [`FEED_CHUNK`]. A
    /// synchronised update that holds back more than [`SYNC_HOLD`] is ended first.
    pub fn feed(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(FEED_CHUNK) {
            self.changed = true;
            self.age += 1;
            self.term.feed(chunk);
            if self.term.sync_bytes() > SYNC_HOLD {
                self.term.stop_sync();
            }
            self.hold();
        }
    }

    /// Gives up history while the heap is above the limit.
    pub fn hold(&mut self) {
        let limit = self.limit();
        while heap::live() > limit {
            let lines = self.term.history();
            if lines == 0 {
                // Nothing left to give: what is over is the screens' own cells, which the
                // caps' slack holds.
                break;
            }
            // `alacritty_terminal` frees the lines dropped at once (SUMI.md, patch 12).
            let keep = lines - (lines / 8).max(1);
            self.term.set_history(keep);
            self.age += 1;
            self.trimmed = Some(keep);
        }
    }

    /// Keeps at most `lines` lines of history from now on (see [`Terminal::set_history`]);
    /// history given up before may come back.
    pub fn set_history(&mut self, lines: usize) {
        self.term.set_history(lines);
        self.age += 1;
        self.trimmed = None;
        self.reported = false;
        self.hold();
    }

    /// The lines left, the first time history was given up since the last
    /// [`Bounded::set_history`] (for one log line); `None` after that.
    pub fn take_trimmed(&mut self) -> Option<usize> {
        if self.reported {
            return None;
        }
        let lines = self.trimmed?;
        self.reported = true;
        Some(lines)
    }

    /// Resizes to `cols` × `rows`, after which the history holds `lines` at most. The history
    /// shrinks first to half of that: a resize reflows the lines into new rows while the old
    /// ones still exist (a narrower screen splits each line in two), which takes as much
    /// again for a moment, and the heap keeps what it once held.
    pub fn resize(&mut self, cols: usize, rows: usize, lines: usize) {
        self.set_history(lines / 2);
        self.changed = true;
        self.term.resize(cols, rows);
        self.set_history(lines);
    }

    pub fn reset(&mut self) {
        self.changed = true;
        self.age += 1;
        self.term.reset();
        self.hold();
    }

    /// Query the terminal only after mutation or when a held update
    /// expires. This lets a client wait for output between presentations.
    pub fn changes(&mut self) -> Vec<CellRange> {
        if self.changed
            || self
                .sync_deadline()
                .is_some_and(|at| at <= std::time::Instant::now())
        {
            self.damage()
        } else {
            Vec::new()
        }
    }

    /// The cells changed (see [`Terminal::damage`]); held after it, since it ends a
    /// synchronised update whose time ran out, which parses what that update held back.
    pub fn damage(&mut self) -> Vec<CellRange> {
        self.changed = false;
        let held = self.term.modes().sync_update;
        let damage = self.term.damage();
        // Its time ran out, so what it held back is parsed.
        self.age += u64::from(held != self.term.modes().sync_update);
        self.hold();
        damage
    }

    pub fn take_replies(&mut self) -> Vec<u8> {
        self.term.take_replies()
    }

    pub fn set_cell_size(&mut self, cell: (u32, u32)) {
        self.term.set_cell_size(cell);
    }

    pub fn scroll_display(&mut self, lines: i32) {
        self.changed = true;
        self.term.scroll_display(lines);
    }

    pub fn reset_display_offset(&mut self) {
        self.changed = true;
        self.term.reset_display_offset();
    }

    /// See [`Terminal::select`]. It changes no cell.
    pub fn select(&mut self, row: usize, col: usize) {
        self.term.select(row, col);
    }

    pub fn select_to(&mut self, row: usize, col: usize) {
        self.term.select_to(row, col);
    }
}
