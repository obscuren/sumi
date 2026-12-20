//! The trusted form writes directly to the claimed framebuffer. It
//! receives a character count only for the password field.
//!
//! Phase 9.11 K1 (V03): the greeter and the lock screen look like the
//! desktop of mockup 03. Labels are IBM Plex Sans 13, titles Plex Sans
//! SemiBold 13 and field values JetBrains Mono 14 (decision 10), drawn by
//! `sumi_gfx`'s text layout. The pointer is the desktop's arrow
//! (`sumi_style::pointer`) in the theme's ink and paper, drawn in software:
//! the cursor plane belongs to the desktop seat and is hidden while the
//! greeter is up (D7k). The bar of the login screen ([`Bar`]) replaces the
//! console status row on F6 while the form is up; it keeps `■ login` as the
//! status row decides it (D8) and shows the keyboard layout that F8 cycles.
use crate::state::{DESKTOP, Form, Mark, Phase, State};
use sumi_blit::Format;
use sumi_gfx::{
    Canvas, Color, Format as Alpha,
    text::{Face, Line, Text, layout},
};
use sumi_style::*;

/// The form's size (mockup 03: 380 × 178 at (770, 600) of 1920 × 1200).
pub const BOX_W: u32 = 380;
pub const BOX_H: u32 = 178;
/// The text column's left edge and width inside the box (16 px padding inside the frame).
const TEXT_X: u32 = 20;
const TEXT_W: u32 = BOX_W - 2 * TEXT_X;
/// Fields, relative to the box: (x, y, w, h).
pub const USER_FIELD: (u32, u32, u32, u32) = (116, 44, 244, 24);
pub const PASSWORD_FIELD: (u32, u32, u32, u32) = (116, 78, 244, 24);
/// The default button (Log in or Unlock), ringed by the theme's outline.
pub const DEFAULT_BUTTON: (u32, u32, u32, u32) = (272, 120, 88, 26);
/// The status line ("Login incorrect", "Checking…"), padded inside the box.
const STATUS_Y: u32 = 150;
const UI_PX: u8 = FONT_UI_PX as u8;
const MONO_PX: u8 = FONT_MONO_PX as u8;
/// The desk hint's colour: `desk_text` at 75 % over the desk, as mockup 03 shows it.
const HINT_ALPHA: u8 = 191;
/// The window shadow: black at 12 %.
const SHADOW_ALPHA: u8 = 31;

/// The box's top left corner on a `width` × `height` screen (the whole framebuffer).
pub fn origin(width: u32, height: u32) -> (u32, u32) {
    (width.saturating_sub(BOX_W) / 2, height / 2)
}

/// What the form shows while the installation needs its first administrator (KuraFS
/// 6M-3b-2): each line fits the form's text column in Plex Sans 13 ([`fits`]).
pub const SETUP_LINES: [&str; 3] = [
    "This new installation needs",
    "its first administrator.",
    "Use console 1: Ctrl+Alt+F1",
];

/// Whether `s` fits the form's text column in the label face, uncut.
pub fn fits(s: &str) -> bool {
    layout(s, Face::Ui, UI_PX, 1).is_ok_and(|l| l.width() <= TEXT_W && l.missing() == 0)
}

/// The lines of the phases that show text instead of fields, top to bottom.
pub fn lines(phase: Phase) -> &'static [&'static str] {
    match phase {
        Phase::Setup => &SETUP_LINES,
        Phase::Waiting => &[
            "Waiting for applications to quit",
            "",
            "Esc to cancel · F for force quit",
        ],
        Phase::ForceConfirm => &[
            "Unsaved changes may be lost.",
            "",
            "Enter to force quit · Esc to wait",
        ],
        Phase::Link => &[
            "Allow window launches until lock?",
            "1–5 to choose one of your consoles",
            "0 to revoke · Esc to cancel",
        ],
        Phase::Linking => &["Updating console access…"],
        Phase::LinkFailed => &["Console unavailable for this user", "Esc to return"],
        Phase::Confirm => &[
            "End your desktop session?",
            "",
            "Enter to log out · Esc to return",
        ],
        _ => &[],
    }
}

