//! A console's terminal held to its memory budget **by measurement** (the final fix wave; the
//! final review's Important 1): [`Bounded`] wraps [`Terminal`], and after every
//! [`FEED_CHUNK`] bytes it parses it reads the process's live heap ([`crate::heap`]). While
//! that is above the limit (the heap when the terminal was made, plus the budget: the
//! `scrollback` setting), it gives up history, an eighth at a time, until it is under or there
//! is none left. So no output pattern pushes a console past its cap, whatever a cell costs:
//! marks, a wide character, or anything a later `alacritty_terminal` stores per cell. The
//! line count [`crate::screen::history_lines`] gives is only where the history starts.
//!
//! A history given up stays given up until [`Bounded::set_history`] is called again (a new
//! size, or a new session).
//!
//! Reading the terminal goes through `Deref`; everything that may allocate goes through
//! [`Bounded`]'s own methods.

use std::ops::Deref;

use sumi_term::screen::{CellRange, Terminal};

use crate::heap;

/// The most bytes parsed before the heap is read again: what one chunk can allocate is far
/// below the slack the caps leave (a mark per cell is about 100 bytes a cell).
pub const FEED_CHUNK: usize = 4096;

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
        }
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

    /// Parses what a program printed, reading the heap after each [`FEED_CHUNK`].
    pub fn feed(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(FEED_CHUNK) {
            self.term.feed(chunk);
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
            self.trimmed = Some(keep);
        }
    }

    /// Keeps at most `lines` lines of history from now on (see [`Terminal::set_history`]);
    /// history given up before may come back.
    pub fn set_history(&mut self, lines: usize) {
        self.term.set_history(lines);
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
        self.term.resize(cols, rows);
        self.set_history(lines);
    }

    pub fn reset(&mut self) {
        self.term.reset();
        self.hold();
    }

    pub fn damage(&mut self) -> Vec<CellRange> {
        self.term.damage()
    }

    pub fn take_replies(&mut self) -> Vec<u8> {
        self.term.take_replies()
    }

    pub fn set_cell_size(&mut self, cell: (u32, u32)) {
        self.term.set_cell_size(cell);
    }

    pub fn scroll_display(&mut self, lines: i32) {
        self.term.scroll_display(lines);
    }

    pub fn reset_display_offset(&mut self) {
        self.term.reset_display_offset();
    }
}
