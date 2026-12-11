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
//! The action line (`session 4 wants to …`) wraps over up to three rows (phase 7.6 Task 2b,
//! ruling 76-T2b-wrap; [`sumi_style::admin_box`]): at spaces and after commas, a word broken
//! only if it alone is longer than a row (the row ends in `…`), and a line still longer is cut
//! on its third row (ending in `…`). The box grows by the rows the action takes past its
//! first, so nothing else in it moves closer: a one-row action gives the box above,
//! [`ROWS`] rows tall. `privd` refuses an account change whose line would be cut, so such a
//! box always shows the whole change.
//!
//! `dispd` draws it over the screen in front; `fakebox` (a test program) paints the same box
//! into a borrowed buffer, so that a boot can show that only `dispd`'s survives taking the
//! screen back.

use sumi_blit::Format;
use sumi_glyphs::{GlyphCache, fill};
use sumi_proto::screen::Rect;
use sumi_style::admin_box::{self, ACTION_ROWS, MARK};
use sumi_style::{FACE, INK, Rgb, SEAL};

use crate::state::BoxView;

/// The box's size in cells: [`ROWS`] with a one-row action, one more for each row the action
/// takes past its first (at most [`ACTION_ROWS`]).
pub const COLS: u32 = 60;
pub const ROWS: u32 = 9;
/// The cells between the border and the text.
const INDENT: usize = 2;
/// The most characters a line shows (longer lines are cut, ending in `…`).
const TEXT_MAX: usize = COLS as usize - 2 * INDENT;
const _: () = assert!(TEXT_MAX == admin_box::TEXT_MAX);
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

/// `<program> wants to <action>` over its rows ([`admin_box::wrap`]).
fn action_rows(view: &BoxView<'_>) -> Vec<String> {
    let line = format!("{} wants to {}", view.program, view.action);
    let wrapped = admin_box::wrap(&line);
    wrapped.rows[..wrapped.len]
        .iter()
        .map(|r| {
            let mut row = line[r.start..r.end].to_string();
            if r.marked {
                row.push(MARK);
            }
            row
        })
        .collect()
}

/// The box's lines, top to bottom (empty: a blank row), without the indent: [`ROWS`] of them
/// with a one-row action, up to `ROWS + ACTION_ROWS - 1`.
pub fn lines(view: &BoxView<'_>) -> Vec<String> {
    let dots: String = "•".repeat(view.typed.min(DOTS_MAX));
    let mut lines = vec![String::new(), TITLE.to_string(), String::new()];
    let action = action_rows(view);
    debug_assert!((1..=ACTION_ROWS).contains(&action.len()));
    lines.extend(action);
    lines.extend([
        cut(format!("as {}", view.user)),
        String::new(),
        format!("Password: {dots}"),
        HINT.to_string(),
        String::new(),
    ]);
    lines
}

