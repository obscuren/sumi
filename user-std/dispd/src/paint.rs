//! Drawing `dispd`'s trusted screens straight into the framebuffer (phase 9.11 K1): solid
//! fills in the framebuffer's pixel format, and text and masks from `sumi_gfx` blended over
//! what is already there. Shared by the greeter ([`crate::login`]), the admin box
//! ([`crate::adminbox`]) and the consent sheet (`state/consent.rs`), so that all of them look
//! like the desktop's windows (mockups 03 and 13).
use sumi_blit::Format;
use sumi_gfx::{
    Canvas, Color, Format as Alpha,
    text::{Face, Line, Text, layout},
};
use sumi_style::*;

pub(crate) const UI_PX: u8 = FONT_UI_PX as u8;
pub(crate) const MONO_PX: u8 = FONT_MONO_PX as u8;
/// Labels: IBM Plex Sans 13.
pub(crate) const UI: (Face, u8) = (Face::Ui, UI_PX);
/// Titles and emphasis: IBM Plex Sans SemiBold 13.
pub(crate) const TITLE: (Face, u8) = (Face::Title, UI_PX);
/// Field values (decision 10): JetBrains Mono 14.
pub(crate) const MONO: (Face, u8) = (Face::Mono, MONO_PX);

/// The width of `s` laid out in `face` (0 if it cannot be).
pub(crate) fn measure(s: &str, (face, px): (Face, u8)) -> u32 {
    layout(s, face, px, 1).map_or(0, |l| l.width())
}

pub(crate) fn rgb(c: Rgb) -> Color {
    Color::rgb(c)
}

/// Where text sits in its rectangle, left to right.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Centre,
}

/// The framebuffer as the form draws it: solid fills in its pixel format, and text and masks
/// blended over what is already there (read back, blended in `sumi_gfx`'s ARGB and written
/// back in the framebuffer's format, so any channel order works).
pub(crate) struct Page<'a> {
    pub(crate) fb: &'a mut [u32],
    stride: usize,
    width: u32,
    height: u32,
    format: Format,
    text: &'a mut Text,
    scratch: Vec<u32>,
}

