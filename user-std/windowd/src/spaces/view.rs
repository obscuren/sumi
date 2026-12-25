//! The desktop on its way to another room, for `slide.rs`. Nothing here changes a
//! window: its layer in the scene is in the last place already.
use super::{layers::How, room::is_popup, *};
use sumi_proto::screen::Rect;

impl Spaces {
    /// Shows this scene with the upper edge of the desktop at `edge`.
    pub(crate) fn view(&self, s: &mut Scene, edge: u32) {
        let top = if crate::slide::covered(s) { 0 } else { edge };
        let last = *s;
        // A dialog counts from its window, so the windows come first.
        for dialogs in [false, true] {
            for at in 0..layers::CAPACITY {
                let Some(l) = last.layers.slots[at].filter(|l| {
                    let g = l.image.geometry;
                    g.role == 0 && g.relative.is_some() == dialogs
                }) else {
                    continue;
                };
                if let Some(g) = self.on_the_way(&last, s, &l, top)
                    && let Some(l) = &mut s.layers.slots[at]
                {
                    l.image.geometry = g;
                }
            }
        }
        self.view_sheet(s, edge);
        s.layers.order_roles();
    }
    /// Where this window is shown now. None: where it is.
    fn on_the_way(&self, last: &Scene, view: &Scene, l: &Layer, top: u32) -> Option<Geometry> {
        let now = l.image.geometry;
        let e = &self.history[self.position(l.image.surface)?];
        if is_popup(&now) || now.mode == FULLSCREEN || !self.follows(&now) {
            return None;
        }
        let parent = |s: &Scene| {
            let id = now.relative?.parent;
            let l = s.layers.iter().find(|l| l.image.surface == id)?;
            Some(l.image.geometry)
        };
        let normal = self.full(e, now, parent(last));
        let e = Entry { normal, ..*e };
        let room = Room { top, ..self.room };
        Some(self.fit(&e, room, now, parent(view)).0)
    }
    /// The sheet fills the room, and its picture hangs from the edge. A closed one
    /// is shown until it is out of sight.
    fn view_sheet(&self, s: &mut Scene, edge: u32) {
        let Some(sheet) = &self.sheet else { return };
        let Some(i) = self.position(sheet.id) else {
            return;
        };
        let content = Rect {
            x: 0,
            y: 0,
            w: self.room.output.0,
            h: edge,
        };
        if self.open_sheet().is_none() {
            if let Some(mut l) = self.history[i].parked.filter(|_| edge != 0) {
                l.image.geometry.content = content;
                // There is a slot: it holds no more layers than there are surfaces.
                let _ = s.layers.set(l, How::Behind);
            }
            return;
        }
        let mut slots = s.layers.slots.iter_mut().flatten();
        if let Some(l) = slots.find(|l| l.image.surface == sheet.id) {
            s.cut = l.image.geometry.content.h as i32 - edge as i32;
            l.image.geometry.content = content;
        }
    }
}
