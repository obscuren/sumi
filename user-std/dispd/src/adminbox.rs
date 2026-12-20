//! How the admin box looks (plan 7d Task 5, spec §16.5; phase 9.11 K1, V13-1 and decision 3):
//! the framed dialog of mockup 13, drawn like an ordinary program's window:
//!
//! ```text
//! ┌──────────────────────────────────────────────┐
//! │ ■ Administrator permission                    │  title bar with the seal
//! │                                               │
//! │ [▣]  session 4 wants to restart the driver    │  program and action in SemiBold,
//! │      i8042                                    │  " wants to " in Plex Sans
//! │      Only an administrator can allow this.    │  the dim scope line
//! │                                               │
//! │ User        [test                          ]  │  fixed (face coloured, dim Mono)
//! │ Password    [••••|                         ]  │  dots in Mono, with the caret
//! │                                               │
//! │                          [ Cancel ] [[Allow]] │  Allow is the default, ringed
//! └──────────────────────────────────────────────┘
//! ```
//!
//! It takes keys only (Enter allows, Esc cancels, invariant A7): no pointer is drawn on it
//! and the mouse goes nowhere. The icon is a generic program's: the box names the program
//! only as `privd` does (its trusted stamp: `session N` or `a system service`, A6).
//!
//! The action line (`session 4 wants to …`) wraps over up to three rows (phase 7.6 Task 2b,
//! ruling 76-T2b-wrap; [`sumi_style::admin_box`]): at spaces and after commas, a word broken
//! only if it alone is longer than a row (the row ends in `…`), and a line still longer is cut
//! on its third row (ending in `…`). Rows are counted in characters, as `privd` checks them
//! ([`admin_box::fits`]); the box is as wide as its widest row needs in proportional text, at
//! least [`MIN_W`], so a row that check lets through is never cut by pixels. It grows by
//! [`ROW_H`] for each row the action takes past its first, so nothing else in it moves closer:
//! a one-row action gives the [`MIN_W`] × [`height`]`(1)` box. `privd` refuses an account
//! change whose line would be cut, so such a box always shows the whole change.
//!
//! `dispd` draws it over the screen in front; `fakebox` (a test program) paints the same box
//! into a borrowed buffer, so that a boot can show that only `dispd`'s survives taking the
//! screen back.

use sumi_blit::Format;
/// The text renderer [`draw`] takes (re-exported for `fakebox`).
pub use sumi_gfx::text::Text;
use sumi_proto::screen::Rect;
use sumi_style::admin_box::{self, ACTION_ROWS, MARK, TEXT_MAX};
use sumi_style::{INK, INK_DIM, OUTLINE, SEAL, TITLE_ACTIVE};

use crate::paint::{Align, Page, TITLE as BOLD, UI, measure, rgb};
use crate::state::BoxView;

const _: () = assert!(TEXT_MAX == admin_box::TEXT_MAX);

/// The narrowest box (mockup 13: 440 px).
pub const MIN_W: u32 = 440;
/// One row of the action line.
pub const ROW_H: u32 = 17;
/// The action rows' left edge inside the box, right of the icon, and the right margin.
const TEXT_X: u32 = 66;
const MARGIN: u32 = 20;
/// The first action row's top.
const ACTION_Y: u32 = 40;
/// The fields' left edge (the labels' column is left of it) and height.
const FIELD_X: u32 = 116;
const FIELD_H: u32 = 24;
/// The buttons' size.
pub const BUTTON: (u32, u32) = (88, 26);
/// The most dots the password field shows.
const DOTS_MAX: usize = 32;

pub const TITLE: &str = "Administrator permission";
/// The dim line under the action: who may allow it.
pub const SCOPE: &str = "Only an administrator can allow this.";

/// The box's height with an action of `rows` rows.
pub const fn height(rows: u32) -> u32 {
    212 + ROW_H * rows
}

/// One row of the action line in pieces: (text, in SemiBold).
type Pieces = Vec<(String, bool)>;

/// `<program> wants to <action>` over its rows ([`admin_box::wrap`]), each as its pieces: the
/// program and the action in SemiBold, ` wants to ` in the label face; a marked row ends in
/// [`MARK`].
fn action_pieces(view: &BoxView<'_>) -> Vec<Pieces> {
    let line = format!("{} wants to {}", view.program, view.action);
    let wrapped = admin_box::wrap(&line);
    let program = view.program.len();
    let action = program + " wants to ".len();
    wrapped.rows[..wrapped.len]
        .iter()
        .map(|r| {
            let mut pieces: Pieces = [
                (r.start, r.end.min(program), true),
                (r.start.max(program), r.end.min(action), false),
                (r.start.max(action), r.end, true),
            ]
            .into_iter()
            .filter(|(s, e, _)| s < e)
            .map(|(s, e, bold)| (line[s..e].to_string(), bold))
            .collect();
            if r.marked {
                match pieces.last_mut() {
                    Some((s, _)) => s.push(MARK),
                    None => pieces.push((MARK.to_string(), true)),
                }
            }
            pieces
        })
        .collect()
}

