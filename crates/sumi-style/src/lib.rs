//! Sumi's visual constants: the default "Sumi" theme (design spec §5.2, §5.3). Colors, fonts and
//! metrics live here and nowhere else; everything else draws with these roles.
#![no_std]

#[cfg(test)]
extern crate std;

pub mod admin_box;
pub mod pointer;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

// --- Colour roles -------------------------------------------------------------------------------

/// Desktop background, graphical boot background.
pub const DESK: Rgb = Rgb(0x8F, 0x8E, 0x89);
/// Text drawn directly on [`DESK`].
pub const DESK_TEXT: Rgb = Rgb(0x1F, 0x1F, 0x1E);
/// Window frames, bar, menus, buttons, console status row.
pub const FACE: Rgb = Rgb(0xC9, 0xC8, 0xC3);
/// Pressed or toggled buttons.
pub const FACE_PRESSED: Rgb = Rgb(0xBD, 0xBC, 0xB7);
/// Top-left edge of raised things, bottom-right edge of sunken things.
pub const BEVEL_LIGHT: Rgb = Rgb(0xE4, 0xE3, 0xDE);
/// Bottom-right edge of raised things, top-left edge of sunken things.
pub const BEVEL_SHADOW: Rgb = Rgb(0x8C, 0x8B, 0x86);
/// 1-px outline around windows and menus, default-button ring.
pub const OUTLINE: Rgb = Rgb(0x5E, 0x5E, 0x5A);
/// Flat window shadow, drawn at [`SHADOW_ALPHA`] and offset by [`SHADOW_OFFSET_PX`].
pub const SHADOW: Rgb = Rgb(0x00, 0x00, 0x00);
/// Opacity of [`SHADOW`]: 12 % of 255.
pub const SHADOW_ALPHA: u8 = 31;
/// Active window's title bar.
pub const TITLE_ACTIVE: Rgb = Rgb(0x4A, 0x4A, 0x47);
/// Text on [`TITLE_ACTIVE`].
pub const TITLE_ACTIVE_TEXT: Rgb = Rgb(0xEC, 0xEB, 0xE6);
/// Other windows' title bars.
pub const TITLE_INACTIVE: Rgb = Rgb(0xB3, 0xB2, 0xAD);
/// Text on [`TITLE_INACTIVE`].
pub const TITLE_INACTIVE_TEXT: Rgb = Rgb(0x55, 0x55, 0x4F);
/// Content areas: documents, lists, text fields.
pub const PAPER: Rgb = Rgb(0xD8, 0xD7, 0xD2);
/// A sheet over the desktop, and a field in it that has no box of its own (mockup 23).
pub const SHEET: Rgb = Rgb(0xE4, 0xE3, 0xDE);
/// A box to type in on a [`SHEET`] (mockup 23).
pub const WELL: Rgb = Rgb(0xF3, 0xF2, 0xEE);
/// Text on [`FACE`], [`PAPER`], [`SHEET`] and [`WELL`].
pub const INK: Rgb = Rgb(0x26, 0x26, 0x24);
/// Secondary text, menu shortcuts, disabled items (on [`FACE`] and [`PAPER`]). Spec #6B6A65,
/// darkened for contrast.
pub const INK_DIM: Rgb = Rgb(0x55, 0x54, 0x50);
/// Selected list items, highlighted menu items.
pub const SELECTION: Rgb = Rgb(0x4A, 0x4A, 0x47);
/// Text on [`SELECTION`].
pub const SELECTION_TEXT: Rgb = Rgb(0xEC, 0xEB, 0xE6);
/// The one accent: active title bar mark, the Sumi button, the logo. Never for errors.
pub const SEAL: Rgb = Rgb(0xB8, 0x43, 0x2E);
/// "ok" status word in windows (on [`FACE`] and [`PAPER`]). Spec #3F6B2E, darkened for contrast.
pub const STATUS_OK: Rgb = Rgb(0x37, 0x5D, 0x28);
/// Warning status word in windows (on [`FACE`] and [`PAPER`]). Spec #7A5A12, darkened for
/// contrast.
pub const STATUS_WARN: Rgb = Rgb(0x6B, 0x4F, 0x10);
/// Error status word in windows (on [`FACE`] and [`PAPER`]). Spec #A3352A, darkened for
/// contrast.
pub const STATUS_ERROR: Rgb = Rgb(0x97, 0x31, 0x27);
/// Terminal background, consoles, boot log.
pub const TERM_BG: Rgb = Rgb(0x32, 0x33, 0x32);
/// Terminal default text.
pub const TERM_FG: Rgb = Rgb(0xD3, 0xD2, 0xCD);
/// Terminal cursor.
pub const TERM_CURSOR: Rgb = Rgb(0xD3, 0xD2, 0xCD);
/// Selected text in terminals.
pub const TERM_SELECTION: Rgb = Rgb(0x5A, 0x5B, 0x59);

