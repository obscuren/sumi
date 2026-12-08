//! A cache of rasterised glyphs, drawn into 32 bpp pixel buffers (plan 7c, spec §10.3).
//!
//! [`GlyphCache::new`] takes a TrueType font, a size in pixels and the framebuffer's pixel
//! format. A glyph is rasterised once ([`fontdue`] coverage, one byte per pixel) and then
//! blended between a foreground and a background colour on every [`draw`](GlyphCache::draw).
//! A character the font lacks draws a replacement box as wide as the cells it was given.
//!
//! Drawing never panics: whatever part of a cell lies outside `dst` is left out.
//!
//! Not `Send`-restricted by itself, but `fontdue` rasterising can use a deep stack: a `std`
//! program's main thread has 64 KiB, so build the cache and draw on a thread with an explicit
//! `stack_size` if that is not enough (ruling H25).

use std::collections::HashMap;

use fontdue::{Font, FontSettings};
use sumi_blit::Format;

/// The most glyphs the cache keeps; when it is full it starts again (a terminal shows a few
/// hundred different characters; a program printing every code point must not grow it
/// without bound).
const MAX_GLYPHS: usize = 4096;

/// A rasterised glyph: its coverage bitmap and where it sits relative to the cell.
struct Glyph {
    /// Left edge of the bitmap, in pixels right of the cell's left edge.
    left: i32,
    /// Top edge of the bitmap, in pixels below the cell's top edge.
    top: i32,
    width: usize,
    height: usize,
    /// `width * height` coverage values, rows top to bottom.
    coverage: Vec<u8>,
}

/// Glyph coverage for one font at one size, blended in one pixel format.
pub struct GlyphCache {
    font: Font,
    px: f32,
    format: Format,
    cell: (u32, u32),
    /// The baseline's distance below the cell's top.
    baseline: i32,
    glyphs: HashMap<char, Option<Glyph>>,
}

impl GlyphCache {
    /// A cache for `font` at `px` pixels, drawing pixels in `format`.
    ///
    /// Panics if `font` is not a usable font; use [`GlyphCache::try_new`] for one that is not
    /// compiled in.
    pub fn new(font: &'static [u8], px: f32, format: Format) -> GlyphCache {
        GlyphCache::try_new(font, px, format).expect("the built-in font parses")
    }

    /// Like [`GlyphCache::new`], with an error (fontdue's message) for a font it cannot read.
    pub fn try_new(
        font: &'static [u8],
        px: f32,
        format: Format,
    ) -> Result<GlyphCache, &'static str> {
        let px = if px.is_finite() {
            px.clamp(4.0, 256.0)
        } else {
            14.0
        };
        let font = Font::from_bytes(
            font,
            FontSettings {
                scale: px,
                ..FontSettings::default()
            },
        )?;
        let advance = font.metrics('M', px).advance_width;
        let (ascent, height) = font
            .horizontal_line_metrics(px)
            .map_or((px, px * 1.25), |m| (m.ascent, m.new_line_size));
        let cell_w = (advance.round() as u32).max(1);
        let cell_h = (height.ceil() as u32).max(1);
        // Spare height (the cell is rounded up) goes above the text, so the glyphs sit low
        // rather than touching the row above.
        let baseline = (ascent.round() as i32).clamp(1, cell_h as i32);
        Ok(GlyphCache {
            font,
            px,
            format,
            cell: (cell_w, cell_h),
            baseline,
            glyphs: HashMap::new(),
        })
    }

    /// The size of one cell in pixels: the advance of `M` (rounded) by the line height
    /// (rounded up).
    pub fn cell_size(&self) -> (u32, u32) {
        self.cell
    }

    /// The pixel format this cache blends in.
    pub fn format(&self) -> Format {
        self.format
    }

    /// Draws `c` in colour `fg` on `bg` (both pixels in this cache's format), filling the
    /// `cells` cells (1 or 2; 0 draws nothing) whose top left is at pixel (`x`, `y`) of `dst`
    /// (rows of `stride` pixels). Parts outside `dst` are skipped.
    #[allow(clippy::too_many_arguments)] // The shape the plan gives; every one is a distinct input.
    pub fn draw(
        &mut self,
        c: char,
        fg: u32,
        bg: u32,
        dst: &mut [u32],
        stride: usize,
        x: u32,
        y: u32,
        cells: u8,
    ) {
        if cells == 0 || stride == 0 {
            return;
        }
        let (cw, ch) = self.cell;
        let width = cw * u32::from(cells);
        fill(dst, stride, x as i64, y as i64, width, ch, bg);
        if c == ' ' || c == '\0' || c.is_control() {
            return;
        }
        if self.glyphs.len() >= MAX_GLYPHS && !self.glyphs.contains_key(&c) {
            self.glyphs.clear();
        }
        let (px, baseline) = (self.px, self.baseline);
        let font = &self.font;
        let glyph = self.glyphs.entry(c).or_insert_with(|| {
            if font.lookup_glyph_index(c) == 0 {
                return None;
            }
            let (m, coverage) = font.rasterize(c, px);
            Some(Glyph {
                left: m.xmin,
                top: baseline - (m.ymin + m.height as i32),
                width: m.width,
                height: m.height,
                coverage,
            })
        });
        match glyph {
            Some(g) => blend_glyph(g, self.format, fg, bg, dst, stride, x, y, width, ch),
            None => draw_box(fg, dst, stride, x, y, width, ch),
        }
    }
}

