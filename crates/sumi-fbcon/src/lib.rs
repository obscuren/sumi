//! Framebuffer text console: blends the build-time font atlas onto a 32 bpp surface.
#![no_std]

#[cfg(test)]
extern crate std;

pub mod splash;
use core::fmt;
use sumi_font::{CELL_H, CELL_W, glyph};
use sumi_style::Rgb;

/// Channel positions within a 32 bpp pixel (8 bits per channel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    fn encode(&self, c: Rgb) -> u32 {
        (c.0 as u32) << self.red_shift
            | (c.1 as u32) << self.green_shift
            | (c.2 as u32) << self.blue_shift
    }
}

/// A 32 bpp pixel surface. `stride` is in pixels; only the first `width` pixels of each
/// stride row belong to the image.
pub struct Surface<'a> {
    pub pixels: &'a mut [u32],
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: PixelFormat,
}

/// Scrolling text console drawn into a margin-inset area of a [`Surface`]: `margin_x` pixels in
/// from the left and right edges, `margin_y` from the top and bottom.
pub struct TextConsole<'a> {
    surface: Surface<'a>,
    cols: usize,
    rows: usize,
    col: usize,
    row: usize,
    fg: Rgb,
    bg: Rgb,
    margin_x: usize,
    margin_y: usize,
    /// Glyphs drawn since the console was made (wrapping).
    drawn: usize,
}

impl<'a> TextConsole<'a> {
    /// Creates a console and clears the text area to `bg`.
    pub fn new(surface: Surface<'a>, margin_x: usize, margin_y: usize, fg: Rgb, bg: Rgb) -> Self {
        let inner_w = surface.width.saturating_sub(2 * margin_x);
        let inner_h = surface.height.saturating_sub(2 * margin_y);
        let c = TextConsole {
            cols: inner_w / CELL_W,
            rows: inner_h / CELL_H,
            surface,
            col: 0,
            row: 0,
            fg,
            bg,
            margin_x,
            margin_y,
            drawn: 0,
        };
        if c.cols > 0 && c.rows > 0 {
            let (x0, w) = (c.margin_x, c.cols * CELL_W);
            let bg = c.surface.format.encode(bg);
            for y in c.margin_y..c.margin_y + c.rows * CELL_H {
                let s = y * c.surface.stride + x0;
                c.surface.pixels[s..s + w].fill(bg);
            }
        }
        c
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn set_fg(&mut self, fg: Rgb) {
        self.fg = fg;
    }

    /// The number of glyphs drawn since the console was made (wrapping): one per printable
    /// character written, none for control characters.
    pub fn cells_drawn(&self) -> usize {
        self.drawn
    }

    /// Repairs a cursor that a cut-off write may have left out of range, then moves to the
    /// start of a new line unless the cursor is already at the start of one. For a writer that
    /// takes over a console in an unknown state (the kernel's panic path): every write after
    /// it stays within the surface.
    pub fn start_fresh_line(&mut self) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        self.row = self.row.min(self.rows - 1);
        self.col = self.col.min(self.cols);
        if self.col != 0 {
            self.newline();
        }
    }

    /// The cursor: the column and row the next character is drawn at (the column may equal
    /// [`cols`](TextConsole::cols): the next character wraps first).
    pub fn cursor(&self) -> (usize, usize) {
        (self.col, self.row)
    }

