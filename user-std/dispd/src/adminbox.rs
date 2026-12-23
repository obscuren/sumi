//! How the admin box looks (plan 7d Task 5, spec §16.5; phase 9.11 K1, V13-1 and decision 3):
//! the framed dialog of mockup 13, drawn like an ordinary program's window:
//!
//! ```text
//! ┌──────────────────────────────────────────────┐
//! │ ■ Administrator permission                    │  title bar with the seal
//! │                                               │
//! │ [▣]  devctl wants to restart the driver       │  program and action in SemiBold,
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
//! and the mouse goes nowhere. The program and its tile come from privd's trusted
//! executable label (A6).
//!
//! The action line (`devctl wants to …`) wraps over up to three rows (phase 7.6 Task 2b,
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

/// The box's monogram for a system program: fixed here, no caller-supplied pixels or fonts;
/// `?` for a requester that is none (`sumi_abi::SYSTEM_IMAGES` lists them).
fn monogram(program: &str) -> &'static str {
    match program {
        "appd" => "Ap",
        "sudo" => "Su",
        "passwd" => "Pw",
        "devctl" => "Dv",
        "kura" => "Ku",
        "useradd" => "U+",
        "userdel" => "U−",
        "usermod" => "Um",
        "shutdown" => "Sd",
        "poweroff" => "Po",
        "reboot" => "Re",
        "ps" => "Ps",
        "net" => "Ne",
        "ifconfig" => "If",
        "nc" => "Nc",
        "open" => "Op",
        "tell" => "Te",
        "security" => "Se",
        _ => "?",
    }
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
    p.rect(x + 20, y + ACTION_Y, 32, 32, OUTLINE);
    p.rect(x + 21, y + ACTION_Y + 1, 30, 30, TITLE_ACTIVE);
    p.text(
        (x + 21, y + ACTION_Y + 1, 30, 30),
        monogram(view.program),
        BOLD,
        rgb(sumi_style::TITLE_ACTIVE_TEXT),
        Align::Centre,
    );
    p.rect(x + 45, y + ACTION_Y + 25, 6, 6, SEAL);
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

/// The Shut down… box (phase 9.11 K1c, owner decisions 2 and 11): the admin box's frame,
/// opened by `dispd` itself from the greeter's or the lock screen's Shut down… button and by
/// nothing else. Its User field is the only editable one any box has, for an administrator's
/// name; it offers Cancel, Restart and the default Shut down, the ring on the one Enter
/// answers with (← Restart, → Shut down):
///
/// ```text
/// │ ■ Administrator permission                    │
/// │ [▣]  Shut down or restart this computer       │  SemiBold
/// │      Only an administrator can allow this.    │  dim
/// │ User        [jeff|                         ]  │  editable (paper, caret)
/// │ Password    [••••                          ]  │
/// │ Incorrect administrator name or password      │  the status line
/// │              [ Cancel ] [ Restart ] [[Shut down]] │
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerView<'a> {
    /// The administrator's name as typed.
    pub admin: &'a str,
    /// The password's length in characters (shown as dots).
    pub dots: usize,
    /// The focus is on the User field, else on the Password field.
    pub on_admin: bool,
    /// The ring is on Restart, else on Shut down.
    pub restart: bool,
    /// The box takes keys (no caret while its answer is with `privd`, or once granted).
    pub entry: bool,
    /// The status line (empty: none).
    pub status: &'a str,
}

/// The Shut down… box's line under its icon.
pub const POWER_ACTION: &str = "Shut down or restart this computer";
/// What the Shut down… box shows for every refusal (decision 11: one error for an unknown
/// name, a non-administrator and a wrong password).
pub const POWER_REFUSED: &str = "Incorrect administrator name or password";

/// The Shut down… box's size: as wide and as tall as an admin box with a one-row action.
pub const fn power_size() -> (u32, u32) {
    (MIN_W, height(1))
}

/// The Shut down… box's buttons inside it, relative to it: (Cancel, Restart, Shut down).
pub fn power_buttons() -> (Rect, Rect, Rect) {
    let (w, h) = power_size();
    let (bw, bh) = BUTTON;
    let y = h - (bh + 9);
    let at = |x| Rect { x, y, w: bw, h: bh };
    (
        at(w - 9 - 3 * bw - 16),
        at(w - 9 - 2 * bw - 8),
        at(w - 9 - bw),
    )
}

