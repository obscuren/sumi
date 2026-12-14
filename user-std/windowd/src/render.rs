//! Reconstruct each dirty span from the scene. The cursor is always last.
use crate::state::Hit;
use sumi_proto::{screen::Rect, window::AttachedDesktop};
use sumi_style::{
    BEVEL_LIGHT, BEVEL_SHADOW, DESK, FACE, FACE_PRESSED, INK, OUTLINE, PAPER, Rgb, TITLE_ACTIVE,
    TITLE_ACTIVE_TEXT,
};

// Hotspot at (0,0). Paper outline, ink fill, inverted while pressed.
const ARROW: [&[u8]; 21] = [
    b"o",
    b"oo",
    b"o#o",
    b"o##o",
    b"o###o",
    b"o####o",
    b"o#####o",
    b"o######o",
    b"o#######o",
    b"o########o",
    b"o#########o",
    b"o##########o",
    b"o###########o",
    b"o#######oooooo",
    b"o###oo##o",
    b"o##o o###o",
    b"o#o   o##o",
    b"oo    o###o",
    b"o      o##o",
    b"       ooo",
    b"        o",
];

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Scene {
    pub x: u32,
    pub y: u32,
    pub focused: bool,
    pub menu: Option<crate::menu::Menu>,
    pub layers: crate::layers::Stack,
    pub buttons: u8,
    pub picking: bool,
    #[cfg(feature = "desktop-tests")]
    pub marker: u8,
    #[cfg(feature = "desktop-tests")]
    pub tile: Option<Rect>,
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
            w: 14,
            h: ARROW.len() as u32,
        }
    }
    pub fn draw<const CULL: bool>(
        self,
        l: &AttachedDesktop,
        pixels: &mut [u32],
        r: Rect,
        store: &crate::layers::Store,
        #[cfg(feature = "desktop-tests")] fixture: &[u32],
    ) {
        let fmt = sumi_blit::Format {
            red_shift: l.red_shift,
            green_shift: l.green_shift,
            blue_shift: l.blue_shift,
        };
        let pack = |c: Rgb| fmt.pixel(c.0, c.1, c.2);
        let (ink, paper) = if self.buttons == 0 {
            (pack(INK), pack(PAPER))
        } else {
            (pack(PAPER), pack(INK))
        };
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
            row[r.x as usize..(r.x + r.w) as usize].fill(pack(DESK));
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
                let title = &back.title;
                let (title_bg, title_fg) = if self.focused && self.layers.top() == Some(layer) {
                    (TITLE_ACTIVE, TITLE_ACTIVE_TEXT)
                } else {
                    (sumi_style::TITLE_INACTIVE, sumi_style::TITLE_INACTIVE_TEXT)
                };

                let g = image.geometry;
                let outer = g.outer();
                let c = g.content;
                for x in range {
                    let (u, v) = (x as u32 - outer.x, y - outer.y);
                    let right = outer.w - u - 1;
                    let bottom = outer.h - v - 1;
                    let rgb = match g.hit(x as u32, y) {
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
                                pack(FACE)
                            };
                            continue;
                        }
                        Hit::Close => {
                            let (a, b) = (right - 7, v - 7);
                            if (4..14).contains(&a)
                                && (4..14).contains(&b)
                                && (a.abs_diff(b) <= 1 || (a + b).abs_diff(17) <= 1)
                            {
                                INK
                            } else if a == 17 || b == 0 {
                                BEVEL_LIGHT
                            } else if a == 0 || b == 17 {
                                OUTLINE
                            } else {
                                FACE
                            }
                        }
                        Hit::Grip if right > 0 && bottom > 0 => match (right + bottom) % 5 {
                            0 => OUTLINE,
                            1 => BEVEL_LIGHT,
                            _ => FACE,
                        },
                        Hit::Title if (9..21).contains(&u) && (10..22).contains(&v) => {
                            if (u < 15) ^ (v < 16) {
                                BEVEL_LIGHT
                            } else {
                                FACE_PRESSED
                            }
                        }
                        Hit::Title if u >= 29 && right >= 32 => {
                            use sumi_font::{CELL_H, CELL_W, glyph};
                            let col = (u - 29) as usize;
                            let line =
                                (v as usize).wrapping_sub(16usize.saturating_sub(CELL_H / 2));
                            if line < CELL_H
                                && let Some(ch) = title.chars().nth(col / CELL_W)
                            {
                                let alpha = glyph(ch)[line * CELL_W + col % CELL_W] as u32;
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
                        _ if u.min(v).min(right).min(bottom) == 0 => OUTLINE,
                        _ if u == 1 || v == 1 => BEVEL_LIGHT,
                        _ if right == 1 || bottom == 1 => BEVEL_SHADOW,
                        _ => FACE,
                    };
                    row[x] = pack(rgb);
                }
            }
            if let Some(menu) = self.menu {
                let b = crate::menu::Menu::bounds(l);
                if let Some(part) = span(r, b, y) {
                    for x in part {
                        row[x] = pack(menu.color(x as u32, y, b));
                    }
                }
            }
            if let Some(span) = span(r, cursor, y) {
                let mask = ARROW[(y - self.y) as usize];
                for x in span {
                    if self.picking {
                        let a = x - self.x as usize;
                        let b = (y - self.y) as usize;
                        if a == 0 || b == 0 {
                            row[x] = ink;
                        } else if a == 1 || b == 1 {
                            row[x] = paper;
                        }
                        continue;
                    }
                    match mask.get(x - self.x as usize) {
                        Some(b'o') => row[x] = paper,
                        Some(b'#') => row[x] = ink,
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
