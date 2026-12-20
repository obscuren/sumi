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
                let (title_bg, title_fg) = if self.focused && self.layers.top() == Some(layer) {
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
                            row[x] = if sx < w && sy < h {
                                let p = back.pixels[(sy * w + sx) as usize];
                                if layer.alpha {
                                    crate::layers::over(fmt, p, row[x])
                                } else {
                                    p
                                }
                            } else {
                                pack(theme.face)
                            };
                            continue;
                        }
                        button @ (Hit::Close | Hit::Minimize | Hit::Maximize | Hit::Restore) => {
                            let (a, b) = ((right - 7) % 20, v - 7);
                            let ink = match button {
                                Hit::Minimize => b >= 12,
                                Hit::Maximize => a == 4 || a == 13 || b <= 5 || b == 13,
                                Hit::Restore if a >= 7 && b >= 7 => {
                                    a == 7 || a == 13 || b <= 8 || b == 13
                                }
                                Hit::Restore => {
                                    a <= 10 && b <= 10 && (a == 4 || a == 10 || b <= 5 || b == 10)
                                }
                                _ => a.abs_diff(b) <= 1 || (a + b).abs_diff(17) <= 1,
                            };
                            if (4..14).contains(&a) && (4..14).contains(&b) && ink {
                                theme.ink
                            } else if a == 17 || b == 0 {
                                theme.light
                            } else if a == 0 || b == 17 {
                                theme.outline
                            } else {
                                theme.face
                            }
                        }
                        Hit::Grip if right > 0 && bottom > 0 => match (right + bottom) % 5 {
                            0 => theme.outline,
                            1 => theme.light,
                            _ => theme.face,
                        },
                        Hit::Title if (9..21).contains(&u) && (10..22).contains(&v) => {
                            if (u < 15) ^ (v < 16) {
                                theme.light
                            } else {
                                theme.pressed
                            }
                        }
                        Hit::Title if u >= 29 && right >= 12 + 20 * g.frame_buttons() => {
                            if let Some(alpha) = title.coverage(u - 29, v) {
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

fn span(damage: Rect, layer: Rect, y: u32) -> Option<std::ops::Range<usize>> {
    if y < layer.y || y >= layer.y + layer.h {
        return None;
    }
    let x = damage.x.max(layer.x);
    let end = (damage.x + damage.w).min(layer.x + layer.w);
    (x < end).then_some(x as usize..end as usize)
}