    /// Moves the cursor to `col`, `row`, clamped to the console (a column past the last means
    /// "at the end of the row"), so text can be drawn over a line again (the panic page's
    /// countdown). Does nothing on a console with no cells.
    pub fn set_cursor(&mut self, col: usize, row: usize) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        self.col = col.min(self.cols);
        self.row = row.min(self.rows - 1);
    }

    pub fn write_str(&mut self, s: &str) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        for ch in s.chars() {
            match ch {
                '\n' => self.newline(),
                '\t' => {
                    let target = (self.col / 8 + 1) * 8;
                    // Tabs only move the cursor; wrap if they run off the line.
                    if target >= self.cols {
                        self.newline();
                    } else {
                        self.col = target;
                    }
                }
                c if c.is_control() => {}
                c => {
                    if self.col >= self.cols {
                        self.newline();
                    }
                    self.draw(c);
                    self.col += 1;
                }
            }
        }
    }

    fn newline(&mut self) {
        self.col = 0;
        self.row += 1;
        if self.row >= self.rows {
            self.row = self.rows - 1;
            self.scroll();
        }
    }

    fn draw(&mut self, c: char) {
        let g = glyph(c);
        let x0 = self.margin_x + self.col * CELL_W;
        let y0 = self.margin_y + self.row * CELL_H;
        let fmt = self.surface.format;
        for gy in 0..CELL_H {
            let base = (y0 + gy) * self.surface.stride + x0;
            for gx in 0..CELL_W {
                let a = g[gy * CELL_W + gx] as u32;
                let mix = |f: u8, b: u8| ((f as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8;
                let px = Rgb(
                    mix(self.fg.0, self.bg.0),
                    mix(self.fg.1, self.bg.1),
                    mix(self.fg.2, self.bg.2),
                );
                self.surface.pixels[base + gx] = fmt.encode(px);
            }
        }
        self.drawn = self.drawn.wrapping_add(1);
    }

    fn scroll(&mut self) {
        let (x0, w) = (self.margin_x, self.cols * CELL_W);
        let stride = self.surface.stride;
        let top = self.margin_y;
        let bottom = self.margin_y + self.rows * CELL_H;
        for y in top..bottom - CELL_H {
            let src = (y + CELL_H) * stride + x0;
            self.surface
                .pixels
                .copy_within(src..src + w, y * stride + x0);
        }
        let bg = self.surface.format.encode(self.bg);
        for y in bottom - CELL_H..bottom {
            let s = y * stride + x0;
            self.surface.pixels[s..s + w].fill(bg);
        }
    }
}

impl fmt::Write for TextConsole<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        TextConsole::write_str(self, s);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    const FMT: PixelFormat = PixelFormat {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    const FG: Rgb = Rgb(0xE0, 0xD0, 0xC0);
    const BG: Rgb = Rgb(0x10, 0x20, 0x30);
    // Different on each axis, so a mix-up of the two shows.
    const MARGIN_X: usize = 5;
    const MARGIN_Y: usize = 3;
    const SENTINEL: u32 = 0xDEAD_BEEF;

    fn bg_px() -> u32 {
        FMT.encode(BG)
    }

    /// 6 cols x 3 rows of text plus margins.
    fn dims() -> (usize, usize) {
        (6 * CELL_W + 2 * MARGIN_X, 3 * CELL_H + 2 * MARGIN_Y)
    }

    fn buf(stride: usize) -> Vec<u32> {
        vec![SENTINEL; stride * dims().1]
    }

    fn console(pixels: &mut [u32], stride: usize, fmt: PixelFormat) -> TextConsole<'_> {
        let (width, height) = dims();
        TextConsole::new(
            Surface {
                pixels,
                width,
                height,
                stride,
                format: fmt,
            },
            MARGIN_X,
            MARGIN_Y,
            FG,
            BG,
        )
    }

    fn cell(p: &[u32], stride: usize, col: usize, row: usize) -> Vec<u32> {
        let mut v = Vec::new();
        for y in 0..CELL_H {
            let s = (MARGIN_Y + row * CELL_H + y) * stride + MARGIN_X + col * CELL_W;
            v.extend_from_slice(&p[s..s + CELL_W]);
        }
        v
    }

    #[test]
    fn new_clears_to_bg() {
        let (w, _) = dims();
        let mut p = buf(w);
        let c = console(&mut p, w, FMT);
        assert_eq!((c.cols(), c.rows()), (6, 3));
        for r in 0..3 {
            for col in 0..6 {
                assert!(cell(&p, w, col, r).iter().all(|&x| x == bg_px()));
            }
        }
        assert_eq!(p[0], SENTINEL, "margin untouched");
        // The text area starts exactly at (MARGIN_X, MARGIN_Y) and ends as far from the far edges.
        let at = |x: usize, y: usize| p[y * w + x];
        assert_eq!(at(MARGIN_X, MARGIN_Y), bg_px());
        assert_eq!(at(MARGIN_X - 1, MARGIN_Y), SENTINEL, "left margin");
        assert_eq!(at(MARGIN_X, MARGIN_Y - 1), SENTINEL, "top margin");
        let (right, bottom) = (MARGIN_X + 6 * CELL_W, MARGIN_Y + 3 * CELL_H);
        assert_eq!(at(right - 1, bottom - 1), bg_px());
        assert_eq!(at(right, bottom - 1), SENTINEL, "right margin");
        assert_eq!(at(right - 1, bottom), SENTINEL, "bottom margin");
    }

    #[test]
    fn draws_glyph_in_first_cell() {
        let (w, _) = dims();
        let mut p = buf(w);
        console(&mut p, w, FMT);
        let cleared = p.clone();
        let mut c = console(&mut p, w, FMT);
        c.write_str("A");
        assert!(cell(&p, w, 0, 0).iter().any(|&x| x != bg_px()));
        for (i, (a, b)) in p.iter().zip(cleared.iter()).enumerate() {
            let (x, y) = (i % w, i / w);
            let inside = (MARGIN_X..MARGIN_X + CELL_W).contains(&x)
                && (MARGIN_Y..MARGIN_Y + CELL_H).contains(&y);
            if !inside {
                assert_eq!(a, b, "pixel ({x},{y}) outside cell (0,0) changed");
            }
        }
    }

    #[test]
    fn newline_moves_to_next_row() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        c.write_str("A\nA");
        assert_eq!(cell(&p, w, 0, 0), cell(&p, w, 0, 1));
        assert!(cell(&p, w, 1, 0).iter().all(|&x| x == bg_px()));
        assert!(cell(&p, w, 1, 1).iter().all(|&x| x == bg_px()));
    }

    #[test]
    fn wraps_at_cols() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        c.write_str("AAAAAAB");
        assert_ne!(cell(&p, w, 5, 0), cell(&p, w, 0, 1));
        assert_ne!(cell(&p, w, 0, 1), cell(&p, w, 0, 0), "B on row 1");
        assert!(cell(&p, w, 1, 1).iter().all(|&x| x == bg_px()));
    }

    #[test]
    fn scrolls_when_full() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        c.write_str("0\n1\n2\n3");
        // Reference renders of single digits.
        let mut r = buf(w);
        let mut rc = console(&mut r, w, FMT);
        rc.write_str("1\n2\n3");

        for row in 0..3 {
            assert_eq!(cell(&p, w, 0, row), cell(&r, w, 0, row), "row {row}");
        }
        for row in 0..3 {
            for col in 1..6 {
                assert!(cell(&p, w, col, row).iter().all(|&x| x == bg_px()));
            }
        }
        // Newline on the last row scrolls and clears the new last row.
        let mut c = console(&mut p, w, FMT);
        c.write_str("0\n1\n2\n");
        assert!(cell(&p, w, 0, 2).iter().all(|&x| x == bg_px()));
        assert_ne!(cell(&p, w, 0, 1), cell(&p, w, 0, 2));
    }

    #[test]
    fn respects_stride() {
        let (w, h) = dims();
        let stride = w + 37;
        let mut p: Vec<u32> = (0..stride * h).map(|i| 0xA5A5_0000 | i as u32).collect();
        let mut c = console(&mut p, stride, FMT);
        let (cols, rows) = (c.cols(), c.rows());
        c.write_str("0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n0\n1\n2\n3");
        // The snapshot is taken from a console freshly built over the same pattern, so the
        // (cleared) text area is the only region allowed to differ.
        let mut expect: Vec<u32> = (0..stride * h).map(|i| 0xA5A5_0000 | i as u32).collect();
        let _ = console(&mut expect, stride, FMT);
        let text_x = MARGIN_X..MARGIN_X + cols * CELL_W;
        let text_y = MARGIN_Y..MARGIN_Y + rows * CELL_H;
        for y in 0..h {
            for x in 0..stride {
                if text_x.contains(&x) && text_y.contains(&y) {
                    continue;
                }
                let i = y * stride + x;
                assert_eq!(p[i], expect[i], "pixel ({x},{y}) outside text area changed");
            }
        }
    }

    #[test]
    fn respects_pixel_format() {
        let bgr = PixelFormat {
            red_shift: 0,
            green_shift: 8,
            blue_shift: 16,
        };
        assert_eq!(bgr.encode(Rgb(0xFF, 0, 0)), 0x0000_00FF);
        let (w, _) = dims();
        let mut p = buf(w);
        console(&mut p, w, bgr);
        assert_eq!(cell(&p, w, 0, 0)[0], bgr.encode(BG));
        assert_eq!(bgr.encode(BG), 0x0030_2010);
    }

    #[test]
    fn tab_aligns_to_8() {
        let w = 20 * CELL_W + 2 * MARGIN_X;
        let h = CELL_H + 2 * MARGIN_Y;
        let mut p = vec![SENTINEL; w * h];
        let mut c = TextConsole::new(
            Surface {
                pixels: &mut p,
                width: w,
                height: h,
                stride: w,
                format: FMT,
            },
            MARGIN_X,
            MARGIN_Y,
            FG,
            BG,
        );
        c.write_str("A\tB");
        let col_cell = |col: usize| {
            let mut v = Vec::new();
            for y in 0..CELL_H {
                let s = (MARGIN_Y + y) * w + MARGIN_X + col * CELL_W;
                v.extend_from_slice(&p[s..s + CELL_W]);
            }
            v
        };
        assert!(col_cell(1).iter().all(|&x| x == bg_px()));
        assert!(col_cell(7).iter().all(|&x| x == bg_px()));
        assert!(col_cell(8).iter().any(|&x| x != bg_px()));
    }

    #[test]
    fn control_chars_ignored() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        c.write_str("\rA");
        assert!(cell(&p, w, 0, 0).iter().any(|&x| x != bg_px()));
        assert!(cell(&p, w, 1, 0).iter().all(|&x| x == bg_px()));
    }

    #[test]
    fn counts_cells_drawn() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        assert_eq!(c.cells_drawn(), 0);
        // Newlines, tabs and other control characters draw nothing; wrapping and scrolling
        // do not change the count.
        c.write_str("AB\n\tC\rDEFGHIJ\n\n\nK");
        assert_eq!(c.cells_drawn(), 11);
    }

    #[test]
    fn fresh_line_repairs_a_half_updated_cursor() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        // A write cut off between `row += 1` and the scroll that clamps it: the row is one past
        // the last.
        c.row = c.rows;
        c.col = 3;
        c.start_fresh_line();
        assert_eq!((c.col, c.row), (0, c.rows - 1));
        c.write_str("A");
        assert_eq!(c.cells_drawn(), 1);
        assert!(
            cell(&p, w, 0, 2).iter().any(|&x| x != bg_px()),
            "drawn on the last row"
        );
        // Any out-of-range cursor ends up in range.
        let mut c = console(&mut p, w, FMT);
        (c.col, c.row) = (usize::MAX, usize::MAX);
        c.start_fresh_line();
        assert_eq!((c.col, c.row), (0, c.rows - 1));
    }

    #[test]
    fn fresh_line_starts_a_new_line_only_mid_line() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        c.start_fresh_line();
        assert_eq!((c.col, c.row), (0, 0), "already at the start of a line");
        c.write_str("AB");
        c.start_fresh_line();
        assert_eq!((c.col, c.row), (0, 1));
        // A line filled to the last column is mid-line too.
        c.write_str("AAAAAA");
        assert_eq!(c.col, c.cols);
        c.start_fresh_line();
        assert_eq!((c.col, c.row), (0, 2));
    }

    #[test]
    fn degenerate_surface_is_noop() {
        let mut p = vec![SENTINEL; 10 * 10];
        let mut c = TextConsole::new(
            Surface {
                pixels: &mut p,
                width: 10,
                height: 10,
                stride: 10,
                format: FMT,
            },
            16,
            16,
            FG,
            BG,
        );
        assert_eq!((c.cols(), c.rows()), (0, 0));
        c.write_str("hello\nworld\t!");
        c.start_fresh_line();
        assert_eq!(c.cells_drawn(), 0);
        c.set_cursor(3, 3);
        assert_eq!(c.cursor(), (0, 0));
        assert!(p.iter().all(|&x| x == SENTINEL));
    }

    #[test]
    fn cursor_moves_back_to_redraw_a_line() {
        let (w, _) = dims();
        let mut p = buf(w);
        let mut c = console(&mut p, w, FMT);
        c.write_str("AB\nCD");
        assert_eq!(c.cursor(), (2, 1));
        // Back to the first line's start: the next text replaces it in place.
        c.set_cursor(0, 0);
        c.write_str("CD");
        assert_eq!(c.cursor(), (2, 0));
        // Out of range: clamped to just past the last cell of the last row (the next write
        // wraps first).
        c.set_cursor(99, 99);
        assert_eq!(c.cursor(), (6, 2));
        // `c` is done with: the pixels can be read.
        assert_eq!(cell(&p, w, 0, 0), cell(&p, w, 0, 1));
        assert_eq!(cell(&p, w, 1, 0), cell(&p, w, 1, 1));
    }
}
