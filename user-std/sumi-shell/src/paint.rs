use super::*;
use sumi_gfx::{
    Canvas, Color, Format,
    appearance::Theme,
    text::{Error, Face, Text, layout_primary},
};
// Coverage from the 16 px ensō in the desktop design, without its seal.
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

// Matching uses the same lowercase strings as Launcher::filter. Map back
// by scalar count because lowercase can expand a character (e.g. İ).
fn matched_bytes(name: &str, query: &str) -> Option<std::ops::Range<usize>> {
    if query.is_empty() {
        return None;
    }
    let lower = name.to_lowercase();
    let offset = lower.find(query)?;
    let first = lower[..offset].chars().count();
    let limit = first + query.chars().count();
    let mut chars = 0;
    let mut start = 0;
    for (i, ch) in name.char_indices() {
        if chars <= first {
            start = i;
        }
        chars += ch.to_lowercase().count();
        if chars >= limit {
            return Some(start..i + ch.len_utf8());
        }
    }
    None
}

struct Brush<'a, 'p> {
    canvas: Canvas<'p>,
    text: &'a mut Text,
    theme: &'a Theme,
}
impl Brush<'_, '_> {
    fn field(&mut self, rect: Rect, down: bool, pressed: bool) {
        let t = self.theme;
        let (light, shadow) = (Color::rgb(t.light), Color::rgb(t.shadow));
        self.canvas
            .fill(rect, Color::rgb(if pressed { t.pressed } else { t.face }));
        if down {
            self.canvas.bevel(rect, shadow, light)
        } else {
            self.canvas.bevel(rect, light, shadow)
        }
    }
    fn label(
        &mut self,
        r: Rect,
        s: &str,
        bold: bool,
        center: bool,
        invert: bool,
    ) -> Result<(), Error> {
        let face = if bold { Face::Title } else { Face::Ui };
        self.draw_label(r, s, face, center, invert, None)
    }
    fn draw_label(
        &mut self,
        r: Rect,
        s: &str,
        face: Face,
        center: bool,
        invert: bool,
        emphasis: Option<std::ops::Range<usize>>,
    ) -> Result<(), Error> {
        let shape = |s| layout_primary(s, face, self.theme.ui_size, 1);
        let mut line = shape(s)?;
        let mut visible = s.len();
        if line.width() > r.w {
            let available = r.w.saturating_sub(shape("…")?.width());
            visible = line.prefix(available);
            line = shape(&format!("{}…", &s[..visible]))?;
        }
        let x = r.x
            + if center {
                r.w.saturating_sub(line.width()) as i32 / 2
            } else {
                0
            };
        let y = r.y + (r.h as i32 - line.height() as i32) / 2;
        let color = Color::rgb(if invert {
            self.theme.paper
        } else {
            self.theme.ink
        });
        self.canvas.with_clip(r, |c| {
            self.text.draw(c, (x, y), &line, color)?;
            if let Some(span) = emphasis.filter(|m| m.start < visible) {
                // Use the painted line's grapheme boundaries, including for
                // a partial cluster match. Keep the ellipsis unmarked.
                let edge = |byte| {
                    (0..=line.width())
                        .find(|&w| line.prefix(w) >= byte)
                        .unwrap_or(line.width())
                };
                let first_end = edge(span.start + 1);
                let before = line.prefix(first_end.saturating_sub(1));
                let left = edge(before);
                let right = edge(span.end.min(visible));
                c.fill(
                    Rect::new(
                        x + left as i32,
                        y + line.baseline() as i32 + 2,
                        right - left,
                        1,
                    ),
                    color,
                );
            }
            Ok(())
        })
    }
}

