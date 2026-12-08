//! How the admin box looks (plan 7d Task 5, spec §16.5): centred, [`COLS`] × [`ROWS`] cells of
//! `font_mono`, `face` background, `ink` text, a one-pixel `seal` border:
//!
//! ```text
//!
//!   Administrator permission
//!
//!   session 4 wants to restart the driver i8042
//!   as test
//!
//!   Password: ••••
//!   Enter to allow · Esc to cancel
//!
//! ```
//!
//! `dispd` draws it over the screen in front; `fakebox` (a test program) paints the same box
//! into a borrowed buffer, so that a boot can show that only `dispd`'s survives taking the
//! screen back.

use sumi_blit::Format;
use sumi_glyphs::{GlyphCache, fill};
use sumi_proto::screen::Rect;
use sumi_style::{FACE, INK, Rgb, SEAL};

use crate::state::BoxView;

/// The box's size in cells.
pub const COLS: u32 = 60;
pub const ROWS: u32 = 9;
/// The cells between the border and the text.
const INDENT: usize = 2;
/// The most characters a line shows (longer lines are cut, ending in `…`).
const TEXT_MAX: usize = COLS as usize - 2 * INDENT;
/// The most dots the password field shows.
const DOTS_MAX: usize = 32;

pub const TITLE: &str = "Administrator permission";
pub const HINT: &str = "Enter to allow · Esc to cancel";

fn cut(text: String) -> String {
    if text.chars().count() <= TEXT_MAX {
        return text;
    }
    let mut cut: String = text.chars().take(TEXT_MAX - 1).collect();
    cut.push('…');
    cut
}

/// The box's lines, top to bottom (empty: a blank row), without the indent.
pub fn lines(view: &BoxView<'_>) -> [String; ROWS as usize] {
    let dots: String = "•".repeat(view.typed.min(DOTS_MAX));
    [
        String::new(),
        TITLE.to_string(),
        String::new(),
        cut(format!("{} wants to {}", view.program, view.action)),
        cut(format!("as {}", view.user)),
        String::new(),
        format!("Password: {dots}"),
        HINT.to_string(),
        String::new(),
    ]
}

/// Where the box goes on a `width` × `height` area whose cells are `cell` pixels: centred,
/// cut to the area.
pub fn frame(cell: (u32, u32), width: u32, height: u32) -> Rect {
    let w = (COLS * cell.0).min(width);
    let h = (ROWS * cell.1).min(height);
    Rect {
        x: (width - w) / 2,
        y: (height - h) / 2,
        w,
        h,
    }
}

fn pixel(format: Format, c: Rgb) -> u32 {
    format.pixel(c.0, c.1, c.2)
}

/// Draws the box for `view` centred on the `width` × `height` area at the top left of `dst`
/// (rows of `stride` pixels). Nothing outside the box is touched; parts outside `dst` are
/// skipped.
pub fn draw(
    view: &BoxView<'_>,
    cache: &mut GlyphCache,
    dst: &mut [u32],
    stride: usize,
    width: u32,
    height: u32,
) {
    let format = cache.format();
    let (cw, ch) = cache.cell_size();
    let width = width.min(stride as u32);
    let f = frame((cw, ch), width, height);
    if f.w < 2 || f.h < 2 {
        return;
    }
    let (x, y) = (i64::from(f.x), i64::from(f.y));
    let (face, ink, seal) = (pixel(format, FACE), pixel(format, INK), pixel(format, SEAL));
    fill(dst, stride, x, y, f.w, f.h, seal);
    fill(dst, stride, x + 1, y + 1, f.w - 2, f.h - 2, face);
    for (row, line) in lines(view).iter().enumerate() {
        let ty = f.y + row as u32 * ch;
        if ty + ch > f.y + f.h {
            break;
        }
        let mut tx = f.x + INDENT as u32 * cw;
        for c in line.chars() {
            if tx + cw + 1 > f.x + f.w {
                break;
            }
            cache.draw(c, ink, face, dst, stride, tx, ty, 1);
            tx += cw;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::FONT;
    use sumi_style::FONT_MONO_PX;

    const FORMAT: Format = Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    fn view(typed: usize) -> BoxView<'static> {
        BoxView {
            program: "session 4",
            user: "test",
            action: "restart the driver i8042",
            typed,
        }
    }

    #[test]
    fn box_lines() {
        let l = lines(&view(4));
        assert_eq!(l[1], "Administrator permission");
        assert_eq!(l[3], "session 4 wants to restart the driver i8042");
        assert_eq!(l[4], "as test");
        assert_eq!(l[6], "Password: ••••");
        assert_eq!(l[7], "Enter to allow · Esc to cancel");
        // Long text is cut; many characters show as at most `DOTS_MAX` dots.
        let long = "x".repeat(300);
        let v = BoxView {
            action: &long,
            typed: 256,
            ..view(0)
        };
        let l = lines(&v);
        assert_eq!(l[3].chars().count(), TEXT_MAX);
        assert!(l[3].ends_with('…'));
        assert_eq!(l[6].chars().filter(|&c| c == '•').count(), DOTS_MAX);
    }

    /// The box is centred, bordered in `seal` on `face`, with `ink` text, and nothing
    /// around it is touched, even in an area too small for it.
    #[test]
    fn box_draws_centred() {
        let mut cache = GlyphCache::new(FONT, FONT_MONO_PX, FORMAT);
        let cell = cache.cell_size();
        let (w, h) = (1280usize, 800usize);
        let mut buf = vec![7u32; w * h];
        draw(&view(3), &mut cache, &mut buf, w, w as u32, h as u32);
        let f = frame(cell, w as u32, h as u32);
        assert_eq!((f.w, f.h), (COLS * cell.0, ROWS * cell.1));
        assert_eq!(f.x, (w as u32 - f.w) / 2);
        let at = |x: u32, y: u32| buf[y as usize * w + x as usize];
        assert_eq!(at(f.x, f.y), pixel(FORMAT, SEAL));
        assert_eq!(at(f.x + f.w - 1, f.y + f.h - 1), pixel(FORMAT, SEAL));
        assert_eq!(at(f.x + 1, f.y + 1), pixel(FORMAT, FACE));
        assert!(buf.contains(&pixel(FORMAT, INK)), "the text");
        for (i, &p) in buf.iter().enumerate() {
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            let inside = (f.x..f.x + f.w).contains(&x) && (f.y..f.y + f.h).contains(&y);
            if !inside {
                assert_eq!(p, 7, "pixel ({x}, {y}) outside the box");
            }
        }
        let mut small = vec![0u32; 40 * 10];
        draw(&view(3), &mut cache, &mut small, 40, 40, 10);
        draw(&view(3), &mut cache, &mut small, 40, 9999, 9999);
    }
}