/// The 16 basic terminal colours: 0–7 normal (black, red, green, yellow, blue, magenta, cyan,
/// white), 8–15 bright. 8 (bright black) is also the boot log's dim time column.
pub const ANSI: [Rgb; 16] = [
    Rgb(0x1E, 0x1F, 0x1E),
    Rgb(0xE1, 0x7F, 0x6C), // spec #E07A66, lightened for contrast
    Rgb(0x9C, 0xBF, 0x84),
    Rgb(0xD9, 0xB4, 0x60),
    Rgb(0x8F, 0xAA, 0xCC),
    Rgb(0xC3, 0x92, 0xB4),
    Rgb(0x87, 0xBD, 0xB5),
    Rgb(0xD3, 0xD2, 0xCD),
    Rgb(0x85, 0x85, 0x7F),
    Rgb(0xF0, 0x9A, 0x86),
    Rgb(0xB6, 0xD6, 0x9F),
    Rgb(0xED, 0xCB, 0x7E),
    Rgb(0xAF, 0xC5, 0xE2),
    Rgb(0xD9, 0xAE, 0xD0),
    Rgb(0xA6, 0xD4, 0xCD),
    Rgb(0xEC, 0xEB, 0xE6),
];

// --- Fonts (§5.3) -------------------------------------------------------------------------------

/// `font_mono` size: terminals, consoles, boot log, code (JetBrains Mono Regular).
pub const FONT_MONO_PX: f32 = 14.0;
/// `font_ui` size: titles, menus, buttons, labels (IBM Plex Sans).
pub const FONT_UI_PX: f32 = 13.0;
/// Size of `font_ui` for a text to read, such as an answer of the assistant (mockup 23).
pub const FONT_READING_PX: f32 = 18.0;
/// How high its lines are, in sizes of its letters.
pub const READING_LINE_HEIGHT: f32 = 1.55;

// --- Metrics, in pixels -------------------------------------------------------------------------

