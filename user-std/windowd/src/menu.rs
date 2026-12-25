//! Reserved recovery UI. It is rendered in the seat image and needs no
//! client reply, window decorations, menu service or shell connection.
use crate::caption::Caption;
use sumi_proto::{screen::Rect, window::AttachedDesktop};
use sumi_style::{FACE, INK, INK_DIM, OUTLINE, Rgb, SELECTION, SELECTION_TEXT};
/// What the menu can do, by the key that does it.
pub const RESTORE: u16 = 0x15;
pub const MAXIMISE: u16 = 0x10;
pub const FULL_SCREEN: u16 = 9;
pub const NEXT_WORKSPACE: u16 = 0x1a;
const ITEMS: [(&str, u16, &str); 7] = [
    ("Restore", RESTORE, "R"),
    ("Minimise", 0x11, "N"),
    ("Maximise", MAXIMISE, "M"),
    ("Fullscreen", FULL_SCREEN, "F"),
    ("To next workspace", NEXT_WORKSPACE, "W"),
    ("Detach", 0x1b, "X"),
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
    /// The place in `ITEMS` of each row, and how many there are.
    rows: [usize; ITEMS.len()],
    count: usize,
    pressed: Option<usize>,
}
impl Menu {
    pub fn choose(&mut self, key: u16) -> Option<u16> {
        if self.pressed.is_some() && key != 0x29 {
            return None;
        }
        match key {
            0x52 => {
                self.selected = (self.selected + self.count - 1) % self.count;
                None
            }
            0x51 => {
                self.selected = (self.selected + 1) % self.count;
                None
            }
            0x4a => {
                self.selected = 0;
                None
            }
            0x4d => {
                self.selected = self.count - 1;
                None
            }
            0x28 => Some(self.item(self.selected)),
            0x29 => Some(0),
            // A letter means the same in every menu, also if there is no row for it.
            _ => ITEMS.iter().find(|i| i.1 == key).map(|i| i.1),
        }
    }
    fn item(&self, row: usize) -> u16 {
        ITEMS[self.rows[row]].1
    }
    /// With a row for all that is `offered` for this window. That holds for Close at least.
    pub fn new(
        id: u64,
        l: &AttachedDesktop,
        bottom: u32,
        anchor: Option<(u32, u32)>,
        offered: impl Fn(u16) -> bool,
    ) -> Self {
        let (mut rows, mut count) = ([0; ITEMS.len()], 0);
        for (at, item) in ITEMS.iter().enumerate() {
            if offered(item.1) {
                rows[count] = at;
                count += 1
            }
        }
        let height = l.height.saturating_sub(bottom);
        let w = 202.min(l.width);
        let h = (26 * (count as u32 + 1) + 2).min(height);
        let (x, y) = anchor.unwrap_or(((l.width - w) / 2, (height - h) / 2));
        Self {
            id,
            selected: 0,
            rows,
            count,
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
            self.item(pressed)
        } else {
            0
        })
    }
    #[cfg(test)]
    pub fn names(&self) -> Vec<&'static str> {
        self.rows[..self.count]
            .iter()
            .map(|at| ITEMS[*at].0)
            .collect()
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
            let (label, key) = &labels().rows[self.rows[line as usize - 1]];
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
            rows: [0, 1, 2, 3, 4, 5, 6],
            count: 7,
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
    /// Whether the row reads so, with this letter at the right.
    fn reads(menu: Menu, row: usize, name: &str, letter: &str) -> bool {
        let b = menu.bounds;
        let (name, letter) = (Caption::label(name), Caption::label(letter));
        let right = b.w - 13 - letter.width();
        let selected = row == menu.selected;
        let bg = if selected { SELECTION } else { FACE };
        (1..25).all(|v| {
            (1..b.w - 1).all(|u| {
                let inked = |text: &Caption, start| {
                    let at = text.coverage(u32::wrapping_sub(u, start), v + 3);
                    at.is_some_and(|covered| covered > 0)
                };
                let y = b.y + 27 + 26 * row as u32 + v;
                let drawn = menu.color(b.x + u, y, b) != bg;
                drawn == (inked(&name, 13) || inked(&letter, right))
            })
        })
    }
    #[test]
    fn a_row_does_what_it_says() {
        let does = [
            (0x15, "Restore", "R"),
            (0x11, "Minimise", "N"),
            (0x10, "Maximise", "M"),
            (9, "Fullscreen", "F"),
            (0x1a, "To next workspace", "W"),
            (0x1b, "Detach", "X"),
            (6, "Close", "C"),
        ];
        let l = AttachedDesktop {
            generation: 1,
            width: 1280,
            height: 800,
            stride: 1280,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        };
        // With each choice of the others beside Close.
        for some in 0..64u32 {
            let offered = |key| {
                let at = does.iter().position(|row| row.0 == key).unwrap();
                at == 6 || some & (1 << at) != 0
            };
            let menu = Menu::new(1, &l, 30, None, offered);
            assert_eq!(menu.count as u32, some.count_ones() + 1);
            for row in 0..menu.count {
                let mut menu = menu;
                for _ in 0..row {
                    menu.choose(0x51);
                }
                let key = menu.choose(0x28).unwrap();
                for (code, name, letter) in does {
                    let same = reads(menu, row, name, letter);
                    assert_eq!(same, code == key, "{some:#b}: {name} on row {row}");
                }
            }
        }
    }
}
