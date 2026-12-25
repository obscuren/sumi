//! The selection. It stays with its lines when they move, also in the history.
//!
//! It is only a place: it does not end when a program writes over it. So the caller keeps
//! the text that was selected and compares it with [`Terminal::selected_text`].

use std::hash::Hasher;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};

use super::{Flags, Terminal};

/// See [`Terminal::selected_in_view`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InView {
    pub text: String,
    /// The selection begins above the view.
    pub above: bool,
    /// How many bytes all of the text has, also what is out of view.
    pub total: usize,
}

impl Terminal {
    /// The place in the grid of a cell of the view.
    fn place(&self, row: usize, col: usize) -> Point {
        let line = Line(row as i32 - self.display_offset() as i32);
        Point::new(line, Column(col)).grid_clamp(&self.term, Boundary::Grid)
    }

    /// Selects the cell at `row`, `col` of what is on the screen.
    pub fn select(&mut self, row: usize, col: usize) {
        let mut selection = Selection::new(SelectionType::Simple, self.place(row, col), Side::Left);
        selection.include_all();
        self.term.selection = Some(selection);
    }

    /// Selects everything from the cell of [`Terminal::select`] to this one.
    pub fn select_to(&mut self, row: usize, col: usize) {
        let to = self.place(row, col);
        if let Some(selection) = &mut self.term.selection {
            selection.update(to, Side::Left);
            selection.include_all();
        }
    }

    fn ends(&self) -> Option<(Point, Point)> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        Some((range.start, range.end))
    }

    /// Whether the selection goes from one cell to another.
    pub fn selects_more(&self) -> bool {
        self.ends().is_some_and(|(first, last)| first != last)
    }

    /// The first and the last selected cell, the second half of a wide character included.
    fn selected_cells(&self) -> Option<(Point, Point)> {
        let (first, mut last) = self.ends()?;
        if last.column < self.term.last_column()
            && self.term.grid()[last].flags.contains(Flags::WIDE_CHAR)
        {
            last.column += 1;
        }
        Some((first, last))
    }

    /// The selected cells that are in view, the first and the last, counted row by row.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (first, last) = self.selected_cells()?;
        let index = |p: Point| {
            let row = p.line.0 as isize + self.display_offset() as isize;
            row * self.cols() as isize + p.column.0 as isize
        };
        let first = index(first).max(0);
        let last = index(last).min((self.rows() * self.cols()) as isize - 1);
        (first <= last).then_some((first as usize, last as usize))
    }

    /// The selected text, in lines as they were printed. Hidden characters are spaces and
    /// their combining marks are left out. `None` if it has more than `max` bytes.
    pub fn selected_text(&self, max: usize) -> Option<String> {
        let ends = self.selected_cells()?;
        let mut text = String::new();
        self.letters(ends, false, |_, c| {
            text.push(c);
            text.len() <= max
        })
        .then_some(text)
    }

    /// The selected text as it is drawn, of the rows that are in view, and of that at most the
    /// first `max` bytes. `None` if nothing selected is in view. Letters in the colour of their
    /// background are spaces too, and marks are left out, as the renderer never draws them.
    /// `hasher` gets all of the text, also what is out of view.
    pub fn selected_in_view(&self, max: usize, hasher: &mut impl Hasher) -> Option<InView> {
        self.selection()?;
        let ends = self.selected_cells()?;
        let top = Line(-(self.display_offset() as i32));
        let mut part = InView {
            text: String::new(),
            above: ends.0.line < top,
            total: 0,
        };
        let mut fits = true;
        self.letters(ends, true, |line, c| {
            hasher.write_u32(c.into());
            part.total += c.len_utf8();
            if (top..top + self.rows()).contains(&line) {
                fits &= part.text.len() + c.len_utf8() <= max;
                if fits {
                    part.text.push(c)
                }
            }
            true
        });
        Some(part)
    }

    /// Gives `take` each letter of the text from one cell to another, with the line that it is in,
    /// until it returns `false`. Returns whether it took all. With `drawn` it gives only what can
    /// be seen.
    fn letters(
        &self,
        ends: (Point, Point),
        drawn: bool,
        mut take: impl FnMut(Line, char) -> bool,
    ) -> bool {
        let (first, last) = ends;
        // How many wait in each line. Those at the end of a printed line are no part of it.
        let mut spaces: Vec<(Line, usize)> = Vec::new();
        let mut give = |spaces: &mut Vec<(Line, usize)>, last: Option<(Line, char)>| {
            let mut waiting = spaces.drain(..);
            waiting.all(|(line, n)| (0..n).all(|_| take(line, ' ')))
                && last.is_none_or(|(line, c)| take(line, c))
        };
        for line in (first.line.0..=last.line.0).map(Line) {
            let row = &self.term.grid()[line];
            let from = if line == first.line {
                first.column
            } else {
                Column(0)
            };
            let to = if line == last.line {
                last.column
            } else {
                self.term.last_column()
            };
            let wait = |spaces: &mut Vec<(Line, usize)>| match spaces.last_mut() {
                Some((at, n)) if *at == line => *n += 1,
                _ => spaces.push((line, 1)),
            };
            for cell in &row[from..to + 1] {
                let unseen = || {
                    let view = self.as_drawn(cell);
                    view.fg == view.bg
                };
                if cell.flags.contains(Flags::HIDDEN) || drawn && unseen() {
                    wait(&mut spaces);
                    continue;
                }
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let marks = cell.zerowidth().filter(|_| !drawn).into_iter().flatten();
                for c in std::iter::once(&cell.c).chain(marks) {
                    if *c == ' ' {
                        wait(&mut spaces)
                    } else if !give(&mut spaces, Some((line, *c))) {
                        return false;
                    }
                }
            }
            if line < last.line && !row[to].flags.contains(Flags::WRAPLINE) {
                spaces.clear();
                if !give(&mut spaces, Some((line, '\n'))) {
                    return false;
                }
            }
        }
        give(&mut spaces, None)
    }
}