/// Width of a raised or sunken edge.
pub const BEVEL_PX: usize = 1;
/// Outline around every window.
pub const WINDOW_OUTLINE_PX: usize = 1;
/// Window frame: outline plus face.
pub const WINDOW_FRAME_PX: usize = 4;
/// Offset of the flat window shadow, right and down.
pub const SHADOW_OFFSET_PX: usize = 3;
pub const TITLE_BAR_HEIGHT_PX: usize = 22;
pub const BAR_HEIGHT_PX: usize = 30;
pub const BAR_BUTTON_HEIGHT_PX: usize = 22;
pub const MENU_ITEM_HEIGHT_PX: usize = 22;
/// Base spacing unit; other gaps are multiples of it.
pub const SPACING_PX: usize = 4;
/// Height of a field with labels in it, if all has room on one line (mockup 23).
pub const FIELD_ROW_PX: usize = 38;
/// Height of a label in a field (mockup 23).
pub const CHIP_HEIGHT_PX: usize = 26;
/// Between two labels in a field, beside and below each other (mockup 23).
pub const CHIP_GAP_PX: usize = 7;
/// Inner padding of terminal windows.
pub const TERM_PADDING_PX: usize = 8;
/// Left and right padding of the full-screen boot log (mockup 02).
pub const BOOT_LOG_PADDING_X_PX: usize = 32;
/// Top and bottom padding of the full-screen boot log (mockup 02).
pub const BOOT_LOG_PADDING_Y_PX: usize = 24;

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// WCAG 2 relative luminance.
    fn luminance(c: Rgb) -> f64 {
        let lin = |v: u8| {
            let s = v as f64 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
    }

    /// WCAG 2 contrast ratio, 1.0 ..= 21.0.
    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn contrast_matches_wcag_reference_points() {
        assert!((contrast(Rgb(0, 0, 0), Rgb(255, 255, 255)) - 21.0).abs() < 1e-9);
        assert!((contrast(Rgb(9, 9, 9), Rgb(9, 9, 9)) - 1.0).abs() < 1e-9);
        // #777777 on white is the well-known 4.48:1.
        assert!((contrast(Rgb(0x77, 0x77, 0x77), Rgb(255, 255, 255)) - 4.48).abs() < 0.01);
    }

    /// §5.2 rule: every text role reaches 4.5:1 on the background it is drawn on, except
    /// `title_inactive_text` (3:1).
    #[test]
    fn text_roles_meet_contrast() {
        let pairs: &[(&str, Rgb, Rgb, f64)] = &[
            ("desk_text on desk", DESK_TEXT, DESK, 4.5),
            ("ink on face", INK, FACE, 4.5),
            ("ink on paper", INK, PAPER, 4.5),
            ("ink on sheet", INK, SHEET, 4.5),
            ("ink on well", INK, WELL, 4.5),
            (
                "title_inactive_text on sheet",
                TITLE_INACTIVE_TEXT,
                SHEET,
                4.5,
            ),
            (
                "title_inactive_text on well",
                TITLE_INACTIVE_TEXT,
                WELL,
                4.5,
            ),
            ("ink on face_pressed", INK, FACE_PRESSED, 4.5),
            ("ink_dim on face", INK_DIM, FACE, 4.5),
            ("ink on a marked label", INK, TITLE_INACTIVE, 4.5),
            ("ink_dim on paper", INK_DIM, PAPER, 4.5),
            ("title_active_text", TITLE_ACTIVE_TEXT, TITLE_ACTIVE, 4.5),
            (
                "title_inactive_text",
                TITLE_INACTIVE_TEXT,
                TITLE_INACTIVE,
                3.0,
            ),
            ("selection_text", SELECTION_TEXT, SELECTION, 4.5),
            ("status ok on paper", STATUS_OK, PAPER, 4.5),
            ("status ok on face", STATUS_OK, FACE, 4.5),
            ("status warn on paper", STATUS_WARN, PAPER, 4.5),
            ("status warn on face", STATUS_WARN, FACE, 4.5),
            ("status error on paper", STATUS_ERROR, PAPER, 4.5),
            ("status error on face", STATUS_ERROR, FACE, 4.5),
            ("term_fg on term_bg", TERM_FG, TERM_BG, 4.5),
        ];
        let failures: Vec<_> = pairs
            .iter()
            .map(|&(name, fg, bg, min)| (name, contrast(fg, bg), min))
            .filter(|&(_, ratio, min)| ratio < min)
            .collect();
        assert!(failures.is_empty(), "below minimum: {failures:.2?}");
    }

    /// Terminal colours on `term_bg`: 1–7 and 9–15 reach 4.5:1; 8 (the boot log's dim time
    /// column) 3:1; 0 (black) is exempt.
    #[test]
    fn terminal_colours_meet_contrast() {
        let failures: Vec<_> = ANSI
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, &c)| (i, contrast(c, TERM_BG), if i == 8 { 3.0 } else { 4.5 }))
            .filter(|&(_, ratio, min)| ratio < min)
            .collect();
        assert!(failures.is_empty(), "below minimum: {failures:.2?}");
    }

    #[test]
    fn never_pure_black_or_white_text() {
        for c in [
            DESK_TEXT,
            INK,
            INK_DIM,
            TITLE_ACTIVE_TEXT,
            SELECTION_TEXT,
            TERM_FG,
        ]
        .iter()
        .chain(ANSI.iter())
        {
            assert!(*c != Rgb(0, 0, 0) && *c != Rgb(255, 255, 255), "{c:?}");
        }
    }

    #[test]
    fn shadow_alpha_is_twelve_percent() {
        assert_eq!(SHADOW_ALPHA, (255.0f64 * 0.12).round() as u8);
    }
}