/// The title of the box for `form`, before the host name.
fn title(form: &Form<'_>) -> &'static str {
    match form.phase {
        Phase::Setup => "New installation:",
        Phase::Confirm | Phase::Waiting | Phase::ForceConfirm | Phase::Ending => "Log out of",
        Phase::Link | Phase::Linking | Phase::LinkFailed => "Console access on",
        _ if form.locked => "Unlock",
        _ => "Log in to",
    }
}

/// The status line under the fields.
pub fn status(phase: Phase) -> &'static str {
    match phase {
        Phase::Offline => "Waiting for login service",
        Phase::Checking => "Checking…",
        Phase::Locking => "Locking…",
        Phase::Ending => "Logging out…",
        Phase::Refused => "Login incorrect",
        _ => "",
    }
}

/// The layout indicator's text in the bar for a layout name (F8 cycles them).
pub fn layout_label(layout: &str) -> &'static str {
    match layout {
        "us-dvorak" => "US Dvorak",
        _ => "US QWERTY",
    }
}

fn rgb(c: Rgb) -> Color {
    Color::rgb(c)
}

/// Where text sits in its rectangle, left to right.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    Left,
    Centre,
}

/// The framebuffer as the form draws it: solid fills in its pixel format, and text and masks
/// blended over what is already there (read back, blended in `sumi_gfx`'s ARGB and written
/// back in the framebuffer's format, so any channel order works).
struct Page<'a> {
    fb: &'a mut [u32],
    stride: usize,
    width: u32,
    height: u32,
    format: Format,
    text: &'a mut Text,
    scratch: Vec<u32>,
}

