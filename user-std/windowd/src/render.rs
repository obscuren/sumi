//! Reconstruct each dirty span from the scene. A software cursor is always last.
use crate::state::Hit;
use sumi_gfx::appearance::{Theme, pointer};
use sumi_proto::{screen::Rect, window::AttachedDesktop};
use sumi_style::Rgb;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Scene {
    pub theme: Theme,
    pub x: u32,
    pub y: u32,
    pub focused: bool,
    pub menu: Option<crate::menu::Menu>,
    pub layers: crate::layers::Stack,
    pub buttons: u8,
    pub picking: bool,
    pub plane: bool,
    /// So many of the sheet's own lines are above the screen while it slides.
    pub cut: i32,
    #[cfg(feature = "desktop-tests")]
    pub marker: u8,
    #[cfg(feature = "desktop-tests")]
    pub tile: Option<Rect>,
    #[cfg(feature = "desktop-tests")]
    pub tile_revision: u64,
}

#[cfg(feature = "desktop-tests")]
pub(super) const MARKER: Rect = Rect {
    x: 24,
    y: 24,
    w: 32,
    h: 32,
};

impl Scene {
    pub fn center(l: &AttachedDesktop) -> Self {
        Self {
            x: l.width / 2,
            y: l.height / 2,
            ..Default::default()
        }
    }
    pub fn cursor(self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: pointer::WIDTH,
            h: pointer::HEIGHT,
        }
    }
    pub fn cursor_colors(&self) -> (Rgb, Rgb) {
        if self.buttons == 0 {
            (self.theme.ink, self.theme.paper)
        } else {
            (self.theme.paper, self.theme.ink)
        }
    }
    /// As it is once the newest window has the keys, and as it is drawn before that.
    pub fn settled(self) -> Self {
        let newest = self.layers.coming.into_iter().flatten().last();
        newest.map_or(self, |id| self.settled_on(id))
    }
    /// The same once a frame has shown this window.
    pub fn settled_on(mut self, id: u64) -> Self {
        if self.layers.settle(id) {
            self.focused = true;
            self.menu = None;
        }
        self
    }
    /// Cursor state lives only in the desired scene and the plane credit.
    /// A motion or picker change cannot age a cursor-free seat image.
    pub fn without_cursor(mut self) -> Self {
        self.plane = true;
        self.x = 0;
        self.y = 0;
        self.buttons = 0;
        self.picking = false;
        self
    }
    pub fn draw<const CULL: bool>(
        self,
        l: &AttachedDesktop,
        pixels: &mut [u32],
        r: Rect,
        store: &crate::layers::Store,
        #[cfg(feature = "desktop-tests")] fixture: &[u32],
    ) {
        let theme = self.theme;
        let fmt = sumi_blit::Format {
            red_shift: l.red_shift,
            green_shift: l.green_shift,
            blue_shift: l.blue_shift,
        };
        let pack = |c: Rgb| fmt.pixel(c.0, c.1, c.2);
        let (ink, paper) = self.cursor_colors();
        let (ink, paper) = (pack(ink), pack(paper));
        let mut visible = [None; crate::layers::CAPACITY];
        for (l, out) in self
            .layers
            .iter()
            .filter(|l| !CULL || self.layers.visible(l.image.surface))
            .zip(visible.iter_mut())
        {
            *out = Some((l, &store[&l.image.surface]));
        }
        let cursor = self.cursor();
        for y in r.y..r.y + r.h {
            let at = (y * l.stride) as usize;
            let row = &mut pixels[at..at + l.width as usize];
            row[r.x as usize..(r.x + r.w) as usize].fill(pack(theme.desk));
            // The benchmark layer is used only on an empty test desk.
            #[cfg(feature = "desktop-tests")]
            {
                if self.marker != 0
                    && let Some(span) = span(r, MARKER, y)
                {
                    let fill = if self.marker == 1 {
                        sumi_style::STATUS_OK
                    } else {
                        sumi_style::STATUS_WARN
                    };
                    row[span].fill(pack(fill));
                }
                if let Some(tile) = self.tile
                    && let Some(span) = span(r, tile, y)
                {
                    let start = ((y - tile.y) * tile.w) as usize + span.start - tile.x as usize;
                    row[span.clone()].copy_from_slice(&fixture[start..start + span.len()]);
                }
            }
            for &(layer, back) in visible.iter().map_while(Option::as_ref) {
                let image = layer.image;
                let Some(range) = span(r, image.geometry.outer(), y) else {
                    continue;
                };
                let title = &back.caption;
                let active = self.focused && self.layers.top() == Some(layer);
                let text_x = if active { 26 } else { 10 };
                let (title_bg, title_fg) = if active {
                    (theme.title, theme.title_text)
                } else {
                    (theme.inactive, theme.inactive_text)
                };

                let g = image.geometry;
                let outer = g.outer();
                let c = g.content;
                for x in range {
                    let (u, v) = (x as u32 - outer.x, y - outer.y);
                    let right = outer.w - u - 1;
                    let bottom = outer.h - v - 1;
                    let rgb = match g.hit(x as u32, y) {
                        Hit::Desk => continue,
                        Hit::Content => {
                            let (sx, sy) = (x as u32 - c.x, y - c.y);
                            let (w, h) = layer.source;
                            let sheet = g.role == sumi_proto::window::desktop::SHEET;
                            // The lowest line of the sheet is always the lowest. What is
                            // above its first one is far too large.
                            let sy = if sheet {
                                (sy + h).wrapping_sub(c.h)
                            } else {
                                sy
                            };
                            row[x] = if sx < w && sy < h {
                                let p = back.pixels[(sy * w + sx) as usize];
                                if layer.alpha {
                                    crate::layers::over(fmt, p, row[x])
                                } else {
                                    p
                                }
                            } else if sheet {
                                pack(theme.light)
                            } else {
                                pack(theme.face)
                            };
                            let up = c.y + c.h - y;
                            if sheet && up <= crate::slide::STRIP {
                                let over = edge(theme.outline, sx, c.w, up);
                                row[x] = crate::layers::over(fmt, over, row[x]);
                            }
                            continue;
                        }
                        button @ (Hit::Close | Hit::Minimize | Hit::Maximize | Hit::Restore) => {
                            let (a, b) = ((right - 7) % 20, v - 7);
                            // Centre a 16×15 bevel in the existing generous hit target.
                            let ink = match button {
                                Hit::Minimize => b == 12 && (6..12).contains(&a),
                                Hit::Maximize => {
                                    (5..=12).contains(&a)
                                        && (5..=12).contains(&b)
                                        && (a == 5 || a == 12 || b == 5 || b == 12)
                                }
                                Hit::Restore if a >= 7 && b >= 7 => {
                                    a <= 13 && b <= 13 && (a == 7 || a == 13 || b == 7 || b == 13)
                                }
                                Hit::Restore => {
                                    (5..=11).contains(&a)
                                        && (5..=11).contains(&b)
                                        && (a == 5 || a == 11 || b == 5 || b == 11)
                                }
                                _ => (6..=11).contains(&a) && (a == b || a + b == 17),
                            };
                            if !(1..=16).contains(&a) || !(1..=15).contains(&b) {
                                title_bg
                            } else if ink {
                                theme.ink
                            } else if a == 16 || b == 1 {
                                theme.light
                            } else if a == 1 || b == 15 {
                                theme.outline
                            } else {
                                theme.face
                            }
                        }
                        Hit::Title if active && (11..20).contains(&u) && (11..20).contains(&v) => {
                            theme.seal
                        }
                        Hit::Title if u >= text_x && right >= 12 + 20 * g.frame_buttons() => {
                            if let Some(alpha) = title.coverage(u - text_x, v) {
                                let blend = |a: u8, b: u8| {
                                    ((u32::from(a) * (255 - alpha) + u32::from(b) * alpha) / 255)
                                        as u8
                                };
                                let (Rgb(a, b, c), Rgb(d, e, f)) = (title_bg, title_fg);
                                Rgb(blend(a, d), blend(b, e), blend(c, f))
                            } else {
                                title_bg
                            }
                        }
                        Hit::Title => title_bg,
                        _ if u.min(v).min(right).min(bottom) == 0 => theme.outline,
                        _ if u == 1 || v == 1 => theme.light,
                        _ if right == 1 || bottom == 1 => theme.shadow,
                        _ => theme.face,
                    };
                    row[x] = pack(rgb);
                }
            }
            if let Some(menu) = self.menu {
                let b = menu.bounds;
                if let Some(part) = span(r, b, y) {
                    for x in part {
                        row[x] = pack(menu.color(x as u32, y, b));
                    }
                }
            }
            if !self.plane
                && let Some(span) = span(r, cursor, y)
            {
                for x in span {
                    match pointer::sample(
                        self.picking,
                        (x - self.x as usize) as u8,
                        (y - self.y) as u8,
                    ) {
                        Some(false) => row[x] = paper,
                        Some(true) => row[x] = ink,
                        _ => {}
                    }
                }
            }
        }
    }
}

/// What `windowd` draws over the lowest lines of the sheet, as ARGB: the edge of the
/// desktop, its shadow, and a handle of 54 x 4. `up` counts from 1 at the edge.
fn edge(line: Rgb, x: u32, width: u32, up: u32) -> u32 {
    let left = (width.saturating_sub(HANDLE)) / 2;
    if up == 1 || matches!(up, 6 | 9) && (left..left + HANDLE).contains(&x) {
        let Rgb(r, g, b) = line;
        return u32::from_be_bytes([255, r, g, b]);
    }
    // Black, from a fifth to nothing.
    (10u32.saturating_sub(up) * 6) << 24
}
const HANDLE: u32 = 54;

fn span(damage: Rect, layer: Rect, y: u32) -> Option<std::ops::Range<usize>> {
    if y < layer.y || y >= layer.y + layer.h {
        return None;
    }
    let x = damage.x.max(layer.x);
    let end = (damage.x + damage.w).min(layer.x + layer.w);
    (x < end).then_some(x as usize..end as usize)
}
