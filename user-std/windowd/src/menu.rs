//! Reserved recovery UI. It is rendered in the seat image and needs no
//! client reply, window decorations, menu service or shell connection.
use crate::caption::Caption;
use sumi_proto::{screen::Rect, window::AttachedDesktop};
use sumi_style::{FACE, INK, INK_DIM, OUTLINE, Rgb, SELECTION, SELECTION_TEXT};
const ITEMS: [(&str, u16, &str); 7] = [
    ("Restore", 0x15, "R"),
    ("Minimise", 0x11, "N"),
    ("Fullscreen", 9, "F"),
    ("Detach", 0x1b, "X"),
    ("Maximise", 0x10, "M"),
    ("To next workspace", 0x1a, "W"),
    ("Close", 6, "C"),
];
struct Labels {
    heading: Caption,
    rows: [(Caption, Caption); ITEMS.len()],
}
fn labels() -> &'static Labels {
    static LABELS: std::sync::OnceLock<Labels> = std::sync::OnceLock::new();
    LABELS.get_or_init(|| Labels {
        heading: Caption::new("Window", 13),
        rows: ITEMS.map(|(label, _, key)| (Caption::label(label), Caption::label(key))),
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Menu {
    pub id: u64,
    pub selected: usize,
    pub bounds: Rect,
    pressed: Option<usize>,
}
impl Menu {
    pub fn choose(&mut self, key: u16) -> Option<u16> {
        if self.pressed.is_some() && key != 0x29 {
            return None;
        }
        match key {
            0x52 => {
                self.selected = (self.selected + ITEMS.len() - 1) % ITEMS.len();
                None
            }
            0x51 => {
                self.selected = (self.selected + 1) % ITEMS.len();
                None
            }
            0x4a => {
                self.selected = 0;
                None
            }
            0x4d => {
                self.selected = ITEMS.len() - 1;
                None
            }
            0x28 => Some(ITEMS[self.selected].1),
            0x29 => Some(0),
            _ => ITEMS.iter().find(|i| i.1 == key).map(|i| i.1),
        }
    }
    pub fn new(id: u64, l: &AttachedDesktop, bottom: u32, anchor: Option<(u32, u32)>) -> Self {
        let height = l.height.saturating_sub(bottom);
        let w = 202.min(l.width);
        let h = (26 * (ITEMS.len() as u32 + 1) + 2).min(height);
        let (x, y) = anchor.unwrap_or(((l.width - w) / 2, (height - h) / 2));
        Self {
            id,
            selected: 0,
            pressed: None,
            bounds: Rect {
                x: x.min(l.width - w),
                y: y.min(height - h),
                w,
                h,
            },
        }
    }
    pub fn point(&mut self, x: u32, y: u32) -> Option<usize> {
        let b = self.bounds;
        let (u, v) = (x.wrapping_sub(b.x), y.wrapping_sub(b.y));
        if u > 0 && u < b.w.saturating_sub(1) && v > 26 && v < b.h.saturating_sub(1) {
            self.selected = ((v - 1) / 26 - 1) as usize;
            return Some(self.selected);
        }
        None
    }
    pub fn button(&mut self, x: u32, y: u32, down: bool) -> Option<u16> {
        let row = self.point(x, y);
        if down {
            self.pressed = row;
            return row.is_none().then_some(0);
        }
        let pressed = self.pressed.take()?;
        Some(if row == Some(pressed) {
            ITEMS[pressed].1
        } else {
            0
        })
    }
    pub fn color(self, x: u32, y: u32, b: Rect) -> Rgb {
        let (u, v) = (x - b.x, y - b.y);
        if u == 0 || v == 0 || u + 1 == b.w || v + 1 == b.h || v == 26 {
            return OUTLINE;
        }
        let line = (v - 1) / 26;
        let active = line as usize == self.selected + 1;
        let bg = if active {
            SELECTION
        } else if line == 0 {
            sumi_style::FACE_PRESSED
        } else {
            FACE
        };
        let row = (v - 1) % 26;
        if row == 0 || row == 25 {
            return bg;
        }
        let (caption, start, ink) = if line == 0 {
            (&labels().heading, 13, INK)
        } else {
            let (label, key) = &labels().rows[line as usize - 1];
            let right = b.w.saturating_sub(13 + key.width());
            if u >= right {
                (key, right, INK_DIM)
            } else {
                (label, 13, INK)
            }
        };
        let fg = if active { SELECTION_TEXT } else { ink };
        let Some(a) = caption.coverage(u.wrapping_sub(start), row + 3) else {
            return bg;
        };
        let mix =
            |a0: u8, b0: u8| ((u32::from(a0) * a + u32::from(b0) * (255 - a) + 127) / 255) as u8;
        Rgb(mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_retains_the_frame_and_shortcuts_share_a_right_edge() {
        let b = Rect {
            x: 0,
            y: 0,
            w: 202,
            h: 210,
        };
        let mut menu = Menu {
            id: 1,
            selected: 0,
            bounds: b,
            pressed: None,
        };
        for i in 0..ITEMS.len() {
            let y = 27 + i as u32 * 26;
            assert_eq!(menu.point(5, y + 10), Some(i));
            assert_eq!(menu.color(0, y + 10, b), OUTLINE);
            assert_eq!(menu.color(5, y + 10, b), SELECTION);
            assert!((y..y + 26).any(|v| (175..190).any(|u| menu.color(u, v, b) != SELECTION)));
        }
        assert_eq!(menu.choose(0x28), Some(6));
    }
}