impl<'a> Page<'a> {
    /// `None` unless `fb` holds `height` rows of `stride` pixels, `width` of them shown.
    fn new(
        fb: &'a mut [u32],
        stride: usize,
        width: u32,
        height: u32,
        format: Format,
        text: &'a mut Text,
    ) -> Option<Self> {
        if width == 0
            || height == 0
            || stride < width as usize
            || fb.len() / stride < height as usize
        {
            return None;
        }
        Some(Self {
            fb,
            stride,
            width,
            height,
            format,
            text,
            scratch: Vec::new(),
        })
    }
    fn pixel(&self, c: Rgb) -> u32 {
        self.format.pixel(c.0, c.1, c.2)
    }
    /// The part of the rectangle on the page: (x, y, right, bottom).
    fn clip(&self, x: i32, y: i32, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
        let l = i64::from(x.max(0));
        let t = i64::from(y.max(0));
        let r = (i64::from(x) + i64::from(w)).min(i64::from(self.width));
        let b = (i64::from(y) + i64::from(h)).min(i64::from(self.height));
        (l < r && t < b).then_some((l as u32, t as u32, r as u32, b as u32))
    }
    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, c: Rgb) {
        let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) else {
            return;
        };
        let Some((l, t, r, b)) = self.clip(x, y, w, h) else {
            return;
        };
        let p = self.pixel(c);
        for row in t..b {
            let i = row as usize * self.stride;
            self.fb[i + l as usize..i + r as usize].fill(p);
        }
    }
    /// One pixel wide edges: `lead` top and left, `trail` bottom and right.
    fn edges(&mut self, x: u32, y: u32, w: u32, h: u32, lead: Rgb, trail: Rgb) {
        if w < 2 || h < 2 {
            return;
        }
        self.rect(x, y, w, 1, lead);
        self.rect(x, y, 1, h, lead);
        self.rect(x, y + h - 1, w, 1, trail);
        self.rect(x + w - 1, y + 1, 1, h - 1, trail);
    }
    /// A raised control (`.raised`): face, light top left, shadow bottom right.
    fn raised(&mut self, x: u32, y: u32, w: u32, h: u32) {
        self.rect(x, y, w, h, FACE);
        self.edges(x, y, w, h, BEVEL_LIGHT, BEVEL_SHADOW);
    }
    /// A sunken well (`.sunken`), filled with `fill` if given.
    fn sunken(&mut self, x: u32, y: u32, w: u32, h: u32, fill: Option<Rgb>) {
        if let Some(c) = fill {
            self.rect(x, y, w, h, c);
        }
        self.edges(x, y, w, h, BEVEL_SHADOW, BEVEL_LIGHT);
    }
    /// Runs `draw` on a canvas over the rectangle's visible part; `draw` gets the offset of
    /// the rectangle's corner from the canvas's (zero or less).
    fn blend(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        draw: impl FnOnce(&mut Canvas<'_>, &mut Text, (i32, i32)),
    ) {
        let Some((l, t, r, b)) = self.clip(x, y, w, h) else {
            return;
        };
        let cw = (r - l) as usize;
        let f = self.format;
        let channel = |p: u32, shift: u8| (p >> shift) & 0xff;
        self.scratch.clear();
        for row in t..b {
            let i = row as usize * self.stride;
            self.scratch
                .extend(self.fb[i + l as usize..i + r as usize].iter().map(|&p| {
                    0xff00_0000
                        | channel(p, f.red_shift) << 16
                        | channel(p, f.green_shift) << 8
                        | channel(p, f.blue_shift)
                }));
        }
        let Ok(mut canvas) = Canvas::new(&mut self.scratch, cw as u32, b - t, cw, 1, Alpha::Opaque)
        else {
            return;
        };
        draw(&mut canvas, self.text, (x - l as i32, y - t as i32));
        for (n, row) in (t..b).enumerate() {
            let i = row as usize * self.stride + l as usize;
            for (d, &s) in self.fb[i..i + cw]
                .iter_mut()
                .zip(&self.scratch[n * cw..(n + 1) * cw])
            {
                *d = f.pixel((s >> 16) as u8, (s >> 8) as u8, s as u8);
            }
        }
    }
    /// Draws `s` in `face` inside the rectangle, centred top to bottom, cut with `…` if it
    /// is too wide. Returns the drawn line's width.
    fn text(
        &mut self,
        (x, y, w, h): (u32, u32, u32, u32),
        s: &str,
        (face, px): (Face, u8),
        tint: Color,
        align: Align,
    ) -> u32 {
        let Some(line) = fitted(s, face, px, w) else {
            return 0;
        };
        let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) else {
            return 0;
        };
        let dx = match align {
            Align::Left => 0,
            Align::Centre => w.saturating_sub(line.width()) / 2,
        } as i32;
        let dy = (h as i32 - line.height() as i32) / 2;
        let width = line.width();
        self.blend(x, y, w, h, |c, text, (ox, oy)| {
            let _ = text.draw(c, (ox + dx, oy + dy), &line, tint);
        });
        width
    }
    /// Blends a `w` × `h` coverage mask in `tint` at (x, y).
    fn mask(&mut self, x: u32, y: u32, w: u32, h: u32, coverage: &[u8], tint: Color) {
        self.blend(x as i32, y as i32, w, h, |c, _, origin| {
            let _ = c.mask(origin, w, h, w as usize, coverage, tint);
        });
    }
    /// Blends `tint` over the rectangle.
    fn tint(&mut self, x: u32, y: u32, w: u32, h: u32, tint: Color) {
        self.blend(x as i32, y as i32, w, h, |c, _, (ox, oy)| {
            c.fill(sumi_gfx::Rect::new(ox, oy, w, h), tint)
        });
    }
    /// The desktop's arrow at (x, y), its hotspot the top left pixel, in the theme's ink
    /// with paper edges (swapped while a button is held, as `windowd` draws it), only on
    /// the rows in `rows`.
    fn arrow(&mut self, (x, y): (u32, u32), held: bool, rows: std::ops::Range<u32>) {
        let (ink, paper) = if held { (PAPER, INK) } else { (INK, PAPER) };
        let (ink, paper) = (self.pixel(ink), self.pixel(paper));
        for dy in 0..pointer::HEIGHT {
            let py = y.saturating_add(dy);
            if !rows.contains(&py) || py >= self.height {
                continue;
            }
            for dx in 0..pointer::WIDTH {
                let px = x.saturating_add(dx);
                if px >= self.width {
                    break;
                }
                if let Some(on) = pointer::sample(false, dx as u8, dy as u8) {
                    self.fb[py as usize * self.stride + px as usize] = if on { ink } else { paper };
                }
            }
        }
    }
}