/// Draws the Shut down… box for `view` centred on the `width` × `height` area at the top
/// left of `dst`; nothing outside it is touched.
pub fn draw_power(
    view: &PowerView<'_>,
    text: &mut Text,
    format: Format,
    dst: &mut [u32],
    stride: usize,
    width: u32,
    height: u32,
) {
    let width = width.min(stride as u32);
    let height = height.min((dst.len() / stride.max(1)) as u32);
    let (w, h) = power_size();
    if width < w || height < h {
        return;
    }
    let Some(mut p) = Page::new(dst, stride, width, height, format, text) else {
        return;
    };
    let (x, y) = ((width - w) / 2, (height - h) / 2);
    let at = |r: Rect| (x + r.x, y + r.y, r.w, r.h);
    p.window((x, y, w, h), TITLE);
    p.rect(x + 20, y + ACTION_Y, 32, 32, OUTLINE);
    p.rect(x + 21, y + ACTION_Y + 1, 30, 30, TITLE_ACTIVE);
    p.rect(x + 31, y + ACTION_Y + 11, 10, 10, SEAL);
    let room = w - TEXT_X - MARGIN;
    p.text(
        (x + TEXT_X, y + ACTION_Y, room, ROW_H),
        POWER_ACTION,
        BOLD,
        rgb(INK),
        Align::Left,
    );
    p.text(
        (x + TEXT_X, y + ACTION_Y + ROW_H + 2, room, ROW_H),
        SCOPE,
        UI,
        rgb(INK_DIM),
        Align::Left,
    );
    let (user, password) = fields(1, w);
    let dots = "•".repeat(view.dots.min(DOTS_MAX));
    for (label, field, value, focused) in [
        ("User", user, view.admin, view.on_admin),
        ("Password", password, dots.as_str(), !view.on_admin),
    ] {
        p.text(
            (x + MARGIN, y + field.y, FIELD_X - MARGIN, field.h),
            label,
            UI,
            rgb(INK),
            Align::Left,
        );
        // Both fields editable: the User field too, in this box alone (decision 11).
        p.field(at(field), value, false, view.entry && focused);
    }
    p.text(
        (
            x + MARGIN,
            y + password.y + password.h + 6,
            w - 2 * MARGIN,
            ROW_H,
        ),
        view.status,
        UI,
        rgb(INK),
        Align::Left,
    );
    let (cancel, restart, off) = power_buttons();
    p.button(at(cancel), "Cancel", false, false);
    p.button(at(restart), "Restart", view.restart, false);
    p.button(at(off), "Shut down", !view.restart, false);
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

    /// Each system program that can ask has a monogram of its own, two characters; any other
    /// name gets the `?`.
    #[test]
    fn system_programs_have_their_own_monograms() {
        let programs = [
            "appd", "sudo", "passwd", "devctl", "kura", "useradd", "userdel", "usermod",
            "shutdown", "poweroff", "reboot", "ps", "net", "ifconfig", "nc", "open", "tell",
            "security",
        ];
        let marks = programs.map(monogram);
        for (i, mark) in marks.iter().enumerate() {
            assert_eq!(mark.chars().count(), 2, "{}", programs[i]);
            assert!(!marks[..i].contains(mark), "{}: {mark}", programs[i]);
        }
        for other in ["session 4", "Net", "net ", "ncat", ""] {
            assert_eq!(monogram(other), "?", "{other:?}");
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

    fn power(restart: bool) -> PowerView<'static> {
        PowerView {
            admin: "jeff",
            dots: 3,
            on_admin: true,
            restart,
            entry: true,
            status: POWER_REFUSED,
        }
    }

    /// Phase 9.11 K1c (decision 11): the Shut down… box is the admin box's frame with its
    /// User field editable (paper, as the Password field), Cancel, Restart and Shut down,
    /// the ring on the one Enter answers with, and nothing around it touched.
    #[test]
    fn the_power_box_has_an_editable_user_field_and_two_actions() {
        let (w, h) = (1280usize, 800usize);
        let mut text = Text::default();
        for restart in [false, true] {
            let mut buf = vec![7u32; w * h];
            draw_power(
                &power(restart),
                &mut text,
                FORMAT,
                &mut buf,
                w,
                w as u32,
                h as u32,
            );
            let (bw, bh) = power_size();
            assert_eq!((bw, bh), (MIN_W, height(1)));
            let (x, y) = ((w as u32 - bw) / 2, (h as u32 - bh) / 2);
            let at = |x: u32, y: u32| buf[y as usize * w + x as usize];
            assert_eq!(at(x, y), px(OUTLINE));
            assert_eq!(at(x + 15, y + 15), px(SEAL), "the seal");
            let (user, password) = fields(1, bw);
            assert_eq!(at(x + user.x + 3, y + user.y + 3), px(PAPER), "editable");
            assert_eq!(at(x + password.x + 3, y + password.y + 3), px(PAPER));
            let (cancel, re, off) = power_buttons();
            let ring = |r: Rect| at(x + r.x - 1, y + r.y + 5);
            assert_eq!(ring(cancel), px(FACE), "Cancel is never ringed");
            assert_eq!(ring(re) == px(OUTLINE), restart, "Restart");
            assert_eq!(ring(off) == px(OUTLINE), !restart, "Shut down");
            assert!(cancel.x + cancel.w < re.x && re.x + re.w < off.x && off.x + off.w < bw);
            for (i, &p) in buf.iter().enumerate() {
                let (px_, py) = ((i % w) as u32, (i / w) as u32);
                if !(x..x + bw).contains(&px_) || !(y..y + bh).contains(&py) {
                    assert_eq!(p, 7, "pixel ({px_}, {py}) outside the box");
                }
            }
        }
        // The admin box `privd` asks for keeps its User field fixed.
        let mut buf = vec![7u32; w * h];
        draw(&view(0), &mut text, FORMAT, &mut buf, w, w as u32, h as u32);
        let f = frame(&view(0), w as u32, h as u32);
        let (user, _) = fields(1, f.w);
        assert_eq!(
            buf[(f.y + user.y + 3) as usize * w + (f.x + user.x + 3) as usize],
            px(FACE)
        );
        // Its texts fit the box's column uncut.
        for s in [POWER_ACTION, POWER_REFUSED] {
            assert!(measure(s, BOLD) <= MIN_W - TEXT_X - MARGIN, "{s}");
        }
        // Too small an area: nothing drawn, nothing broken.
        let mut small = vec![0u32; 40 * 10];
        draw_power(&power(false), &mut text, FORMAT, &mut small, 40, 40, 10);
        assert!(small.iter().all(|&p| p == 0));
    }
}