/// Where a box of `rows` rows goes on a `width` × `height` area whose cells are `cell`
/// pixels: centred, cut to the area.
pub fn frame(cell: (u32, u32), rows: u32, width: u32, height: u32) -> Rect {
    let w = (COLS * cell.0).min(width);
    let h = (rows * cell.1).min(height);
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
    let lines = lines(view);
    let f = frame((cw, ch), lines.len() as u32, width, height);
    if f.w < 2 || f.h < 2 {
        return;
    }
    let (x, y) = (i64::from(f.x), i64::from(f.y));
    let (face, ink, seal) = (pixel(format, FACE), pixel(format, INK), pixel(format, SEAL));
    fill(dst, stride, x, y, f.w, f.h, seal);
    fill(dst, stride, x + 1, y + 1, f.w - 2, f.h - 2, face);
    for (row, line) in lines.iter().enumerate() {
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

    fn at2(buf: &[u32], w: usize, x: u32, y: u32) -> u32 {
        buf[y as usize * w + x as usize]
    }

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
        assert_eq!(
            l.len(),
            ROWS as usize,
            "a one-row action: the box as it was"
        );
        // Text past three rows is cut; many characters show as at most `DOTS_MAX` dots.
        let long = "x".repeat(300);
        let v = BoxView {
            action: &long,
            typed: 256,
            ..view(0)
        };
        let l = lines(&v);
        assert_eq!(l.len(), ROWS as usize + 2);
        assert_eq!(l[3], "session 4 wants to");
        assert_eq!(l[5].chars().count(), TEXT_MAX);
        assert!(l[5].ends_with('…'));
        assert_eq!(l[6], "as test");
        assert_eq!(l[8].chars().filter(|&c| c == '•').count(), DOTS_MAX);
    }

    /// The lines of a box for `action` in session 4, as `test`.
    fn for_action(action: &str) -> Vec<String> {
        lines(&BoxView { action, ..view(0) })
    }

    /// Ruling 76-T2b-wrap: an action line that just fills three rows shows whole, broken at
    /// spaces, and the box grows by two rows with the rest of it as it was.
    #[test]
    fn action_wraps_over_three_rows() {
        // `session 4 wants to ` is 19: with 37 `b`, the first row is exactly 56.
        let action = format!("{} {} {}", "b".repeat(37), "c".repeat(56), "d".repeat(56));
        let l = for_action(&action);
        assert_eq!(l[3], format!("session 4 wants to {}", "b".repeat(37)));
        assert_eq!(l[4], "c".repeat(56));
        assert_eq!(l[5], "d".repeat(56));
        assert_eq!(l[3].chars().count(), TEXT_MAX);
        assert!(l[3..6].iter().all(|r| !r.contains('…')));
        assert_eq!(l.len(), ROWS as usize + 2);
        assert_eq!(&l[6..], ["as test", "", "Password: ", HINT, ""]);
        assert!(admin_box::fits(&format!("session 4 wants to {action}")));
        // Groups break after their commas, never inside a name.
        let l = for_action(
            "set the groups of somebody to audio, video, admin, wheel, games, plugdev, \
             netdev, scanner, lpadmin",
        );
        assert_eq!(
            &l[3..6],
            [
                "session 4 wants to set the groups of somebody to audio,",
                "video, admin, wheel, games, plugdev, netdev, scanner,",
                "lpadmin",
            ]
        );
    }

    /// One character more than three rows hold: the third row is cut, ending in `…`, and
    /// `privd`'s check says it does not fit.
    #[test]
    fn action_one_character_over_is_cut() {
        for action in [
            format!("{} {} {}", "b".repeat(37), "c".repeat(56), "d".repeat(57)),
            format!("{} {} {} e", "b".repeat(37), "c".repeat(56), "d".repeat(56)),
        ] {
            let l = for_action(&action);
            assert_eq!(l[4], "c".repeat(56), "{action}");
            assert_eq!(l[5], format!("{}…", "d".repeat(55)), "{action}");
            assert_eq!(l[6], "as test");
            assert!(!admin_box::fits(&format!("session 4 wants to {action}")));
        }
    }

    /// A single word longer than a row is broken, its rows ending in `…`, and shown whole
    /// if it fits in the rows left; nothing else is ever broken.
    #[test]
    fn action_long_word_is_broken_marked() {
        let word = "x".repeat(100);
        let l = for_action(&word);
        assert_eq!(l[3], "session 4 wants to");
        assert_eq!(l[4], format!("{}…", "x".repeat(55)));
        assert_eq!(l[5], "x".repeat(45));
        assert!(admin_box::fits(&format!("session 4 wants to {word}")));
        // 55 and 56 fill the two rows: 111 just fits, 112 is cut.
        let l = for_action(&"y".repeat(111));
        assert_eq!(l[5], "y".repeat(56));
        assert!(admin_box::fits(&format!(
            "session 4 wants to {}",
            "y".repeat(111)
        )));
        let l = for_action(&"y".repeat(112));
        assert_eq!(l[5], format!("{}…", "y".repeat(55)));
        assert!(!admin_box::fits(&format!(
            "session 4 wants to {}",
            "y".repeat(112)
        )));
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
        let f = frame(cell, ROWS, w as u32, h as u32);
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
        // A three-row action: two rows taller, still centred, still nothing around it.
        let long = "z ".repeat(80);
        let tall = BoxView {
            action: &long,
            ..view(3)
        };
        let mut buf = vec![7u32; w * h];
        draw(&tall, &mut cache, &mut buf, w, w as u32, h as u32);
        let f = frame(cell, ROWS + 2, w as u32, h as u32);
        assert_eq!(f.h, (ROWS + 2) * cell.1);
        assert_eq!(at2(&buf, w, f.x, f.y + f.h - 1), pixel(FORMAT, SEAL));
        for (i, &p) in buf.iter().enumerate() {
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            let inside = (f.x..f.x + f.w).contains(&x) && (f.y..f.y + f.h).contains(&y);
            if !inside {
                assert_eq!(p, 7, "pixel ({x}, {y}) outside the tall box");
            }
        }
        let mut small = vec![0u32; 40 * 10];
        draw(&view(3), &mut cache, &mut small, 40, 40, 10);
        draw(&view(3), &mut cache, &mut small, 40, 9999, 9999);
    }
}