impl<'a> Page<'a> {
    /// `None` unless `fb` holds `height` rows of `stride` pixels, `width` of them shown.
    pub(crate) fn new(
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
    pub(crate) fn pixel(&self, c: Rgb) -> u32 {
        self.format.pixel(c.0, c.1, c.2)
    }
    /// The part of the rectangle on the page: (x, y, right, bottom).
    pub(crate) fn clip(&self, x: i32, y: i32, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
        let l = i64::from(x.max(0));
        let t = i64::from(y.max(0));
        let r = (i64::from(x) + i64::from(w)).min(i64::from(self.width));
        let b = (i64::from(y) + i64::from(h)).min(i64::from(self.height));
        (l < r && t < b).then_some((l as u32, t as u32, r as u32, b as u32))
    }
    pub(crate) fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, c: Rgb) {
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
    pub(crate) fn edges(&mut self, x: u32, y: u32, w: u32, h: u32, lead: Rgb, trail: Rgb) {
        if w < 2 || h < 2 {
            return;
        }
        self.rect(x, y, w, 1, lead);
        self.rect(x, y, 1, h, lead);
        self.rect(x, y + h - 1, w, 1, trail);
        self.rect(x + w - 1, y + 1, 1, h - 1, trail);
    }
    /// A raised control (`.raised`): face, light top left, shadow bottom right.
    pub(crate) fn raised(&mut self, x: u32, y: u32, w: u32, h: u32) {
        self.rect(x, y, w, h, FACE);
        self.edges(x, y, w, h, BEVEL_LIGHT, BEVEL_SHADOW);
    }
    /// A sunken well (`.sunken`), filled with `fill` if given.
    pub(crate) fn sunken(&mut self, x: u32, y: u32, w: u32, h: u32, fill: Option<Rgb>) {
        if let Some(c) = fill {
            self.rect(x, y, w, h, c);
        }
        self.edges(x, y, w, h, BEVEL_SHADOW, BEVEL_LIGHT);
    }
    /// Runs `draw` on a canvas over the rectangle's visible part; `draw` gets the offset of
    /// the rectangle's corner from the canvas's (zero or less).
    pub(crate) fn blend(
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
    pub(crate) fn text(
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
    pub(crate) fn mask(&mut self, x: u32, y: u32, w: u32, h: u32, coverage: &[u8], tint: Color) {
        self.blend(x as i32, y as i32, w, h, |c, _, origin| {
            let _ = c.mask(origin, w, h, w as usize, coverage, tint);
        });
    }
    /// Blends `tint` over the rectangle.
    pub(crate) fn tint(&mut self, x: u32, y: u32, w: u32, h: u32, tint: Color) {
        self.blend(x as i32, y as i32, w, h, |c, _, (ox, oy)| {
            c.fill(sumi_gfx::Rect::new(ox, oy, w, h), tint)
        });
    }
    /// The desktop's arrow at (x, y), its hotspot the top left pixel, in the theme's ink
    /// with paper edges (swapped while a button is held, as `windowd` draws it), only on
    /// the rows in `rows`.
    pub(crate) fn arrow(&mut self, (x, y): (u32, u32), held: bool, rows: std::ops::Range<u32>) {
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
pub(crate) fn fitted(s: &str, face: Face, px: u8, w: u32) -> Option<Line> {
    let line = layout(s, face, px, 1).ok()?;
    if line.width() <= w {
        return Some(line);
    }
    let room = w.saturating_sub(layout("…", face, px, 1).ok()?.width());
    layout(&format!("{}…", &s[..line.prefix(room)]), face, px, 1).ok()
}

/// The last characters of `s` that fit `w` in the field face (monospaced: every
/// character takes one cell).
pub(crate) fn tail(s: &str, w: u32) -> &str {
    let cell = layout("M", Face::Mono, MONO_PX, 1).map_or(9, |l| l.width().max(1));
    let n = s.chars().count();
    let keep = (w / cell) as usize;
    match s.char_indices().nth(n.saturating_sub(keep)) {
        Some((i, _)) if n > keep => &s[i..],
        _ => s,
    }
}

impl Page<'_> {
    /// A desktop window's frame (`.win.active`, mockups 03 and 13) at (x, y), `w` × `h`:
    /// outline, inner bevel, face, and the title bar with the seal and `title`. No shadow: a
    /// dialog is redrawn in place, and a blended shadow would darken with each redraw.
    pub(crate) fn window(&mut self, (x, y, w, h): (u32, u32, u32, u32), title: &str) {
        if w < 40 || h < 30 {
            return;
        }
        self.rect(x, y, w, h, OUTLINE);
        self.raised(x + 1, y + 1, w - 2, h - 2);
        self.rect(x + 4, y + 4, w - 8, 22, TITLE_ACTIVE);
        self.rect(x + 11, y + 11, 9, 9, SEAL);
        self.text(
            (x + 27, y + 4, w - 35, 22),
            title,
            TITLE,
            rgb(TITLE_ACTIVE_TEXT),
            Align::Left,
        );
    }
    /// A push button with a centred `label`: raised; `default` adds the theme's 1 px ring
    /// around it (V03-7); `hover` shows it pressed.
    pub(crate) fn button(
        &mut self,
        (x, y, w, h): (u32, u32, u32, u32),
        label: &str,
        default: bool,
        hover: bool,
    ) {
        if default || hover {
            // Saturating: a button at the page's very edge (tiny outputs) loses that side of
            // its ring instead of underflowing.
            let (rx, ry) = (x.saturating_sub(1), y.saturating_sub(1));
            self.edges(rx, ry, w + 1 + (x - rx), h + 1 + (y - ry), OUTLINE, OUTLINE);
        }
        if hover {
            self.sunken(x, y, w, h, Some(FACE_PRESSED));
        } else {
            self.raised(x, y, w, h);
        }
        self.text((x, y, w, h), label, UI, rgb(INK), Align::Centre);
    }
    /// A text field (decision 10: its value in Mono): a sunken well, `fixed` ones face
    /// coloured with dim text (V03-9), the value's tail if it is too long, and a caret after
    /// it if `caret`.
    pub(crate) fn field(
        &mut self,
        (x, y, w, h): (u32, u32, u32, u32),
        value: &str,
        fixed: bool,
        caret: bool,
    ) {
        self.sunken(x, y, w, h, Some(if fixed { FACE } else { PAPER }));
        let room = w.saturating_sub(16);
        let shown = if fixed { value } else { tail(value, room) };
        let drawn = self.text(
            (x + 7, y + 1, room, h.saturating_sub(2)),
            shown,
            MONO,
            rgb(if fixed { INK_DIM } else { INK }),
            Align::Left,
        );
        if caret && !fixed {
            self.rect(x + 7 + drawn, y + 4, 1, h.saturating_sub(8), INK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XRGB: Format = Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    #[test]
    fn a_default_button_at_the_edge_keeps_its_ring_in_the_page() {
        let (w, h) = (40u32, 20u32);
        let mut fb = vec![0u32; (w * h) as usize];
        let mut text = Text::default();
        let mut p = Page::new(&mut fb, w as usize, w, h, XRGB, &mut text).unwrap();
        // At (0, 0) the ring's top and left sides fall off the page; the rest is drawn.
        p.button((0, 0, 30, 15), "OK", true, false);
        let o = XRGB.pixel(OUTLINE.0, OUTLINE.1, OUTLINE.2);
        assert_eq!(fb[15 * w as usize + 10], o, "the ring's bottom edge");
        assert_eq!(fb[5 * w as usize + 30], o, "the ring's right edge");
    }
}