/// The action line's rows as text (one to [`ACTION_ROWS`]).
pub fn action_rows(view: &BoxView<'_>) -> Vec<String> {
    action_pieces(view)
        .into_iter()
        .map(|p| p.into_iter().map(|(s, _)| s).collect())
        .collect()
}

/// The box's text, top to bottom: the title, the action rows, the scope, the two fields'
/// labels and values, and the buttons.
pub fn lines(view: &BoxView<'_>) -> Vec<String> {
    let mut lines = vec![TITLE.to_string()];
    lines.extend(action_rows(view));
    lines.extend([
        SCOPE.to_string(),
        "User".into(),
        view.user.to_string(),
        "Password".into(),
        "•".repeat(view.typed.min(DOTS_MAX)),
        "Cancel".into(),
        "Allow".into(),
    ]);
    lines
}

fn row_width(pieces: &Pieces) -> u32 {
    pieces
        .iter()
        .map(|(s, bold)| measure(s, if *bold { BOLD } else { UI }))
        .sum()
}

/// The box's size for `view`: [`MIN_W`] or as wide as its widest row needs, and
/// [`height`] of its action rows.
pub fn size(view: &BoxView<'_>) -> (u32, u32) {
    let rows = action_pieces(view);
    let widest = rows.iter().map(row_width).max().unwrap_or(0);
    let w = MIN_W.max(TEXT_X + widest + MARGIN);
    debug_assert!((1..=ACTION_ROWS).contains(&rows.len()));
    (w, height(rows.len() as u32))
}

/// Where the box for `view` goes on a `width` × `height` area: centred, cut to the area.
pub fn frame(view: &BoxView<'_>, width: u32, height: u32) -> Rect {
    let (w, h) = size(view);
    let (w, h) = (w.min(width), h.min(height));
    Rect {
        x: (width - w) / 2,
        y: (height - h) / 2,
        w,
        h,
    }
}

/// The buttons inside a box of `w` × `h`, relative to it: (Cancel, Allow).
pub fn buttons(w: u32, h: u32) -> (Rect, Rect) {
    let (bw, bh) = BUTTON;
    let y = h.saturating_sub(bh + 9);
    let at = |x| Rect { x, y, w: bw, h: bh };
    (at(w.saturating_sub(192)), at(w.saturating_sub(bw + 9)))
}

/// The fields inside a box with `rows` action rows and width `w`, relative to it: (User,
/// Password).
pub fn fields(rows: u32, w: u32) -> (Rect, Rect) {
    let y = ACTION_Y + ROW_H * rows + 31;
    let at = |y| Rect {
        x: FIELD_X,
        y,
        w: w.saturating_sub(FIELD_X + MARGIN),
        h: FIELD_H,
    };
    (at(y), at(y + 34))
}