/// `s` laid out in `face`, cut at a grapheme with `…` to fit `w`.
fn fitted(s: &str, face: Face, px: u8, w: u32) -> Option<Line> {
    let line = layout(s, face, px, 1).ok()?;
    if line.width() <= w {
        return Some(line);
    }
    let room = w.saturating_sub(layout("…", face, px, 1).ok()?.width());
    layout(&format!("{}…", &s[..line.prefix(room)]), face, px, 1).ok()
}

/// The last characters of `s` that fit `w` in the field face (monospaced: every
/// character takes one cell).
fn tail(s: &str, w: u32) -> &str {
    let cell = layout("M", Face::Mono, MONO_PX, 1).map_or(9, |l| l.width().max(1));
    let n = s.chars().count();
    let keep = (w / cell) as usize;
    match s.char_indices().nth(n.saturating_sub(keep)) {
        Some((i, _)) if n > keep => &s[i..],
        _ => s,
    }
}

/// Coverage of the 16 px ensō of the desktop design without its seal, as the desktop bar
/// draws it (a copy of `sumi-shell`'s, `paint.rs`).
const ENSO: [u8; 256] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 85, 85, 85, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 85, 170, 255, 255, 255, 255, 255, 170, 0, 0, 0, 0, 0, 0, 0, 85, 255, 255, 255, 255,
    170, 170, 255, 255, 255, 0, 0, 0, 0, 0, 0, 255, 255, 255, 170, 0, 0, 0, 0, 170, 255, 170, 0, 0,
    0, 0, 170, 255, 255, 85, 0, 0, 0, 0, 0, 0, 170, 255, 85, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0,
    0, 0, 0, 255, 170, 0, 0, 0, 255, 255, 170, 0, 0, 0, 0, 0, 0, 0, 0, 170, 170, 0, 0, 0, 255, 255,
    170, 0, 0, 0, 0, 0, 0, 0, 0, 170, 170, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 170, 85,
    0, 0, 0, 170, 255, 255, 85, 0, 0, 0, 0, 0, 0, 85, 255, 0, 0, 0, 0, 0, 170, 170, 0, 0, 0, 0, 0,
    0, 0, 170, 85, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 85, 170, 85, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

const UI: (Face, u8) = (Face::Ui, UI_PX);
const TITLE: (Face, u8) = (Face::Title, UI_PX);
const MONO: (Face, u8) = (Face::Mono, MONO_PX);

