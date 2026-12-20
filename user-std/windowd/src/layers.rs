//! Scene metadata is copied for each seat submission. Pixel storage belongs
//! only to the current scene, so an old acknowledgement never pins a client.
use crate::state::Image;
use std::collections::BTreeMap;
use sumi_proto::{NO_SPACE, Status, screen::Rect};

pub(crate) const CAPACITY: usize = crate::family::ROOTS
    + crate::family::TRANSIENTS
    + sumi_proto::window::admission::Component::ALL.len()
    + 1;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Layer {
    pub image: Image,
    pub source: (u32, u32),
    pub alpha: bool,
}
pub(crate) struct Content {
    pub pixels: Vec<u32>,
    pub title: String,
    pub caption: crate::caption::Caption,
}
pub(crate) type Store = BTreeMap<u64, Content>;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub(crate) struct Stack {
    key: Option<u64>,
    pub(super) slots: [Option<Layer>; CAPACITY],
}
impl Stack {
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Layer> {
        self.slots.iter().flatten()
    }
    pub fn top(&self) -> Option<&Layer> {
        self.iter()
            .find(|l| Some(l.image.surface) == self.key)
            .or_else(|| self.iter().rev().find(|l| l.image.geometry.takes_keys()))
    }
    pub fn top_mut(&mut self) -> Option<&mut Layer> {
        let id = self.top()?.image.surface;
        let i = self.position(id)?;
        self.slots[i].as_mut()
    }
    fn position(&self, id: u64) -> Option<usize> {
        self.iter().position(|l| l.image.surface == id)
    }
    pub fn order_roles(&mut self) {
        use sumi_proto::window::{FULLSCREEN, desktop::*};
        if !self.iter().any(|w| w.image.geometry.role != 0) {
            return;
        }
        let full = self.iter().any(|w| w.image.geometry.mode == FULLSCREEN);
        self.slots
            .sort_by_key(|slot| match slot.map(|l| l.image.geometry.role) {
                Some(BACKGROUND) => 0,
                Some(PANEL) if full => 1,
                Some(TRAY) if full => 2,
                Some(PANEL) => 4,
                Some(TRAY) => 5,
                Some(OVERLAY) => 6,
                Some(_) => 3,
                None => 7,
            });
    }
    pub fn set(&mut self, layer: Layer) -> Result<bool, Status> {
        let old = self.position(layer.image.surface);
        let i = old.unwrap_or_else(|| self.iter().count());
        *self.slots.get_mut(i).ok_or(NO_SPACE)? = Some(layer);
        if old.is_none() && layer.image.geometry.takes_keys() {
            self.key = Some(layer.image.surface);
        }
        self.order_roles();
        Ok(old.is_none())
    }
    pub fn remove(&mut self, id: u64) -> bool {
        let Some(i) = self.position(id) else {
            return false;
        };
        if self.key == Some(id) {
            self.key = None;
        }
        self.slots[i..].rotate_left(1);
        self.slots[CAPACITY - 1] = None;
        true
    }
    pub fn raise(&mut self, id: u64) -> bool {
        let Some(i) = self.position(id) else {
            return false;
        };
        let g = self.slots[i].unwrap().image.geometry;
        if !g.takes_keys() {
            return false;
        }
        let root = g.owner(id);
        let child = self
            .iter()
            .find(|l| l.image.geometry.relative.is_some_and(|r| r.parent == root))
            .map(|l| l.image.surface);
        let count = self.iter().count();
        for key in [Some(root), child].into_iter().flatten() {
            if let Some(at) = self.position(key) {
                self.slots[at..count].rotate_left(1);
            }
        }
        self.key = Some(id);
        self.order_roles();
        true
    }
    pub fn visible(&self, id: u64) -> bool {
        let Some(i) = self.position(id) else {
            return false;
        };
        let r = self.slots[i].unwrap().image.geometry.outer();
        let above = || {
            self.slots[i + 1..]
                .iter()
                .flatten()
                .filter(|l| !l.alpha)
                .map(|l| {
                    use sumi_proto::window::desktop::{OVERLAY, TRAY};
                    let g = l.image.geometry;
                    if matches!(g.role, OVERLAY | TRAY) {
                        g.mask.clip_bounds(g.outer())
                    } else {
                        g.outer()
                    }
                })
        };
        !covered(r, above)
    }
}
/// Coverage is constant between consecutive horizontal edges. On each
/// band extend a prefix along x with every interval touching that prefix.
/// Bounded by the stack size, independent of pixel area, no allocations.
fn covered<I: Iterator<Item = Rect>>(r: Rect, planes: impl Fn() -> I) -> bool {
    let mut y = r.y;
    while y < r.y + r.h {
        let mut next = r.y + r.h;
        let mut x = r.x;
        while x < r.x + r.w {
            let before = x;
            for a in planes() {
                if y >= a.y && y < a.y + a.h && a.x <= x && x < a.x + a.w {
                    x = a.x + a.w;
                    next = next.min(a.y + a.h);
                }
            }
            if x == before {
                return false;
            }
        }
        y = next;
    }
    true
}
/// Input is little-endian ARGB. The destination uses the seat's byte order.
pub fn over(f: sumi_blit::Format, s: u32, d: u32) -> u32 {
    let a = s >> 24;
    if a == 0 {
        return d;
    }
    let c = |src: u32, shift: u8| {
        let v = (src & 255).min(a);
        v + (((d >> shift) & 255) * (255 - a) + 127) / 255
    };
    (c(s >> 16, f.red_shift) << f.red_shift)
        | (c(s >> 8, f.green_shift) << f.green_shift)
        | (c(s, f.blue_shift) << f.blue_shift)
}