impl Tray {
    pub fn paint(&self, pixels: &mut [u32], text: &mut Text, theme: &Theme) -> Result<(), Error> {
        let mut canvas = Canvas::new(
            pixels,
            TRAY_WIDTH,
            HEIGHT,
            TRAY_WIDTH as usize,
            1,
            Format::Opaque,
        )
        .map_err(|_| Error::Mask)?;
        let rgb = Color::rgb;
        canvas.clear(rgb(theme.face));
        canvas.fill(Rect::new(0, 1, TRAY_WIDTH, 1), rgb(theme.light));
        let mut b = Brush {
            canvas,
            text,
            theme,
        };
        let width = self.width();
        if width == 0 {
            return Ok(());
        }
        let left = (TRAY_WIDTH - width) as i32;
        b.field(Rect::new(left, 4, width, 22), true, false);
        if let Some(p) = &self.notice {
            let v = &p.notice;
            let name = format!("{} · {}", p.source, v.title);
            b.label(Rect::new(6, 4, 148, 19), &name, true, false, false)?;
            if let Some(progress) = v.progress {
                let n = 148 * u32::from(progress) / 100;
                b.canvas.fill(Rect::new(6, 22, n, 2), rgb(theme.seal));
            }
            return Ok(());
        }
        if self.quiet {
            b.canvas.fill(Rect::new(155, 6, 2, 18), rgb(theme.ink));
        }
        if let Some((quit, open, label)) = self.context() {
            let activate = Rect::new(open, 4, 52, 22);
            let close = Rect::new(quit, 4, 26, 22);
            let start = if open == 2 { 54 } else { 2 };
            let caption = if quit - start >= 52 { start } else { quit + 26 };
            b.label(Rect::new(caption, 4, 52, 22), label, false, true, false)?;
            b.field(close, false, false);
            b.label(close, "×", true, true, false)?;
            b.field(activate, false, false);
            b.label(activate, "Open", false, true, false)?;
            return Ok(());
        }
        for (i, (token, item)) in self.rows.iter().enumerate() {
            if self.hover.is_some() && self.hover != Some(*token) {
                continue;
            }
            let x = self.first_icon() + 7 + 26 * i as i32;
            for (dy, mask) in item.icon.iter().enumerate() {
                for dx in 0..12 {
                    if mask & (1 << (11 - dx)) != 0 {
                        b.canvas
                            .fill(Rect::new(x + dx, 9 + dy as i32, 1, 1), rgb(theme.ink));
                    }
                }
            }
            if self.hover == Some(*token) {
                let (left, width) = if x < 80 {
                    (x + 20, (134 - x) as u32)
                } else {
                    (6, (x - 14) as u32)
                };
                b.label(
                    Rect::new(left, 5, width, 20),
                    &item.label,
                    false,
                    false,
                    false,
                )?;
            }
        }
        Ok(())
    }
}
impl Launcher {
    pub fn paint(&self, pixels: &mut [u32], text: &mut Text, theme: &Theme) -> Result<(), Error> {
        let (w, h) = (Self::WIDTH, Self::HEIGHT);
        let canvas =
            Canvas::new(pixels, w, h, w as usize, 1, Format::Opaque).map_err(|_| Error::Mask)?;
        let mut b = Brush {
            canvas,
            text,
            theme,
        };
        b.field(Rect::new(0, 0, w, h), false, false);
        let rgb = Color::rgb;
        b.label(
            Rect::new(14, 6, 260, 22),
            if self.drafting {
                "Command draft"
            } else {
                "Programs"
            },
            true,
            false,
            false,
        )?;
        b.label(
            Rect::new(w as i32 - 109, 6, 99, 22),
            "Esc   Cancel",
            false,
            true,
            false,
        )?;
        b.field(Rect::new(10, 32, w - 20, 28), true, false);
        b.canvas
            .fill(Rect::new(11, 33, w - 22, 26), rgb(theme.paper));
        b.label(
            Rect::new(18, 33, w - 34, 26),
            if self.query.is_empty() {
                if self.drafting {
                    "Type a command for Fude…"
                } else {
                    "Search programs…"
                }
            } else {
                &self.query
            },
            false,
            false,
            false,
        )?;
        if let Some(item) = self.details() {
            let origin = if item.home {
                "~/applications"
            } else {
                "/applications"
            };
            let path = format!("{origin}/{}", item.directory);
            b.label(
                Rect::new(18, 76, w - 36, 28),
                &item.title,
                true,
                false,
                false,
            )?;
            b.label(
                Rect::new(18, 108, w - 36, 28),
                &item.bundle,
                false,
                false,
                false,
            )?;
            b.label(Rect::new(18, 140, w - 36, 28), &path, false, false, false)?;
            b.label(
                Rect::new(18, 178, w - 36, 28),
                &item.problem,
                false,
                false,
                false,
            )?;
            if item.available {
                let r = Rect::new(18, 218, 250, 28);
                b.field(r, false, false);
                let caption = if self.pinned(item.id) {
                    "F2   Unpin from favourites"
                } else {
                    "F2   Pin to favourites"
                };
                b.label(r, caption, false, true, false)?;
            }
            let hint = if self.chosen().is_some() {
                "Enter   Open     Menu   Back"
            } else {
                "Menu   Back"
            };
            b.label(Rect::new(18, 260, w - 36, 28), hint, true, false, false)?;
            return Ok(());
        }
        let query = self.query.trim().to_lowercase();
        let mut empty = true;
        for (row, (index, item)) in self.visible().enumerate() {
            empty = false;
            let y = 66 + 26 * row as i32;
            let active = index == self.selected;
            if active {
                b.canvas
                    .fill(Rect::new(10, y, w - 20, 26), rgb(sumi_style::SELECTION));
            }
            b.field(Rect::new(18, y + 3, 20, 20), false, false);
            if item.is_command() {
                b.label(Rect::new(18, y + 3, 20, 20), ">_", true, true, false)?;
            } else if item.available {
                b.canvas
                    .outline(Rect::new(21, y + 8, 14, 10), rgb(theme.ink));
                b.canvas.fill(Rect::new(22, y + 10, 12, 1), rgb(theme.ink));
            } else {
                b.canvas.fill(Rect::new(27, y + 7, 2, 8), rgb(theme.ink));
                b.canvas.fill(Rect::new(27, y + 17, 2, 2), rgb(theme.ink));
            }
            let pin = if self.pinned(item.id) { "• " } else { "" };
            let origin = if item.is_command() {
                "PATH  "
            } else if item.home {
                "Home  "
            } else {
                "System  "
            };
            let source = if !item.available {
                if item.problem.is_empty() {
                    "Unavailable"
                } else {
                    &item.problem
                }
            } else if matched_bytes(&item.title, &query).is_none()
                && matched_bytes(&item.directory, &query).is_none()
                && matched_bytes(&item.bundle, &query).is_some()
            {
                &item.bundle
            } else {
                &item.directory
            };
            for (rect, prefix, name, face) in [
                (
                    Rect::new(44, y, 166, 26),
                    pin,
                    item.title.as_str(),
                    Face::Title,
                ),
                (Rect::new(220, y, w - 240, 26), origin, source, Face::Ui),
            ] {
                let emphasis = matched_bytes(name, &query)
                    .map(|m| m.start + prefix.len()..m.end + prefix.len());
                b.draw_label(
                    rect,
                    &format!("{prefix}{name}"),
                    face,
                    false,
                    active,
                    emphasis,
                )?;
            }
        }
        if empty {
            b.label(
                Rect::new(12, 116, w - 24, 28),
                if self.drafting {
                    "Review and press Enter in Suzuri to run."
                } else {
                    "No matching programs"
                },
                false,
                true,
                false,
            )?;
        }
        b.canvas
            .fill(Rect::new(10, 276, w - 20, 1), rgb(theme.shadow));
        b.label(
            Rect::new(14, 278, w - 28, 22),
            if self.drafting {
                "Tab   Programs         Enter   Edit in Suzuri"
            } else if self.eligible().is_some_and(|p| p.is_command()) {
                "↑ ↓   Select         Enter   Review in Suzuri"
            } else if self.terminal && self.chosen().is_none() {
                "↑ ↓   Choose a program         Tab   Command"
            } else if self.terminal {
                "↑ ↓   Select         Enter   Open         Tab   Command"
            } else if self.chosen().is_some() {
                "↑ ↓   Select         Enter   Open"
            } else {
                "↑ ↓   Select an available application"
            },
            false,
            false,
            false,
        )?;
        Ok(())
    }
}
impl Switcher {
    pub fn paint(
        &self,
        bar: &Bar,
        pixels: &mut [u32],
        text: &mut Text,
        theme: &Theme,
    ) -> Result<(), Error> {
        let (w, h) = (Self::WIDTH, Self::HEIGHT);
        let canvas =
            Canvas::new(pixels, w, h, w as usize, 1, Format::Opaque).map_err(|_| Error::Mask)?;
        let mut b = Brush {
            canvas,
            text,
            theme,
        };
        b.field(Rect::new(0, 0, w, h), false, false);
        let rgb = Color::rgb;
        b.label(
            Rect::new(12, 5, w - 100, 23),
            "Switch window",
            true,
            false,
            false,
        )?;
        let n = self.order.len();
        if n == 0 {
            b.label(
                Rect::new(7, 59, w - 14, 38),
                "No open windows",
                false,
                true,
                false,
            )?;
            return Ok(());
        }
        b.label(
            Rect::new(w as i32 - 70, 5, 60, 23),
            &format!("{} / {}", self.index + 1, n),
            false,
            true,
            false,
        )?;
        b.canvas
            .fill(Rect::new(6, 29, w - 12, 1), rgb(theme.shadow));
        let offset = self.index.saturating_sub(2).min(n.saturating_sub(5));
        for (i, id) in self.order.iter().enumerate().skip(offset).take(5) {
            let Some(item) = bar.items.iter().find(|j| j.id == *id) else {
                continue;
            };
            let y = 34 + 26 * (i - offset) as i32;
            let active = i == self.index;
            if active {
                b.canvas
                    .fill(Rect::new(6, y, w - 12, 26), rgb(sumi_style::SELECTION));
            }
            b.label(
                Rect::new(10, y, 28, 26),
                &item.desktop.to_string(),
                true,
                true,
                active,
            )?;
            let name = &bar.label(item);
            b.label(Rect::new(43, y, w - 74, 26), name, false, false, active)?;
            if item.state == MINIMIZED {
                b.canvas.fill(
                    Rect::new(w as i32 - 24, y + 17, 10, 2),
                    rgb(if active { theme.paper } else { theme.ink }),
                );
            }
        }
        Ok(())
    }
}
impl Menu {
    pub fn paint(&self, pixels: &mut [u32], text: &mut Text, theme: &Theme) -> Result<(), Error> {
        let w = Self::WIDTH;
        let h = self.height();
        let canvas =
            Canvas::new(pixels, w, h, w as usize, 1, Format::Opaque).map_err(|_| Error::Mask)?;
        let mut b = Brush {
            canvas,
            text,
            theme,
        };
        b.canvas
            .outline(Rect::new(0, 0, w, h), Color::rgb(theme.outline));
        b.field(Rect::new(1, 1, w - 2, h - 2), false, false);
        let rgb = Color::rgb;
        if self.dialog_button(0).is_some() {
            b.canvas.fill(Rect::new(3, 3, w - 6, 21), rgb(theme.title));
            b.canvas.fill(Rect::new(9, 9, 9, 9), rgb(theme.seal));
            b.label(
                Rect::new(24, 3, w - 32, 21),
                &self.headings[0],
                true,
                false,
                true,
            )?;
            for (i, (title, _)) in self.rows.iter().enumerate() {
                let Some(r) = self.dialog_button(i) else {
                    continue;
                };
                let pressed = self.button_pressed(i);
                b.field(r, pressed, pressed);
                if i == self.selected {
                    b.canvas.outline(
                        Rect::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2),
                        rgb(theme.outline),
                    );
                }
                b.label(r, title, false, true, false)?;
            }
            return Ok(());
        }
        if self.start() {
            // Rotate the rendered word as a unit so the letters read bottom to top.
            b.canvas
                .fill(Rect::new(4, 4, 30, h - 8), rgb(sumi_style::TERM_BG));
            if h >= 100 {
                let mut strip = [0u32; 64 * 20];
                let mut stamp = Canvas::new(&mut strip, 64, 20, 64, 1, Format::Opaque)
                    .map_err(|_| Error::Mask)?;
                stamp.clear(rgb(sumi_style::TERM_BG));
                let line = layout_primary("S U M I", Face::Title, 15, 1)?;
                b.text
                    .draw(&mut stamp, (0, 0), &line, rgb(sumi_style::TERM_FG))?;
                for (i, p) in strip.into_iter().enumerate() {
                    let [_, r, g, blue] = p.to_be_bytes();
                    b.canvas.fill(
                        Rect::new(9 + (i / 64) as i32, h as i32 - 14 - (i % 64) as i32, 1, 1),
                        Color::rgba(r, g, blue, 255),
                    );
                }
                let logo: [u8; 400] =
                    std::array::from_fn(|i| ENSO[i / 20 * 16 / 20 * 16 + i % 20 * 16 / 20]);
                b.canvas
                    .mask(
                        (9, h as i32 - 94),
                        20,
                        20,
                        20,
                        &logo,
                        rgb(sumi_style::TERM_FG),
                    )
                    .map_err(|_| Error::Mask)?;
                b.canvas
                    .fill(Rect::new(26, h as i32 - 77, 3, 3), rgb(theme.seal));
            }
        } else {
            b.canvas
                .mask((10, 6), 16, 16, 16, &ENSO, rgb(theme.ink))
                .map_err(|_| Error::Mask)?;
            b.canvas.fill(Rect::new(24, 20, 2, 2), rgb(theme.seal));
            b.label(Self::HEADING, &self.headings[self.page], true, false, false)?;
            if self.headings.len() > 1 {
                for (r, name) in Self::ARROWS.into_iter().zip(["<", ">"]) {
                    b.field(r, false, false);
                    b.label(r, name, true, true, false)?;
                }
            }
            b.canvas
                .fill(Rect::new(5, 25, w - 10, 1), rgb(theme.shadow));
            b.canvas.fill(Rect::new(5, 26, w - 10, 1), rgb(theme.light));
        }
        let left = if self.start() { 38 } else { 4 };
        for i in self.offset..self.visible_end() {
            let (s, action) = &self.rows[i];
            let y = self.row_y(i);
            let height = self.row_height();
            let width = w - left - 4;
            if *action == Action::Separator {
                b.canvas.fill(
                    Rect::new(left as i32 + 2, y + 3, width - 4, 1),
                    rgb(theme.shadow),
                );
                b.canvas.fill(
                    Rect::new(left as i32 + 2, y + 4, width - 4, 1),
                    rgb(theme.light),
                );
                continue;
            }
            let highlight = i == self.selected;
            if highlight {
                b.canvas.fill(
                    Rect::new(left as i32, y, width, height),
                    rgb(sumi_style::SELECTION),
                );
            }
            let accelerator = match action {
                Action::Terminal => "Super+Enter",
                Action::Launch => "Super+Space",
                _ => "",
            };
            let mut available = width - 24;
            if !accelerator.is_empty() {
                let line = layout_primary(accelerator, Face::Ui, theme.ui_size, 1)?;
                available = available.saturating_sub(line.width() + 10);
                b.text.draw(
                    &mut b.canvas,
                    (
                        w as i32 - 18 - line.width() as i32,
                        y + (height as i32 - line.height() as i32) / 2,
                    ),
                    &line,
                    rgb(if highlight {
                        theme.pressed
                    } else {
                        sumi_style::INK_DIM
                    }),
                )?;
            }
            b.label(
                Rect::new(left as i32 + 10, y, available, height),
                s,
                false,
                false,
                highlight,
            )?;
        }
        if self.offset > 0 || self.visible_end() < self.rows.len() {
            let y = 4 + ((h - 24) as usize * self.offset / self.rows.len()) as i32;
            b.canvas
                .fill(Rect::new(w as i32 - 4, y, 2, 16), rgb(theme.shadow));
        }
        Ok(())
    }
}
impl Bar {
    pub fn paint(
        &self,
        l: &Layout,
        pixels: &mut [u32],
        text: &mut Text,
        theme: &Theme,
        clock: &str,
    ) -> Result<(), Error> {
        let mut canvas = Canvas::new(pixels, l.width, HEIGHT, l.width as usize, 1, Format::Opaque)
            .map_err(|_| Error::Mask)?;
        let rgb = Color::rgb;
        canvas.clear(rgb(theme.face));
        canvas.fill(Rect::new(0, 1, l.width, 1), rgb(theme.light));
        let mut b = Brush {
            canvas,
            text,
            theme,
        };
        b.field(l.desks, true, false);
        for part in &l.parts {
            let r = part.rect;
            let down = self.pressed.is_some_and(|(t, _)| t == part.target);
            match part.target {
                Target::Start => {
                    if !self.terminal {
                        b.canvas
                            .fill(Rect::new(r.x + 22, 21, 2, 2), rgb(theme.seal));
                        b.canvas
                            .mask((r.x + 8, 7), 16, 16, 16, &ENSO, rgb(theme.shadow))
                            .map_err(|_| Error::Mask)?;
                        let label = layout_primary("Sumi", Face::Title, theme.ui_size, 1)?;
                        b.text.draw(
                            &mut b.canvas,
                            (r.x + 30, r.y + (r.h as i32 - label.height() as i32) / 2),
                            &label,
                            rgb(theme.shadow),
                        )?;
                        continue;
                    }
                    b.field(r, down, down);
                    b.canvas
                        .mask((r.x + 8, 7), 16, 16, 16, &ENSO, rgb(theme.ink))
                        .map_err(|_| Error::Mask)?;
                    b.canvas
                        .fill(Rect::new(r.x + 22, 21, 2, 2), rgb(theme.seal));
                    b.label(
                        Rect::new(r.x + 30, r.y, 36, r.h),
                        "Sumi",
                        true,
                        false,
                        false,
                    )?;
                }
                Target::Desktop(n) => {
                    let current = self.workspace.desktop == n;
                    if current || down {
                        b.canvas
                            .fill(r, rgb(if current { theme.ink } else { theme.pressed }));
                    }
                    b.label(r, &n.to_string(), false, true, current)?;
                    if self.items.iter().any(|w| w.desktop == n) {
                        let w = 9.min(r.w);
                        b.canvas.fill(
                            Rect::new(r.x + ((r.w - w) / 2) as i32, 22, w, 1),
                            rgb(if current { theme.paper } else { theme.ink }),
                        );
                    }
                }
                Target::Window(id) => {
                    let active = self.workspace.active == id;
                    b.field(r, active || down, active || down);
                    let Some(w) = self.item(id) else {
                        continue;
                    };
                    let title = &self.label(w);
                    b.label(
                        Rect::new(r.x + 9, r.y, r.w.saturating_sub(18), r.h),
                        title,
                        active,
                        false,
                        false,
                    )?;
                }
                Target::Previous | Target::Next => {
                    let prev = part.target == Target::Previous;
                    b.field(r, down, down);
                    if if prev {
                        l.offset > 0
                    } else {
                        l.offset < l.hidden
                    } {
                        b.label(r, if prev { "‹" } else { "›" }, false, true, false)?;
                    }
                }
            }
        }
        let r = l.clock;
        if r.w > 0 {
            b.field(r, true, false);
            let label = if r.w < CLOCK {
                clock.rsplit(" · ").next().unwrap_or(clock)
            } else {
                clock
            };
            b.label(
                Rect::new(r.x + 6, r.y, r.w - 12, r.h),
                label,
                false,
                true,
                false,
            )?;
        }
        Ok(())
    }
}

#[test]
fn lowercase_offsets_follow_source_characters() {
    assert_eq!(matched_bytes("İnTeRn", "te"), Some(3..5));
    assert_eq!(matched_bytes("İnTeRn", "\u{307}"), Some(0..2));
    assert_eq!(matched_bytes("Key", "ey"), Some(3..5));
    assert_eq!(matched_bytes("ΟΣ", "ς"), Some(2..4));
    assert_eq!(matched_bytes("Editor", ""), None);
}