/// Draws the protected form for `form` over the whole `width` × `height` screen. The desk
/// colour covers the bar's band at the bottom too; the caller then draws the bar there with
/// [`draw_bar`]. `false` (nothing drawn) if the screen is too small or `fb` does not hold it.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    form: &Form<'_>,
    host: &str,
    text: &mut Text,
    format: Format,
    fb: &mut [u32],
    stride: usize,
    width: u32,
    height: u32,
) -> bool {
    if width < 420 || height < 500 {
        return false;
    }
    let Some(mut p) = Page::new(fb, stride, width, height, format, text) else {
        return false;
    };
    p.rect(0, 0, width, height, DESK);
    sumi_fbcon::Surface {
        pixels: p.fb,
        width: width as usize,
        height: height as usize,
        stride,
        format: sumi_fbcon::PixelFormat {
            red_shift: format.red_shift,
            green_shift: format.green_shift,
            blue_shift: format.blue_shift,
        },
    }
    .logo();
    let (x, y) = origin(width, height);
    // The frame (`.win.active`): shadow, outline, inner bevel, face, title bar.
    p.tint(
        x + 3,
        y + 3,
        BOX_W,
        BOX_H,
        Color::rgba(0, 0, 0, SHADOW_ALPHA),
    );
    p.rect(x, y, BOX_W, BOX_H, OUTLINE);
    p.raised(x + 1, y + 1, BOX_W - 2, BOX_H - 2);
    p.rect(x + 4, y + 4, BOX_W - 8, 22, TITLE_ACTIVE);
    p.rect(x + 11, y + 11, 9, 9, SEAL);
    p.text(
        (x + 27, y + 4, BOX_W - 35, 22),
        &format!("{} {host}", title(form)),
        TITLE,
        rgb(TITLE_ACTIVE_TEXT),
        Align::Left,
    );
    let body = lines(form.phase);
    if !body.is_empty() {
        for (i, s) in body.iter().enumerate() {
            let top = y + 44 + 24 * i as u32;
            p.text((x + TEXT_X, top, TEXT_W, 20), s, UI, rgb(INK), Align::Left);
        }
    } else {
        let entry = matches!(form.phase, Phase::Entry | Phase::Refused);
        for (i, (label, (fx, fy, fw, fh))) in [("User", USER_FIELD), ("Password", PASSWORD_FIELD)]
            .into_iter()
            .enumerate()
        {
            let (fx, fy) = (x + fx, y + fy);
            p.text(
                (x + TEXT_X, fy, fx - x - TEXT_X, fh),
                label,
                UI,
                rgb(INK),
                Align::Left,
            );
            // V03-9: the locked user's name is fixed: a face-coloured well, dim text, no caret.
            let fixed = i == 0 && form.locked;
            p.sunken(fx, fy, fw, fh, Some(if fixed { FACE } else { PAPER }));
            let room = fw - 16;
            let dots;
            let value = if i == 0 {
                tail(form.name, room)
            } else {
                dots = "•".repeat(form.dots.min(64));
                tail(&dots, room)
            };
            let drawn = p.text(
                (fx + 7, fy + 1, room, fh - 2),
                value,
                MONO,
                rgb(if fixed { INK_DIM } else { INK }),
                Align::Left,
            );
            if entry && form.password == (i == 1) && !fixed {
                p.rect(fx + 7 + drawn, fy + 4, 1, fh - 8, INK);
            }
        }
        p.text(
            (x + TEXT_X, y + STATUS_Y, TEXT_W, 20),
            status(form.phase),
            UI,
            rgb(INK),
            Align::Left,
        );
        if entry {
            // V03-7: the default button is ringed by the theme's 1 px outline. The slot to
            // its left stays empty until Shut down… (V03-3) is built.
            let (bx, by, bw, bh) = DEFAULT_BUTTON;
            let (bx, by) = (x + bx, y + by);
            p.edges(bx - 1, by - 1, bw + 2, bh + 2, OUTLINE, OUTLINE);
            p.raised(bx, by, bw, bh);
            p.text(
                (bx, by, bw, bh),
                if form.locked { "Unlock" } else { "Log in" },
                UI,
                rgb(INK),
                Align::Centre,
            );
        }
    }
    // V03-8: the desk hint in Plex, in the mockup's dim colour (`.hint`, 52 px from the
    // bottom of the screen).
    let bar = BAR_HEIGHT_PX as u32;
    p.text(
        (0, height.saturating_sub(bar + 22 + 17), width, 17),
        "Ctrl+Alt+F1–F5 or Super+F1–F5 for text consoles",
        UI,
        Color::rgba(DESK_TEXT.0, DESK_TEXT.1, DESK_TEXT.2, HINT_ALPHA),
        Align::Centre,
    );
    if let Some(at) = form.pointer {
        p.arrow(at, form.held, 0..height.saturating_sub(bar));
    }
    true
}

/// The bar of the login screen (V03-1, V03-5): the desktop bar's look, drawn by `dispd`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bar<'a> {
    pub host: &'a str,
    /// `■ login`, exactly when the status row would show it (D8).
    pub login: bool,
    /// The keyboard layout's name (F8 cycles it).
    pub layout: &'static str,
    /// The locked session's user, empty before login.
    pub user: &'a str,
    pub clock: &'a str,
    /// A scheduled power action's countdown and its colour.
    pub notice: Option<(String, Rgb)>,
    /// The greeter's pointer and whether a button is held, redrawn over the band.
    pub pointer: Option<((u32, u32), bool)>,
}

