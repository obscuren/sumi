//! Scene metadata is copied for each seat submission. Pixel storage belongs
//! only to the current scene, so an old acknowledgement never pins a client.
use crate::state::Image;
use std::collections::BTreeMap;
use sumi_proto::{NO_SPACE, Status, screen::Rect};

pub(crate) const CAPACITY: usize = crate::family::ROOTS
    + crate::family::TRANSIENTS
    + sumi_proto::window::admission::Component::ALL.len()
    // The panel's pop-up and the sheet.
    + 2;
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
/// No gaps: the free places are at the end.
pub(super) type Coming = [Option<u64>; CAPACITY];
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub(crate) struct Stack {
    key: Option<u64>,
    /// New windows on top, the newest last. Each has the keys once a frame has shown it.
    pub(super) coming: Coming,
    pub(super) slots: [Option<Layer>; CAPACITY],
}
impl Stack {
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Layer> + Clone {
        self.slots.iter().flatten()
    }
    pub fn top(&self) -> Option<&Layer> {
        self.iter()
            .find(|l| Some(l.image.surface) == self.key)
            .or_else(|| {
                let mut all = self.iter().rev().filter(|l| l.image.geometry.takes_keys());
                // The one behind those that wait, if there is one.
                let behind = |l: &&Layer| !self.coming.contains(&Some(l.image.surface));
                all.clone().find(behind).or_else(|| all.next())
            })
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
        let before = *self;
        self.slots
            .sort_by_key(|slot| match slot.map(|l| l.image.geometry.role) {
                Some(BACKGROUND) => 0,
                Some(PANEL) if full => 1,
                Some(TRAY) if full => 2,
                Some(PANEL) => 7,
                Some(TRAY) => 8,
                Some(OVERLAY) => 9,
                Some(_) => slot.map_or(3, |l| 3 + before.over_sheet(&l)),
                None => 10,
            });
    }
    /// 0 below the sheet, 1 the sheet, 2 a child of a window that would make
    /// room but is too high for what is left, 3 a child of the sheet.
    fn over_sheet(&self, l: &Layer) -> u8 {
        use sumi_proto::window::desktop::SHEET;
        let mut layers = self.iter().map(|l| l.image);
        let Some(sheet) = layers.find(|i| i.geometry.role == SHEET) else {
            return 0;
        };
        let g = l.image.geometry;
        if l.image.surface == sheet.surface {
            return 1;
        }
        let Some(r) = g.relative else {
            return 0;
        };
        if r.parent == sheet.surface {
            return 3;
        }
        let parent = self.iter().find(|p| p.image.surface == r.parent);
        let reaches = g.outer().y < sheet.geometry.outer().h;
        u8::from(reaches && parent.is_some_and(|p| p.image.geometry.policy)) * 2
    }
    pub fn set(&mut self, layer: Layer) -> Result<bool, Status> {
        let old = self.position(layer.image.surface);
        let i = old.unwrap_or_else(|| self.iter().count());
        *self.slots.get_mut(i).ok_or(NO_SPACE)? = Some(layer);
        if old.is_none() && layer.image.geometry.takes_keys() {
            self.key = Some(layer.image.surface);
            self.coming = Default::default();
        }
        self.order_roles();
        Ok(old.is_none())
    }
    /// A layer that is only to be seen. The one in front stays the one in front.
    pub fn add_behind(&mut self, layer: Layer) {
        let front = self.top().map(|l| l.image.surface);
        // There is a slot: it holds no more layers than there are surfaces.
        if self.set(layer).is_ok() {
            self.key = front;
        }
    }
    pub fn remove(&mut self, id: u64) -> bool {
        let Some(i) = self.position(id) else {
            return false;
        };
        if self.key == Some(id) {
            self.key = None;
        }
        if let Some(i) = self.coming.iter().position(|c| *c == Some(id)) {
            self.coming[i..].rotate_left(1);
            self.coming[CAPACITY - 1] = None;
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
        self.coming = Default::default();
        self.order_roles();
        true
    }
    /// Who has the keys, and which windows wait.
    pub fn keys(&self) -> (Option<u64>, Coming) {
        (self.top().map(|l| l.image.surface), self.coming)
    }
    /// The window that `set` has just added waits, too. The keys are as they were before.
    pub fn wait_behind(&mut self, (key, coming): (Option<u64>, Coming)) {
        self.coming = coming;
        if let Some(free) = self.coming.iter_mut().find(|c| c.is_none()) {
            *free = self.key;
        }
        self.key = key;
    }
    /// This window has the keys if it waited. Those that came later still wait.
    pub fn settle(&mut self, id: u64) -> bool {
        let Some(i) = self.coming.iter().position(|c| *c == Some(id)) else {
            return false;
        };
        self.key = Some(id);
        self.coming[..=i].fill(None);
        self.coming.rotate_left(i + 1);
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