/// Fills the `w` × `h` pixels at (`x`, `y`) with `pixel`, leaving out what is outside `dst`.
pub fn fill(dst: &mut [u32], stride: usize, x: i64, y: i64, w: u32, h: u32, pixel: u32) {
    if stride == 0 {
        return;
    }
    let rows = dst.len() / stride;
    let x0 = x.max(0);
    let x1 = (x + i64::from(w)).min(stride as i64);
    if x0 >= x1 {
        return;
    }
    for row in y.max(0)..(y + i64::from(h)).min(rows as i64) {
        let start = row as usize * stride;
        dst[start + x0 as usize..start + x1 as usize].fill(pixel);
    }
}

/// The glyph's coverage blended from `bg` to `fg`, clipped to its `width` × `height` cell
/// area at (`x`, `y`) and to `dst`.
#[allow(clippy::too_many_arguments)]
fn blend_glyph(
    g: &Glyph,
    format: Format,
    fg: u32,
    bg: u32,
    dst: &mut [u32],
    stride: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) {
    let rows = dst.len() / stride;
    let channels = [format.red_shift, format.green_shift, format.blue_shift];
    for gy in 0..g.height {
        let py = i64::from(y) + i64::from(g.top) + gy as i64;
        let cy = i64::from(g.top) + gy as i64;
        if cy < 0 || cy >= i64::from(height) || py < 0 || py >= rows as i64 {
            continue;
        }
        for gx in 0..g.width {
            let cx = i64::from(g.left) + gx as i64;
            let px = i64::from(x) + cx;
            if cx < 0 || cx >= i64::from(width) || px < 0 || px >= stride as i64 {
                continue;
            }
            let a = u32::from(g.coverage[gy * g.width + gx]);
            if a == 0 {
                continue;
            }
            let at = py as usize * stride + px as usize;
            dst[at] = if a == 255 {
                fg
            } else {
                mix(&channels, bg, fg, a)
            };
        }
    }
}

/// `bg` moved `a`/255 of the way to `fg`, channel by channel.
fn mix(channels: &[u8; 3], bg: u32, fg: u32, a: u32) -> u32 {
    let mut out = bg;
    for &shift in channels {
        let b = (bg >> shift) & 0xFF;
        let f = (fg >> shift) & 0xFF;
        let v = (b * (255 - a) + f * a + 127) / 255;
        out = (out & !(0xFF << shift)) | (v << shift);
    }
    out
}