impl<'a> Bar<'a> {
    /// The bar for `state` while the protected form is up on F6 in front, else `None`
    /// (consoles and the open desktop keep their own rows).
    pub fn of(state: &'a State, host: &'a str, clock: &'a str) -> Option<Bar<'a>> {
        if state.front() != DESKTOP {
            return None;
        }
        let g = state.greeter()?;
        Some(Bar {
            host,
            login: state.mark(DESKTOP) == Mark::Login,
            layout: g.layout,
            user: state.user(DESKTOP),
            clock,
            notice: None,
            pointer: g.pointer.map(|p| (p, g.held)),
        })
    }
    /// The left part as text.
    pub fn left_text(&self) -> String {
        let mut s = format!("Sumi · {}", self.host);
        if self.login {
            s.push_str("  ■ login");
        }
        s
    }
    /// The layout indicator's text.
    pub fn layout_text(&self) -> String {
        format!("F8 {}", layout_label(self.layout))
    }
    /// The date box's text.
    pub fn clock_text(&self) -> String {
        if self.user.is_empty() {
            self.clock.to_string()
        } else {
            format!("{} · {}", self.user, self.clock)
        }
    }
}

/// Draws `bar` across the `BAR_HEIGHT_PX` rows of `fb` from row `top`, `width` pixels wide,
/// then the pointer's part on those rows. Nothing outside the band is touched.
pub fn draw_bar(
    bar: &Bar<'_>,
    text: &mut Text,
    format: Format,
    fb: &mut [u32],
    stride: usize,
    width: u32,
    top: u32,
) {
    let band = BAR_HEIGHT_PX as u32;
    let stride_px = stride.max(1);
    let height = (fb.len() / stride_px).min(top as usize + band as usize) as u32;
    let width = width.min(stride as u32);
    if top >= height {
        return;
    }
    let Some(mut p) = Page::new(fb, stride, width, height, format, text) else {
        return;
    };
    p.rect(0, top, width, band, FACE);
    p.rect(0, top + 1, width, 1, BEVEL_LIGHT);
    // The start button's look (flat, as on the greeter of mockup 03): ensō, seal, name.
    p.mask(12, top + 7, 16, 16, &ENSO, rgb(INK));
    p.rect(26, top + 21, 2, 2, SEAL);
    let half = width / 2;
    let w = p.text(
        (34, top + 4, half.saturating_sub(34), 22),
        &format!("Sumi · {}", bar.host),
        TITLE,
        rgb(INK),
        Align::Left,
    );
    if bar.login {
        let x = 34 + w + 18;
        p.rect(x, top + 11, 9, 9, SEAL);
        p.text(
            (x + 15, top + 4, 60, 22),
            "login",
            UI,
            rgb(INK),
            Align::Left,
        );
    }
    // Right to left: the sunken date box, the layout indicator, a countdown.
    let measure = |s: &str| layout(s, Face::Ui, UI_PX, 1).map_or(0, |l| l.width());
    let clock = bar.clock_text();
    let cw = measure(&clock) + 20;
    let cx = width.saturating_sub(4 + cw);
    p.sunken(cx, top + 4, cw, 22, None);
    p.text(
        (cx + 6, top + 4, cw.saturating_sub(12), 22),
        &clock,
        UI,
        rgb(INK),
        Align::Centre,
    );
    let key = measure("F8");
    let label = layout_label(bar.layout);
    let lw = key + 6 + measure(label) + 16;
    let lx = cx.saturating_sub(4 + lw);
    p.sunken(lx, top + 4, lw, 22, None);
    p.text(
        (lx + 8, top + 4, key, 22),
        "F8",
        UI,
        rgb(INK_DIM),
        Align::Left,
    );
    p.text(
        (lx + 14 + key, top + 4, lw - key - 22, 22),
        label,
        UI,
        rgb(INK),
        Align::Left,
    );
    let end = lx.saturating_sub(10);
    if let Some((notice, colour)) = &bar.notice {
        let nw = measure(notice).min(end.saturating_sub(half));
        p.text(
            (end - nw, top + 4, nw, 22),
            notice,
            UI,
            rgb(*colour),
            Align::Left,
        );
    }
    if let Some((at, held)) = bar.pointer {
        p.arrow(at, held, top..top + band);
    }
}

#[cfg(test)]
mod tests;