/// Draws the box for `view` centred on the `width` × `height` area at the top left of `dst`
/// (rows of `stride` pixels, in `format`). Nothing outside the box is touched; parts outside
/// `dst` are skipped.
pub fn draw(
    view: &BoxView<'_>,
    text: &mut Text,
    format: Format,
    dst: &mut [u32],
    stride: usize,
    width: u32,
    height: u32,
) {
    let width = width.min(stride as u32);
    let height = height.min((dst.len() / stride.max(1)) as u32);
    let f = frame(view, width, height);
    if f.w < 40 || f.h < 30 {
        return;
    }
    let Some(mut p) = Page::new(dst, stride, width, height, format, text) else {
        return;
    };
    let (x, y) = (f.x, f.y);
    let at = |r: Rect| (x + r.x, y + r.y, r.w, r.h);
    p.window((x, y, f.w, f.h), TITLE);
    // A generic program's icon: the dark tile with the seal (V13-3 names no installed app).
    p.rect(x + 20, y + ACTION_Y, 32, 32, OUTLINE);
    p.rect(x + 21, y + ACTION_Y + 1, 30, 30, TITLE_ACTIVE);
    p.rect(x + 31, y + ACTION_Y + 11, 10, 10, SEAL);
    let room = f.w.saturating_sub(TEXT_X + MARGIN);
    let rows = action_pieces(view);
    for (i, pieces) in rows.iter().enumerate() {
        let top = y + ACTION_Y + ROW_H * i as u32;
        let mut dx = 0;
        for (s, bold) in pieces {
            let face = if *bold { BOLD } else { UI };
            dx += p.text(
                (x + TEXT_X + dx, top, room.saturating_sub(dx), ROW_H),
                s,
                face,
                rgb(INK),
                Align::Left,
            );
        }
    }
    let n = rows.len() as u32;
    p.text(
        (x + TEXT_X, y + ACTION_Y + ROW_H * n + 2, room, ROW_H),
        SCOPE,
        UI,
        rgb(INK_DIM),
        Align::Left,
    );
    let (user, password) = fields(n, f.w);
    let dots = "•".repeat(view.typed.min(DOTS_MAX));
    for (label, field, value, fixed) in [
        ("User", user, view.user, true),
        ("Password", password, dots.as_str(), false),
    ] {
        p.text(
            (x + MARGIN, y + field.y, FIELD_X - MARGIN, field.h),
            label,
            UI,
            rgb(INK),
            Align::Left,
        );
        p.field(at(field), value, fixed, !fixed);
    }
    let (cancel, allow) = buttons(f.w, f.h);
    p.button(at(cancel), "Cancel", false, false);
    p.button(at(allow), "Allow", true, false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_style::{FACE, PAPER, Rgb};

    const FORMAT: Format = Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    fn px(c: Rgb) -> u32 {
        FORMAT.pixel(c.0, c.1, c.2)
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
        assert_eq!(l[0], "Administrator permission");
        assert_eq!(l[1], "session 4 wants to restart the driver i8042");
        assert_eq!(l[2], SCOPE);
        assert_eq!(
            &l[3..],
            ["User", "test", "Password", "••••", "Cancel", "Allow"]
        );
        assert_eq!(size(&view(4)), (MIN_W, height(1)), "a one-row action");
        // The program and the action are SemiBold, " wants to " is not.
        assert_eq!(
            action_pieces(&view(0))[0],
            [
                ("session 4".to_string(), true),
                (" wants to ".to_string(), false),
                ("restart the driver i8042".to_string(), true),
            ]
        );
        // Text past three rows is cut; many characters show as at most `DOTS_MAX` dots.
        let long = "x".repeat(300);
        let v = BoxView {
            action: &long,
            typed: 256,
            ..view(0)
        };
        let rows = action_rows(&v);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], "session 4 wants to");
        assert_eq!(rows[2].chars().count(), TEXT_MAX);
        assert!(rows[2].ends_with('…'));
        assert_eq!(size(&v).1, height(3));
        assert_eq!(lines(&v)[8].chars().filter(|&c| c == '•').count(), DOTS_MAX);
    }

    /// The rows of a box for `action` in session 4, as `test`.
    fn for_action(action: &str) -> Vec<String> {
        action_rows(&BoxView { action, ..view(0) })
    }

    /// Ruling 76-T2b-wrap: an action line that just fills three rows shows whole, broken at
    /// spaces, and the box grows by two rows with the rest of it as it was.
    #[test]
    fn action_wraps_over_three_rows() {
        // `session 4 wants to ` is 19: with 37 `b`, the first row is exactly 56.
        let action = format!("{} {} {}", "b".repeat(37), "c".repeat(56), "d".repeat(56));
        let l = for_action(&action);
        assert_eq!(l[0], format!("session 4 wants to {}", "b".repeat(37)));
        assert_eq!(l[1], "c".repeat(56));
        assert_eq!(l[2], "d".repeat(56));
        assert_eq!(l[0].chars().count(), TEXT_MAX);
        assert!(l.iter().all(|r| !r.contains('…')));
        let v = BoxView {
            action: &action,
            ..view(0)
        };
        assert_eq!(size(&v).1, height(1) + 2 * ROW_H);
        assert_eq!(lines(&v)[4..], lines(&view(0))[2..], "the rest as it was");
        assert!(admin_box::fits(&format!("session 4 wants to {action}")));
        // Groups break after their commas, never inside a name.
        let l = for_action(
            "set the groups of somebody to audio, video, admin, wheel, games, plugdev, \
             netdev, scanner, lpadmin",
        );
        assert_eq!(
            l,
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
            assert_eq!(l[1], "c".repeat(56), "{action}");
            assert_eq!(l[2], format!("{}…", "d".repeat(55)), "{action}");
            assert_eq!(l.len(), 3);
            assert!(!admin_box::fits(&format!("session 4 wants to {action}")));
        }
    }

    /// A single word longer than a row is broken, its rows ending in `…`, and shown whole
    /// if it fits in the rows left; nothing else is ever broken.
    #[test]
    fn action_long_word_is_broken_marked() {
        let word = "x".repeat(100);
        let l = for_action(&word);
        assert_eq!(l[0], "session 4 wants to");
        assert_eq!(l[1], format!("{}…", "x".repeat(55)));
        assert_eq!(l[2], "x".repeat(45));
        assert!(admin_box::fits(&format!("session 4 wants to {word}")));
        // 55 and 56 fill the two rows: 111 just fits, 112 is cut.
        let l = for_action(&"y".repeat(111));
        assert_eq!(l[2], "y".repeat(56));
        assert!(admin_box::fits(&format!(
            "session 4 wants to {}",
            "y".repeat(111)
        )));
        let l = for_action(&"y".repeat(112));
        assert_eq!(l[2], format!("{}…", "y".repeat(55)));
        assert!(!admin_box::fits(&format!(
            "session 4 wants to {}",
            "y".repeat(112)
        )));
    }

    /// The box is as wide as its widest row needs, so a row `privd`'s check lets through is
    /// never cut by pixels: even three rows of the widest letters keep it well inside a
    /// 1024 px wide screen.
    #[test]
    fn the_box_grows_to_its_widest_row() {
        for c in ['W', 'M', 'm', '@', '—'] {
            let first = TEXT_MAX - "session 4 wants to ".chars().count();
            let row = |n| c.to_string().repeat(n);
            let action = format!("{} {} {}", row(first), row(TEXT_MAX), row(TEXT_MAX));
            let v = BoxView {
                action: &action,
                ..view(0)
            };
            assert!(admin_box::fits(&format!("session 4 wants to {action}")));
            let (w, h) = size(&v);
            assert_eq!(h, height(3));
            assert!(w <= 1024, "{c}: {w}");
            for pieces in action_pieces(&v) {
                assert!(row_width(&pieces) <= w - TEXT_X - MARGIN, "{c}");
            }
        }
    }

    /// The box is centred, framed like a window (outline, title bar with the seal), with a
    /// fixed User field, a Password field and the ringed default Allow, and nothing around it
    /// is touched, even in an area too small for it.
    #[test]
    fn box_draws_centred() {
        let (w, h) = (1280usize, 800usize);
        let mut text = Text::default();
        let mut buf = vec![7u32; w * h];
        draw(&view(3), &mut text, FORMAT, &mut buf, w, w as u32, h as u32);
        let f = frame(&view(3), w as u32, h as u32);
        assert_eq!((f.w, f.h), (MIN_W, height(1)));
        assert_eq!(f.x, (w as u32 - f.w) / 2);
        assert_eq!(f.y, (h as u32 - f.h) / 2);
        let at = |buf: &[u32], x: u32, y: u32| buf[y as usize * w + x as usize];
        assert_eq!(at(&buf, f.x, f.y), px(OUTLINE));
        assert_eq!(at(&buf, f.x + f.w - 1, f.y + f.h - 1), px(OUTLINE));
        assert_eq!(
            at(&buf, f.x + 6, f.y + 6),
            px(TITLE_ACTIVE),
            "the title bar"
        );
        assert_eq!(at(&buf, f.x + 15, f.y + 15), px(SEAL), "the seal");
        assert!(buf.contains(&px(INK)), "the text");
        let (user, password) = fields(1, f.w);
        assert_eq!(
            at(&buf, f.x + user.x + 3, f.y + user.y + 3),
            px(FACE),
            "fixed"
        );
        assert_eq!(
            at(&buf, f.x + password.x + 3, f.y + password.y + 3),
            px(PAPER)
        );
        let (cancel, allow) = buttons(f.w, f.h);
        assert_eq!(
            at(&buf, f.x + allow.x - 1, f.y + allow.y + 5),
            px(OUTLINE),
            "Allow is ringed"
        );
        assert_eq!(
            at(&buf, f.x + cancel.x - 1, f.y + cancel.y + 5),
            px(FACE),
            "Cancel is not"
        );
        assert!(allow.x + allow.w <= f.w - 8 && cancel.x + cancel.w < allow.x);
        let outside = |buf: &[u32], f: Rect| {
            for (i, &p) in buf.iter().enumerate() {
                let (x, y) = ((i % w) as u32, (i / w) as u32);
                let inside = (f.x..f.x + f.w).contains(&x) && (f.y..f.y + f.h).contains(&y);
                if !inside {
                    assert_eq!(p, 7, "pixel ({x}, {y}) outside the box");
                }
            }
        };
        outside(&buf, f);
        // A three-row action: two rows taller, still centred, still nothing around it.
        let long = "z ".repeat(80);
        let tall = BoxView {
            action: &long,
            ..view(3)
        };
        let mut buf = vec![7u32; w * h];
        draw(&tall, &mut text, FORMAT, &mut buf, w, w as u32, h as u32);
        let f = frame(&tall, w as u32, h as u32);
        assert_eq!(f.h, height(1) + 2 * ROW_H);
        assert_eq!(at(&buf, f.x, f.y + f.h - 1), px(OUTLINE));
        outside(&buf, f);
        let mut small = vec![0u32; 40 * 10];
        draw(&view(3), &mut text, FORMAT, &mut small, 40, 40, 10);
        draw(&view(3), &mut text, FORMAT, &mut small, 40, 9999, 9999);
    }
}
