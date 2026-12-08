//! The cell renderer: draws terminal cells into a 32 bpp pixel buffer with `sumi-glyphs`
//! (spec §10.3). It draws only the cell ranges it is given (the terminal's damage, plus the
//! cursor's cell when it blinks) and returns their pixel rectangles, so the caller can tell
//! the display manager what changed.
//!
//! Wide characters take two cells; a range that cuts one in half is widened to hold it.
//! Not `Send` through the `Terminal` it draws; see [`crate::screen`] on threads.

use sumi_blit::{Format, Rect};
use sumi_glyphs::{GlyphCache, fill};

use crate::screen::{CellRange, CursorShape, Flags, Terminal};
use crate::theme;

/// Thickness of the underline and beam cursors, and of the box cursor's outline.
const BAR_PX: u32 = 2;

/// Draws a [`Terminal`]'s cells.
pub struct Renderer {
    format: Format,
    cell: (u32, u32),
    /// Where the screen's top left cell is in the buffer, in pixels (the console's padding,
    /// `TERM_PADDING_PX`).
    pub origin: (u32, u32),
}

impl Renderer {
    /// A renderer for pixels in `format` and cells of `cell` pixels (from
    /// [`GlyphCache::cell_size`]), with the screen at the buffer's top left.
    pub fn new(format: Format, cell: (u32, u32)) -> Renderer {
        Renderer {
            format,
            cell,
            origin: (0, 0),
        }
    }

    /// The pixel rectangle of `range` (whole cells).
    pub fn rect(&self, range: CellRange) -> Rect {
        Rect {
            x: self.origin.0 + range.left as u32 * self.cell.0,
            y: self.origin.1 + range.row as u32 * self.cell.1,
            w: (range.right + 1 - range.left) as u32 * self.cell.0,
            h: self.cell.1,
        }
    }

    /// Draws the cells of `ranges` into `dst` (rows of `stride` pixels) with `glyphs` (made
    /// for the same format and cell size), the cursor inverted if `cursor_on`. Returns the
    /// pixel rectangle of each range drawn, in order; ranges outside the screen are skipped.
    pub fn draw(
        &mut self,
        glyphs: &mut GlyphCache,
        term: &Terminal,
        ranges: &[CellRange],
        dst: &mut [u32],
        stride: usize,
        cursor_on: bool,
    ) -> Vec<Rect> {
        let cursor = if cursor_on { term.cursor() } else { None };
        let mut rects = Vec::with_capacity(ranges.len());
        for &range in ranges {
            let (cols, rows) = (term.cols(), term.rows());
            if range.row >= rows || range.left >= cols || range.left > range.right {
                continue;
            }
            let mut range = CellRange {
                right: range.right.min(cols - 1),
                ..range
            };
            // Whole wide characters: start at the first cell, end after the second.
            if range.left > 0
                && term
                    .cell(range.row, range.left)
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER)
            {
                range.left -= 1;
            }
            if range.right + 1 < cols
                && term
                    .cell(range.row, range.right)
                    .flags
                    .contains(Flags::WIDE_CHAR)
            {
                range.right += 1;
            }
            for col in range.left..=range.right {
                let at_cursor = cursor.filter(|&(r, c, _)| r == range.row && c == col);
                self.draw_cell(
                    glyphs,
                    term,
                    range.row,
                    col,
                    at_cursor.map(|c| c.2),
                    dst,
                    stride,
                );
            }
            rects.push(self.rect(range));
        }
        rects
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cell(
        &self,
        glyphs: &mut GlyphCache,
        term: &Terminal,
        row: usize,
        col: usize,
        cursor: Option<CursorShape>,
        dst: &mut [u32],
        stride: usize,
    ) {
        let cell = term.cell(row, col);
        // The second half of a wide character is drawn with the first.
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            let first_is_wide = col > 0 && term.cell(row, col - 1).flags.contains(Flags::WIDE_CHAR);
            let cursor_here = cursor.is_some();
            if first_is_wide && !cursor_here {
                return;
            }
        }
        let cells: u8 = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        let (mut fg, mut bg) = (
            theme::pixel(cell.fg, self.format),
            theme::pixel(cell.bg, self.format),
        );
        let block = matches!(cursor, Some(CursorShape::Block));
        if block {
            std::mem::swap(&mut fg, &mut bg);
        }
        let x = self.origin.0 + col as u32 * self.cell.0;
        let y = self.origin.1 + row as u32 * self.cell.1;
        glyphs.draw(cell.c, fg, bg, dst, stride, x, y, cells);
        let width = self.cell.0 * u32::from(cells);
        let (px, py) = (i64::from(x), i64::from(y));
        if cell.flags.intersects(Flags::ALL_UNDERLINES) {
            fill(
                dst,
                stride,
                px,
                py + i64::from(self.cell.1) - 2,
                width,
                1,
                fg,
            );
        }
        if cell.flags.contains(Flags::STRIKEOUT) {
            fill(
                dst,
                stride,
                px,
                py + i64::from(self.cell.1) / 2,
                width,
                1,
                fg,
            );
        }
        let ink = theme::pixel(sumi_style::TERM_CURSOR, self.format);
        match cursor {
            Some(CursorShape::Underline) => fill(
                dst,
                stride,
                px,
                py + i64::from(self.cell.1.saturating_sub(BAR_PX)),
                width,
                BAR_PX,
                ink,
            ),
            Some(CursorShape::Beam) => fill(dst, stride, px, py, BAR_PX, self.cell.1, ink),
            Some(CursorShape::HollowBlock) => {
                let (w, h) = (width, self.cell.1);
                fill(dst, stride, px, py, w, 1, ink);
                fill(dst, stride, px, py + i64::from(h) - 1, w, 1, ink);
                fill(dst, stride, px, py, 1, h, ink);
                fill(dst, stride, px + i64::from(w) - 1, py, 1, h, ink);
            }
            _ => {}
        }
    }
}
