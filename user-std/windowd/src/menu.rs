//! Reserved recovery UI. It is rendered in the seat image and needs no
//! client reply, window decorations, menu service or shell connection.
use sumi_proto::{screen::Rect, window::AttachedDesktop};
use sumi_style::{FACE, INK, OUTLINE, Rgb, TITLE_ACTIVE, TITLE_ACTIVE_TEXT};
const ITEMS: [(&str, u16); 5] = [
    ("Restore      R", 0x15),
    ("Minimise     N", 0x11),
    ("Fullscreen   F", 9),
    ("Close        C", 6),
    ("Detach       X", 0x1b),
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Menu {
    pub id: u64,
    pub selected: usize,
}
impl Menu {
    pub fn choose(&mut self, key: u16) -> Option<u16> {
        match key {
            0x52 => {
                self.selected = (self.selected + ITEMS.len() - 1) % ITEMS.len();
                None
            }
            0x51 => {
                self.selected = (self.selected + 1) % ITEMS.len();
                None
            }
            0x28 => Some(ITEMS[self.selected].1),
            0x29 => Some(0),
            _ => ITEMS.iter().find(|i| i.1 == key).map(|i| i.1),
        }
    }
    pub fn bounds(l: &AttachedDesktop) -> Rect {
        let (w, h) = (202.min(l.width), 158.min(l.height));
        Rect {
            x: (l.width - w) / 2,
            y: (l.height - h) / 2,
            w,
            h,
        }
    }
    pub fn color(self, x: u32, y: u32, b: Rect) -> Rgb {
        use sumi_font::{CELL_H, CELL_W, glyph};
        let (u, v) = ((x - b.x) as usize, (y - b.y) as usize);
        if u == 0 || v == 0 || u + 1 == b.w as usize || v + 1 == b.h as usize {
            return OUTLINE;
        }
        let line = v.saturating_sub(1) / 26;
        let active = line == self.selected + 1;
        if v == 26 {
            return OUTLINE;
        }
        let (fg, bg) = if line == 0 {
            (INK, sumi_style::FACE_PRESSED)
        } else if active {
            (TITLE_ACTIVE_TEXT, TITLE_ACTIVE)
        } else {
            (INK, FACE)
        };
        let text = if line == 0 {
            "Window"
        } else {
            ITEMS.get(line - 1).map_or("", |i| i.0)
        };
        let py = ((v - 1) % 26).wrapping_sub(26usize.saturating_sub(CELL_H) / 2);
        if u < 14 || py >= CELL_H {
            return bg;
        }
        let col = u - 14;
        let Some(c) = text.as_bytes().get(col / CELL_W) else {
            return bg;
        };
        let a = glyph(char::from(*c))[py * CELL_W + col % CELL_W] as u32;
        let mix =
            |a0: u8, b0: u8| ((u32::from(a0) * a + u32::from(b0) * (255 - a) + 127) / 255) as u8;
        Rgb(mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
    }
}
