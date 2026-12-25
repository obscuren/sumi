//! The selection. It stays with its lines when they move, also in the history.
//!
//! It is only a place: it does not end when a program writes over it. So the caller keeps
//! the text that was selected and compares it with [`Terminal::selected_text`].

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};

use super::{Flags, Terminal};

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
        let (first, last) = self.selected_cells()?;
        let mut text = String::new();
        for line in first.line.0..=last.line.0 {
            let row = &self.term.grid()[Line(line)];
            let from = if line == first.line.0 {
                first.column
            } else {
                Column(0)
            };
            let to = if line == last.line.0 {
                last.column
            } else {
                self.term.last_column()
            };
            for cell in &row[from..to + 1] {
                if cell.flags.contains(Flags::HIDDEN) {
                    text.push(' ');
                } else if !cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    text.push(cell.c);
                    text.extend(cell.zerowidth().into_iter().flatten());
                }
                if text.len() > max {
                    return None;
                }
            }
            if line < last.line.0 && !row[to].flags.contains(Flags::WRAPLINE) {
                text.truncate(text.trim_end_matches(' ').len());
                text.push('\n');
            }
        }
        Some(text)
    }
}