/// The replacement box: a one-pixel outline inset by one pixel, so two boxes side by side
/// stay apart and the box shows the width the character takes.
fn draw_box(fg: u32, dst: &mut [u32], stride: usize, x: u32, y: u32, w: u32, h: u32) {
    if w < 4 || h < 6 {
        return;
    }
    let (x, y) = (i64::from(x), i64::from(y));
    let (bx, by, bw, bh) = (x + 1, y + 2, w - 2, h - 4);
    fill(dst, stride, bx, by, bw, 1, fg);
    fill(dst, stride, bx, by + i64::from(bh) - 1, bw, 1, fg);
    fill(dst, stride, bx, by, 1, bh, fg);
    fill(dst, stride, bx + i64::from(bw) - 1, by, 1, bh, fg);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
    const FMT: Format = Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    const FG: u32 = 0xFFFF_FFFF;
    const BG: u32 = 0xFF00_0000;

    fn cache() -> GlyphCache {
        GlyphCache::new(FONT, 14.0, FMT)
    }

    #[test]
    fn cell_size_is_the_advance_and_line_height() {
        let (w, h) = cache().cell_size();
        assert_eq!(w, 8, "0.6 em at 14 px, rounded");
        assert!((17..=20).contains(&h), "{h}");
    }

    #[test]
    fn a_glyph_draws_inside_its_cell_only() {
        let mut gc = cache();
        let (w, h) = gc.cell_size();
        let stride = 3 * w as usize;
        let mut buf = vec![0x1234_5678u32; stride * 3 * h as usize];
        gc.draw('W', FG, BG, &mut buf, stride, w, h, 1);
        let mut lit = 0;
        for (i, &p) in buf.iter().enumerate() {
            let (px, py) = ((i % stride) as u32, (i / stride) as u32);
            let inside = px >= w && px < 2 * w && py >= h && py < 2 * h;
            if inside {
                assert_ne!(p, 0x1234_5678);
                lit += u32::from(p != BG);
            } else {
                assert_eq!(p, 0x1234_5678, "({px}, {py}) changed");
            }
        }
        assert!(lit > 10, "the glyph has pixels");
    }

    #[test]
    fn blending_follows_the_pixel_format() {
        let bgr = Format {
            red_shift: 0,
            green_shift: 8,
            blue_shift: 16,
        };
        assert_eq!(mix(&[16, 8, 0], 0x0000_00FF, 0x00FF_0000, 255), 0x00FF_0000);
        assert_eq!(mix(&[0, 8, 16], 0x00FF_0000, 0, 0), 0x00FF_0000);
        assert_eq!(bgr.pixel(1, 2, 3), 0x0003_0201);
        // Half way from black to white is grey in every channel.
        assert_eq!(mix(&[16, 8, 0], 0, 0xFFFFFF, 128), 0x0080_8080);
    }

    #[test]
    fn a_missing_glyph_draws_a_box_two_cells_wide() {
        let mut gc = cache();
        let (w, h) = gc.cell_size();
        let stride = 2 * w as usize;
        let mut buf = vec![0u32; stride * h as usize];
        gc.draw('\u{1F600}', FG, BG, &mut buf, stride, 0, 0, 2);
        let at = |x: usize, y: usize| buf[y * stride + x];
        let mid = h as usize / 2;
        assert_eq!(at(1, mid), FG, "left side");
        assert_eq!(at(stride - 2, mid), FG, "right side, in the second cell");
        assert_eq!(at(stride / 2, mid), BG, "hollow inside");
        // The same character in one cell is a narrower box.
        let mut one = vec![0u32; w as usize * h as usize];
        gc.draw('\u{1F600}', FG, BG, &mut one, w as usize, 0, 0, 1);
        assert_eq!(one[mid * w as usize + w as usize - 2], FG);
    }

    #[test]
    fn drawing_past_the_buffer_does_not_panic() {
        let mut gc = cache();
        let mut buf = vec![0u32; 10 * 10];
        gc.draw('W', FG, BG, &mut buf, 10, 5, 5, 2);
        gc.draw('W', FG, BG, &mut buf, 10, 500, 500, 2);
        gc.draw('\u{1F600}', FG, BG, &mut buf, 10, 9, 9, 2);
        gc.draw('W', FG, BG, &mut [], 0, 0, 0, 1);
        gc.draw('W', FG, BG, &mut buf, 10, u32::MAX, u32::MAX, 2);
    }

    #[test]
    fn the_cache_is_bounded() {
        let mut gc = cache();
        let mut buf = vec![0u32; 64];
        for c in (0x4E00u32..0x4E00 + 5000).filter_map(char::from_u32) {
            gc.draw(c, FG, BG, &mut buf, 8, 0, 0, 1);
        }
        assert!(gc.glyphs.len() <= MAX_GLYPHS);
    }

    #[test]
    fn a_bad_font_is_an_error() {
        assert!(GlyphCache::try_new(b"not a font", 14.0, FMT).is_err());
    }
}
