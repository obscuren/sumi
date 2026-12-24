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
        let color = Color::rgb(if invert {
            self.theme.paper
        } else {
            self.theme.ink
        });
        self.run(
            r,
            s,
            face,
            self.theme.ui_size,
            color,
            if center { Align::Center } else { Align::Left },
        )
    }
    fn run(
        &mut self,
        r: Rect,
        s: &str,
        face: Face,
        size: u8,
        color: Color,
        align: Align,
    ) -> Result<(), Error> {
        let shape = |s| layout_primary(s, face, size, 1);
        let mut line = shape(s)?;
        if line.width() > r.w {
            let end = line.prefix(r.w.saturating_sub(shape("…")?.width()));
            line = shape(&format!("{}…", &s[..end]))?;
        }
        let space = r.w.saturating_sub(line.width()) as i32;
        let x = r.x
            + match align {
                Align::Left => 0,
                Align::Center => space / 2,
                Align::Right => space,
            };
        let y = r.y + (r.h as i32 - line.height() as i32) / 2;
        self.canvas
            .with_clip(r, |c| self.text.draw(c, (x, y), &line, color))
    }
    // Split at whole graphemes, even when the match begins on a combining mark.
    fn matched(
        &mut self,
        r: Rect,
        s: &str,
        query: &str,
        size: u8,
        color: Color,
        right: bool,
    ) -> Result<(), Error> {
        let align = if right { Align::Right } else { Align::Left };
        let Some(span) = matched_bytes(s, query) else {
            return self.run(r, s, Face::Ui, size, color, align);
        };
        let line = layout_primary(s, Face::Ui, size, 1)?;
        let edge = |byte| {
            (0..=line.width())
                .find(|&w| line.prefix(w) >= byte)
                .unwrap_or(line.width())
        };
        let start = line.prefix(edge(span.start + 1).saturating_sub(1));
        let end = line.prefix(edge(span.end));
        let runs = [
            (&s[..start], Face::Ui),
            (&s[start..end], Face::Title),
            (&s[end..], Face::Ui),
        ];
        let mut width = 0;
        for (part, face) in runs {
            width += layout_primary(part, face, size, 1)?.width();
        }
        let mut x = r.x
            + if right {
                r.w.saturating_sub(width) as i32
            } else {
                0
            };
        let mut remaining = width;
        let ellipsis = layout_primary("…", Face::Ui, size, 1)?;
        for (part, face) in runs {
            let avail = (r.x + r.w as i32 - x).max(0) as u32;
            let mut line = layout_primary(part, face, size, 1)?;
            let limit = if remaining > avail {
                avail.saturating_sub(ellipsis.width())
            } else {
                avail
            };
            let truncated = line.width() > limit;
            if truncated {
                line = layout_primary(&part[..line.prefix(limit)], face, size, 1)?;
            }
            let y = r.y + (r.h as i32 - line.height() as i32) / 2;
            self.canvas
                .with_clip(r, |c| self.text.draw(c, (x, y), &line, color))?;
            x += line.width() as i32;
            if truncated {
                self.canvas
                    .with_clip(r, |c| self.text.draw(c, (x, y), &ellipsis, color))?;
                break;
            }
            remaining -= line.width();
        }
        Ok(())
    }
    fn panel(&mut self, w: u32, h: u32) {
        self.canvas.clear(Color::rgb(self.theme.face));
        self.canvas
            .outline(Rect::new(0, 0, w, h), Color::rgb(self.theme.outline));
        self.field(Rect::new(1, 1, w - 2, h - 2), false, false);
    }
}
enum Align {
    Left,
    Center,
    Right,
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
        let h = self.height();
        b.panel(w, h);
        let rgb = Color::rgb;
        let dim = rgb(sumi_style::INK_DIM);
        b.field(Rect::new(7, 7, w - 14, 34), true, false);
        b.canvas.fill(Rect::new(8, 8, w - 16, 32), rgb(theme.paper));
        b.run(
            Rect::new(14, 8, 14, 32),
            if self.drafting { "$" } else { "›" },
            Face::Ui,
            16,
            dim,
            Align::Center,
        )?;
        let field = Rect::new(31, 8, w - 50, 32);
        let value = layout_primary(&self.query, Face::Mono, 16, 1)?;
        let caret = field.x + value.width().min(field.w - 1) as i32;
        b.canvas.with_clip(field, |c| {
            b.text.draw(
                c,
                (
                    caret - value.width() as i32,
                    8 + (32 - value.height() as i32) / 2,
                ),
                &value,
                rgb(theme.ink),
            )?;
            c.fill(Rect::new(caret, 15, 1, 18), rgb(theme.ink));
            Ok(())
        })?;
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
        let list = Rect::new(7, 47, w - 14, h - 76);
        b.field(list, true, false);
        b.canvas
            .fill(Rect::new(8, 48, w - 16, h - 78), rgb(theme.paper));
        let mut empty = true;
        for (row, (index, item)) in self.visible().enumerate() {
            empty = false;
            let y = Self::FIRST + Self::ROW * row as i32;
            let active = index == self.selected;
            if active {
                b.canvas
                    .fill(Rect::new(9, y, w - 18, 30), rgb(sumi_style::SELECTION));
            }
            b.field(Rect::new(18, y + 5, 20, 20), false, false);
            if item.is_command() {
                b.label(Rect::new(18, y + 5, 20, 20), ">_", true, true, false)?;
            } else if item.available {
                b.canvas
                    .outline(Rect::new(21, y + 10, 14, 10), rgb(theme.ink));
                b.canvas.fill(Rect::new(22, y + 12, 12, 1), rgb(theme.ink));
            } else {
                b.canvas.fill(Rect::new(27, y + 9, 2, 8), rgb(theme.ink));
                b.canvas.fill(Rect::new(27, y + 19, 2, 2), rgb(theme.ink));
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
            let hint = if !item.home
                && item.available
                && item.bundle == "org.sumi.suzuri"
                && item.directory == "Suzuri.app"
                && self.terminal
            {
                "Super+Enter".to_string()
            } else {
                format!("{origin}{source}")
            };
            let fg = rgb(if active { theme.paper } else { theme.ink });
            let secondary = if active { rgb(theme.pressed) } else { dim };
            b.matched(
                Rect::new(46, y, 207, 30),
                &format!("{pin}{}", item.title),
                &query,
                theme.ui_size,
                fg,
                false,
            )?;
            b.matched(
                Rect::new(261, y, w - 279, 30),
                &hint,
                if matched_bytes(source, &query).is_some() {
                    &query
                } else {
                    ""
                },
                12,
                secondary,
                true,
            )?;
        }
        if empty {
            b.label(
                Rect::new(12, Self::FIRST, w - 24, 30),
                if self.drafting {
                    "Review and press Enter in Suzuri to run."
                } else if self.reading {
                    "Looking for programs"
                } else {
                    "No matching programs"
                },
                false,
                true,
                false,
            )?;
        }
        let footer = if self.drafting {
            "Tab   Programs     Enter   Edit in Suzuri"
        } else if self.terminal {
            "↑↓  choose     Enter start     Shift+Enter start in a terminal"
        } else {
            "↑↓  choose     Enter start"
        };
        b.run(
            Rect::new(11, h as i32 - 27, w - 96, 24),
            footer,
            Face::Ui,
            12,
            dim,
            Align::Left,
        )?;
        b.run(
            Rect::new(w as i32 - 89, h as i32 - 27, 78, 24),
            "Esc close",
            Face::Ui,
            12,
            dim,
            Align::Right,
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
        let w = Self::WIDTH;
        let canvas = Canvas::new(pixels, w, Self::HEIGHT, w as usize, 1, Format::Opaque)
            .map_err(|_| Error::Mask)?;
        let mut b = Brush {
            canvas,
            text,
            theme,
        };
        b.panel(w, self.height());
        let n = self.order.len();
        if n == 0 {
            return b.label(
                Rect::new(4, 4, w - 8, 22),
                "No open windows",
                false,
                true,
                false,
            );
        }
        let offset = self
            .index
            .saturating_sub(Self::ROWS / 2)
            .min(n.saturating_sub(Self::ROWS));
        for (i, id) in self.order.iter().enumerate().skip(offset).take(Self::ROWS) {
            let Some(item) = bar.items.iter().find(|j| j.id == *id) else {
                continue;
            };
            let y = 4 + 22 * (i - offset) as i32;
            let active = i == self.index;
            if active {
                b.canvas.fill(
                    Rect::new(4, y, w - 8, 22),
                    Color::rgb(sumi_style::SELECTION),
                );
            }
            let name = item
                .title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Untitled");
            b.label(Rect::new(14, y, w - 82, 22), name, false, false, active)?;
            let dim = Color::rgb(if active {
                theme.pressed
            } else {
                sumi_style::INK_DIM
            });
            b.run(
                Rect::new(w as i32 - 46, y, 28, 22),
                &item.desktop.to_string(),
                Face::Ui,
                theme.ui_size,
                dim,
                Align::Right,
            )?;
            if item.state == MINIMIZED {
                b.canvas.fill(Rect::new(w as i32 - 60, y + 15, 10, 2), dim);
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
