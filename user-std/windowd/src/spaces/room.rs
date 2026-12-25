//! Room at the top is borrowed. `Entry::normal` is a window's place in the full
//! desktop, and what is shown is computed from it. So nothing adds up, and a
//! window that nobody touched gets back the same numbers. Two steps: `settle`
//! takes over what the person changed, `show` places the windows in a new room.
use super::*;
use sumi_proto::{
    screen::Rect,
    window::{POPUP, TOOLTIP},
};

/// Around the content, for a window that is neither fullscreen nor bare.
fn margins(g: &Geometry, mode: u8) -> (u32, u32) {
    if mode == FULLSCREEN || g.bare {
        (0, 0)
    } else {
        (4, 28)
    }
}
pub(super) fn bounds(g: &Geometry) -> Bounds {
    let r = g.outer();
    Bounds {
        x: r.x as i32,
        y: r.y as i32,
        w: r.w,
        h: r.h,
    }
}
/// `g` with its frame at `b`. `b` lies on the screen and is at least 132 high,
/// or as high as a frame that was there already.
pub(super) fn framed(g: Geometry, b: Bounds, mode: u8) -> Geometry {
    let (x, y) = margins(&g, mode);
    Geometry {
        content: Rect {
            x: b.x as u32 + x,
            y: b.y as u32 + y,
            w: b.w - 2 * x,
            h: b.h - y - x,
        },
        mode,
        ..g
    }
}
pub(super) fn output_of(room: Room, top: u32) -> Output {
    let (w, h) = room.output;
    Output {
        id: 1,
        bounds: Bounds { x: 0, y: 0, w, h },
        scale: 1,
        insets: [0, top, 0, room.bottom],
    }
}
pub(super) fn is_popup(g: &Geometry) -> bool {
    g.relative
        .is_some_and(|r| matches!(r.role, POPUP | TOOLTIP))
}
impl Spaces {
    pub(crate) fn position(&self, id: u64) -> Option<usize> {
        self.history.iter().position(|w| w.id == id)
    }
    pub(crate) fn layer(&self, s: &Scene, id: u64) -> Option<Layer> {
        let parked = self.history.iter().find(|w| w.id == id)?.parked;
        parked.or_else(|| s.layers.iter().find(|l| l.image.surface == id).copied())
    }
    fn parent(&self, s: &Scene, g: &Geometry) -> Option<Geometry> {
        Some(self.layer(s, g.relative?.parent)?.image.geometry)
    }
    /// The room for this window. One that cannot be resized gets none at the
    /// top and may lie under what is there, and so may its dialogs. A pop-up
    /// does not stay long enough.
    fn room_for(&self, g: &Geometry) -> Room {
        Room {
            top: if self.follows(g) { self.room.top } else { 0 },
            ..self.room
        }
    }
    pub(super) fn follows(&self, g: &Geometry) -> bool {
        match g.relative {
            Some(_) if is_popup(g) => false,
            Some(r) => self
                .position(r.parent)
                .is_some_and(|i| Self::places(&self.history[i].normal, self.room.output)),
            None => Self::places(g, self.room.output),
        }
    }
    /// The place in the full desktop of a window that is now at `now`. A dialog
    /// counts from its `parent`, whose own changes were taken over before.
    pub(super) fn full(&self, e: &Entry, now: Geometry, parent: Option<Geometry>) -> Geometry {
        if now.mode != NORMAL {
            return e.normal;
        }
        if e.room.top == 0 {
            return now;
        }
        if now.content == e.shown.content {
            return Geometry {
                content: e.normal.content,
                ..now
            };
        }
        let Some(parent) = parent else {
            let b = e
                .room
                .grow(bounds(&e.normal), bounds(&e.shown), bounds(&now));
            return framed(now, b, NORMAL);
        };
        let mut full = now;
        let y = i64::from(now.content.y) + i64::from(e.pushed) - i64::from(parent.content.y);
        full.content.y = self.below_parent(e, now.content, y);
        full
    }
    /// `y` below the content of its parent in the full desktop, on the screen.
    fn below_parent(&self, e: &Entry, c: Rect, y: i64) -> u32 {
        let from = self.parent_y(e.normal.relative.map_or(0, |r| r.parent));
        let lowest = i64::from(self.room.output.1) - i64::from(c.h) - 4;
        (from + y).clamp(28, lowest.max(28)) as u32
    }
    /// Where the content of this window begins in the full desktop.
    fn parent_y(&self, id: u64) -> i64 {
        let Some(e) = self.position(id).map(|i| &self.history[i]) else {
            return 0;
        };
        let mode = e.shown.mode;
        let b = output_of(self.room, 0).place(bounds(&e.normal), mode);
        let y = if mode == NORMAL {
            e.normal.content.y
        } else {
            b.y as u32 + margins(&e.normal, mode).1
        };
        y.into()
    }
    /// The frame that this layer would have without room at the top.
    pub(super) fn full_place(&self, layer: &Layer, l: &AttachedDesktop) -> Bounds {
        let g = layer.image.geometry;
        let Some(i) = self.position(layer.image.surface).filter(|_| g.role == 0) else {
            return bounds(&g);
        };
        let normal = bounds(&self.full(&self.history[i], g, None));
        if g.mode == NORMAL {
            return normal;
        }
        let room = Room {
            output: (l.width, l.height),
            ..self.room
        };
        output_of(room, 0).place(normal, g.mode)
    }
    /// Takes over what the person did to this window since it was last placed.
    pub(super) fn settle(&mut self, i: usize, now: Geometry, parent: Option<Geometry>) {
        if now.mode != NORMAL {
            return;
        }
        let normal = self.full(&self.history[i], now, parent);
        let w = &mut self.history[i];
        (w.normal, w.shown) = (normal, now);
    }
    /// How a window is shown in this room, by its place in the full desktop and
    /// the mode of `now`. For a dialog also how far an edge pushed it up.
    pub(super) fn fit(
        &self,
        e: &Entry,
        room: Room,
        now: Geometry,
        parent: Option<Geometry>,
    ) -> (Geometry, i32) {
        if e.normal.relative.is_some() {
            let (Some(parent), true) = (parent, room.top != 0) else {
                return (e.normal, 0);
            };
            let mut g = e.normal;
            let from = self.parent_y(g.owner(e.id));
            let wanted = i64::from(parent.content.y) + i64::from(g.content.y) - from;
            // One that is too high may lie over the room.
            let end = room.output.1.saturating_sub(room.bottom);
            let lowest = i64::from(end) - i64::from(g.content.h) - 4;
            let y = wanted.max(i64::from(room.top) + 28).min(lowest).max(28);
            g.content.y = y as u32;
            return (g, (wanted - y) as i32);
        }
        let b = match now.mode {
            NORMAL => room.shrink(bounds(&e.normal)),
            mode => output_of(room, room.top).place(bounds(&e.normal), mode),
        };
        (framed(now, b, now.mode), 0)
    }
    /// Where a window will be that has only sent its first picture.
    pub(crate) fn coming(&self, id: u64, g: Geometry) -> Geometry {
        let room = self.room_for(&g);
        match self.position(id) {
            Some(i) if room.top != 0 => self.fit(&self.history[i], room, g, None).0,
            _ => g,
        }
    }
    /// Up from the bar, as far as it has to.
    fn clear_bar(&mut self, i: usize, room: Room) {
        let w = &mut self.history[i];
        let b = bounds(&w.normal);
        if b.y as u32 + b.h > room.output.1.saturating_sub(room.bottom) {
            w.normal = framed(w.normal, output_of(room, 0).place(b, NORMAL), NORMAL);
        }
    }
    /// Gives each window in front its place in the present room. Those on other
    /// desktops and the minimised ones wait until they come back, so a hidden
    /// app is not told to resize.
    pub(super) fn show(&mut self, s: &mut Scene) {
        if self.room.output == (0, 0) {
            return;
        }
        let mut due: Vec<(usize, usize)> = Vec::new();
        for (at, layer) in s.layers.slots.iter().enumerate() {
            let Some(layer) = layer.filter(|l| l.image.geometry.role == 0) else {
                continue;
            };
            if let Some(i) = self.position(layer.image.surface)
                && self.history[i].room != self.room_for(&layer.image.geometry)
            {
                due.push((at, i));
            }
        }
        let geometry = |s: &Scene, at: usize| s.layers.slots[at].map(|l| l.image.geometry);
        // A dialog counts from its window, so windows come first, and all are
        // settled before one moves.
        due.sort_by_key(|&(_, i)| self.history[i].normal.relative.is_some());
        for &(at, i) in &due {
            if let Some(now) = geometry(s, at) {
                self.settle(i, now, self.parent(s, &now));
            }
        }
        for (at, i) in due {
            let Some(now) = geometry(s, at) else { continue };
            let room = self.room_for(&now);
            let places = now.relative.is_none() && Self::places(&now, room.output);
            if places && now.mode == NORMAL {
                self.clear_bar(i, room);
            }
            // The others keep their place, but a dialog follows its window.
            let follows = places || now.relative.is_some() && !is_popup(&now);
            let (g, pushed) = if follows && now.mode != FULLSCREEN {
                self.fit(&self.history[i], room, now, self.parent(s, &now))
            } else {
                (now, 0)
            };
            let w = &mut self.history[i];
            (w.shown, w.room, w.pushed) = (g, room, pushed);
            if g != now {
                self.moved.insert(self.history[i].id);
                if let Some(layer) = &mut s.layers.slots[at] {
                    layer.image.geometry = g;
                }
            }
        }
    }
    /// A client's new shape. A surface with a role gets its place this way too.
    pub(crate) fn reshape(&mut self, layer: &mut Layer, g: Geometry) {
        let now = layer.image.geometry;
        let i = self.position(layer.image.surface);
        let Some(i) = i.filter(|&i| g.role == 0 && self.history[i].room.output != (0, 0)) else {
            // Without a place from `show` there is nothing to keep.
            layer.image.geometry = g;
            return;
        };
        if g.bare == now.bare {
            let w = &mut self.history[i];
            for place in [&mut layer.image.geometry, &mut w.normal, &mut w.shown] {
                place.mask = g.mask;
            }
            return;
        }
        // The frame goes around the content, or away from it.
        self.settle(i, now, None);
        let room = self.history[i].room;
        let normal = &mut self.history[i].normal;
        (normal.bare, normal.mask) = (g.bare, g.mask);
        if !g.bare {
            let c = &mut normal.content;
            let most =
                |size: u32, content: u32, least: u32| size.saturating_sub(content + 4).max(least);
            c.x = c.x.clamp(4, most(room.output.0, c.w, 4));
            c.y = c.y.clamp(28, most(room.output.1, c.h, 28));
        }
        let normal = *normal;
        let new = if Self::places(&normal, room.output) {
            self.clear_bar(i, room);
            let mode = now.mode;
            self.fit(&self.history[i], room, Geometry { mode, ..normal }, None)
                .0
        } else {
            normal
        };
        self.history[i].shown = new;
        layer.image.geometry = new;
        if new != g {
            self.moved.insert(layer.image.surface);
        }
    }
    /// The same for a window that is minimised or on another desktop.
    pub(crate) fn reshape_parked(&mut self, id: u64, g: Geometry) {
        if let Some(i) = self.position(id)
            && let Some(mut layer) = self.history[i].parked.take()
        {
            self.reshape(&mut layer, g);
            self.history[i].parked = Some(layer);
        }
    }
    pub(crate) fn child_made(&mut self, id: u64, below: u32) {
        self.made.insert(id, (below, self.changes));
    }
    /// The first picture of a child. Its client counted from where its parent
    /// was on the screen when it asked, and there may be another room by now.
    pub(super) fn first_place(&mut self, e: &mut Entry, layer: &mut Layer, s: &Scene) {
        let g = layer.image.geometry;
        let made = self.made.remove(&e.id);
        let same = made.is_none_or(|(_, changes)| changes == self.changes);
        let room = self.room_for(&g);
        if is_popup(&g) {
            if !same {
                self.dismissed.insert(e.id);
            }
            return;
        }
        let Some(parent) = self.parent(s, &g).filter(|_| !same || room.top != 0) else {
            return;
        };
        let below = made.map_or(
            i64::from(g.content.y) - i64::from(parent.content.y),
            |(below, _)| below.into(),
        );
        if let Some(i) = g.relative.and_then(|r| self.position(r.parent)) {
            self.settle(i, parent, None);
        }
        e.normal.content.y = self.below_parent(e, g.content, below);
        let (new, pushed) = self.fit(e, room, g, Some(parent));
        (e.shown, e.room, e.pushed) = (new, room, pushed);
        layer.image.geometry = new;
        if new != g {
            self.moved.insert(e.id);
        }
    }
    /// The windows move, and pop-ups go. Those of the open sheet stay: it does
    /// not move, only its lower edge does.
    pub(super) fn dismiss_popups(&mut self, sheet: Option<u64>) {
        let old = self.changes;
        self.changes = old.wrapping_add(1);
        for (&id, (_, seen)) in &mut self.made {
            if *seen == old && sheet.is_some_and(|sheet| family::root_of(id) == sheet) {
                *seen = self.changes;
            }
        }
        for w in &self.history {
            if is_popup(&w.normal) && Some(w.normal.owner(w.id)) != sheet {
                self.dismissed.insert(w.id);
            }
        }
    }
    /// This surface gets another form. Its pop-ups go, also one that is asked
    /// for and not drawn yet.
    pub(super) fn dismiss_children(&mut self, id: u64) {
        for (&child, (_, seen)) in &mut self.made {
            if family::root_of(child) == id {
                *seen = self.changes.wrapping_sub(1);
            }
        }
        for w in &self.history {
            if is_popup(&w.normal) && w.normal.owner(w.id) == id {
                self.dismissed.insert(w.id);
            }
        }
    }
}
