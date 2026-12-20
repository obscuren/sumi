//! The trusted form writes directly to the claimed framebuffer. It
//! receives a character count only for the password field.
use crate::state::{Form, Phase};
use sumi_glyphs::{GlyphCache, fill};
use sumi_style::*;

struct Page<'a> {
    cache: &'a mut GlyphCache,
    fb: &'a mut [u32],
    stride: usize,
}
impl Page<'_> {
    fn color(&self, c: Rgb) -> u32 {
        self.cache.format().pixel(c.0, c.1, c.2)
    }
    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, c: Rgb) {
        let color = self.color(c);
        fill(self.fb, self.stride, x.into(), y.into(), w, h, color)
    }
    fn text(&mut self, x: u32, y: u32, s: &str, fg: Rgb, bg: Rgb, max: u32) {
        let dx = self.cache.cell_size().0;
        for (i, c) in s.chars().take((max / dx) as usize).enumerate() {
            self.cache.draw(
                c,
                self.color(fg),
                self.color(bg),
                self.fb,
                self.stride,
                x + i as u32 * dx,
                y,
                1,
            );
        }
    }
    fn bevel(&mut self, x: u32, y: u32, w: u32, h: u32, raised: bool) {
        let (a, b, c) = if raised {
            (BEVEL_LIGHT, OUTLINE, FACE)
        } else {
            (OUTLINE, BEVEL_LIGHT, PAPER)
        };
        self.rect(x, y, w, h, b);
        self.rect(x, y, w - 1, h - 1, a);
        self.rect(x + 1, y + 1, w - 2, h - 2, c);
    }
}
/// What the form shows while the installation needs its first administrator (KuraFS
/// 6M-3b-2): each line fits the form's 330 pixels at the widest cell the form draws (10).
pub const SETUP_LINES: [&str; 3] = [
    "This new installation needs",
    "its first administrator.",
    "Use console 1: Ctrl+Alt+F1",
];
pub fn draw(
    form: &Form<'_>,
    host: &str,
    cache: &mut GlyphCache,
    fb: &mut [u32],
    stride: usize,
    width: u32,
    height: u32,
) -> bool {
    if width < 420 || height < 500 || stride < width as usize || fb.len() / stride < height as usize
    {
        return false;
    }
    let mut p = Page { cache, fb, stride };
    let (cw, ch) = p.cache.cell_size();
    if cw == 0 || cw > 10 || ch > 22 {
        return false;
    }
    p.rect(0, 0, width, height, DESK);
    let f = p.cache.format();
    sumi_fbcon::Surface {
        pixels: p.fb,
        width: width as usize,
        height: height as usize,
        stride,
        format: sumi_fbcon::PixelFormat {
            red_shift: f.red_shift,
            green_shift: f.green_shift,
            blue_shift: f.blue_shift,
        },
    }
    .logo();
    let x = (width - 380) / 2;
    let y = height / 2 - 18;
    p.rect(x + 3, y + 3, 380, 190, BEVEL_SHADOW);
    p.rect(x, y, 380, 190, OUTLINE);
    p.bevel(x + 1, y + 1, 378, 188, true);
    p.rect(x + 3, y + 3, 374, 24, TITLE_ACTIVE);
    p.rect(x + 10, y + 11, 8, 8, SEAL);
    let title = if form.phase == Phase::Setup {
        "New installation:"
    } else if matches!(
        form.phase,
        Phase::Confirm | Phase::Waiting | Phase::ForceConfirm | Phase::Ending
    ) {
        "Log out of"
    } else if matches!(form.phase, Phase::Link | Phase::Linking | Phase::LinkFailed) {
        "Console access on"
    } else if form.locked {
        "Unlock"
    } else {
        "Log in to"
    };
    p.text(
        x + 26,
        y + 5,
        &format!("{title} {host}"),
        TITLE_ACTIVE_TEXT,
        TITLE_ACTIVE,
        344,
    );
    if form.phase == Phase::Setup {
        // KuraFS 6M-3b-2: the first administrator is made on a text console.
        for (i, s) in SETUP_LINES.iter().enumerate() {
            p.text(x + 22, y + 48 + 32 * i as u32, s, INK, FACE, 330);
        }
    } else if matches!(form.phase, Phase::Waiting | Phase::ForceConfirm) {
        let (question, hint) = if form.phase == Phase::Waiting {
            (
                "Waiting for applications to quit",
                "Esc to cancel · F for force quit",
            )
        } else {
            (
                "Unsaved changes may be lost.",
                "Enter to force quit · Esc to wait",
            )
        };
        p.text(x + 22, y + 56, question, INK, FACE, 330);
        p.text(x + 22, y + 107, hint, INK, FACE, 330);
    } else if matches!(form.phase, Phase::Link | Phase::Linking | Phase::LinkFailed) {
        let lines = match form.phase {
            Phase::Link => [
                "Allow window launches until lock?",
                "1–5 to choose one of your consoles",
                "0 to revoke · Esc to cancel",
            ],
            Phase::Linking => ["Updating console access…", "", ""],
            _ => ["Console unavailable for this user", "Esc to return", ""],
        };
        for (i, s) in lines.iter().enumerate() {
            p.text(x + 22, y + 48 + 32 * i as u32, s, INK, FACE, 330);
        }
    } else if form.phase == Phase::Confirm {
        p.text(x + 22, y + 56, "End your desktop session?", INK, FACE, 330);
        p.text(
            x + 22,
            y + 107,
            "Enter to log out · Esc to return",
            INK,
            FACE,
            330,
        );
    } else {
        let entry = matches!(form.phase, Phase::Entry | Phase::Refused);
        for (i, label) in ["User", "Password"].iter().enumerate() {
            let top = y + 46 + i as u32 * 36;
            p.text(x + 22, top + 3, label, INK, FACE, 84);
            p.bevel(x + 108, top, 250, 26, false);
            let budget = 230 / cw;
            let name = if i == 0 {
                form.name
                    .chars()
                    .skip(form.name.chars().count().saturating_sub(budget as usize))
                    .collect::<String>()
            } else {
                "•".repeat(form.dots.min(budget as usize))
            };
            p.text(x + 115, top + 3, &name, INK, PAPER, 230);
            if entry && form.password == (i == 1) {
                p.rect(
                    x + 115 + name.chars().count() as u32 * cw,
                    top + 5,
                    1,
                    16,
                    INK,
                );
            }
        }
        let status = match form.phase {
            Phase::Offline => "Waiting for login service",
            Phase::Checking => "Checking…",
            Phase::Locking => "Locking…",
            Phase::Ending => "Logging out…",
            Phase::Refused => "Login incorrect",
            _ => "",
        };
        p.text(
            x + 22,
            y + if entry { 164 } else { 134 },
            status,
            INK,
            FACE,
            330,
        );
        if entry {
            let layout = match form.layout {
                "us-dvorak" => "F8 Layout: US Dvorak",
                _ => "F8 Layout: US QWERTY",
            };
            p.bevel(x + 22, y + 128, 220, 32, true);
            p.text(x + 32, y + 134, layout, INK, FACE, 200);
            let label = if form.locked { "Unlock" } else { "Log in" };
            p.rect(x + 260, y + 128, 98, 32, INK);
            p.bevel(x + 262, y + 130, 94, 28, true);
            p.text(x + 309 - 3 * cw, y + 134, label, INK, FACE, 84);
        }
    }
    let hint = "Ctrl+Alt+F1–F5 or Super+F1–F5 for text consoles";
    let len = cw * hint.chars().count() as u32;
    if width >= len {
        p.text((width - len) / 2, height - 72, hint, DESK_TEXT, DESK, len);
    }
    if let Some((px, py)) = form.pointer {
        for dy in 0..15 {
            let w = (dy / 2 + 1).min(7);
            p.rect(px, py + dy, w, 1, INK);
            if w > 2 && dy < 14 {
                p.rect(px + 1, py + dy, w - 2, 1, PAPER);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// KuraFS 6M-3b-2: the setup lines fit the form's text width at the widest cell `draw`
    /// accepts (10 pixels), so none is cut.
    #[test]
    fn the_setup_lines_fit_the_form() {
        for line in SETUP_LINES {
            assert!(line.chars().count() * 10 <= 330, "{line}");
        }
        assert!(SETUP_LINES[2].contains("console 1"));
    }
}
