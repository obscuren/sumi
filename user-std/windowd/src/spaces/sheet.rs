//! The sheet comes down from the top of the screen, and the windows make room.
//! One program has it, by a place of its own. It has three forms: closed it is
//! out of the scene and only keeps its picture, open it is as wide as the
//! screen and as high as the room at the top, and as a window it is an ordinary
//! one. Its place in that form is kept here while it has another.
use super::*;
use crate::{observe::Grants, restore::Placement};
use sumi_proto::{
    BUSY, NO_SPACE, UNAVAILABLE, UNSUPPORTED,
    screen::Rect,
    window::desktop::{
        Role, SHEET,
        sheet::{CLOSED, LEAST, WINDOW},
    },
};

pub(super) struct Sheet {
    id: u64,
    position: u32,
    /// The height that was asked for. There can be less room.
    height: u32,
    form: Form,
}
/// The window that it was, or will be.
#[derive(Clone, Copy)]
struct Form {
    /// Its place in the full desktop, in `NORMAL`.
    place: Geometry,
    mode: u8,
    prior: u8,
    /// False until it has been a window. Then nobody has chosen the place yet.
    known: bool,
}
/// Who asks for a role, as its client has it.
pub struct Asked {
    pub id: u64,
    pub geometry: Geometry,
    /// The place before a fullscreen that it asked for, until its first picture.
    pub before: Option<Geometry>,
    /// It is a window already, or a picture of it is on its way.
    pub busy: bool,
    /// The place from an earlier session, before the first picture.
    pub saved: Option<Placement>,
}

fn is_open(position: u32) -> bool {
    !matches!(position, CLOSED | WINDOW)
}
impl Sheet {
    fn new(by: &Asked) -> Self {
        let g = by.geometry;
        let saved = by.saved.and_then(|p| Some((p, p.geometry(g, true)?)));
        Self {
            id: by.id,
            position: WINDOW,
            height: g.content.h,
            form: match saved {
                Some((p, place)) => Form {
                    place,
                    mode: p.mode,
                    prior: p.prior,
                    known: true,
                },
                None => Form {
                    place: g,
                    mode: NORMAL,
                    prior: NORMAL,
                    known: false,
                },
            },
        }
    }
}
impl Spaces {
    /// The sheet, if this is it, and not as a window.
    fn sheet_is(&self, id: u64) -> Option<&Sheet> {
        self.sheet
            .as_ref()
            .filter(|s| s.id == id && s.position != WINDOW)
    }
    /// Whether this is the sheet or a child of it. Commands for windows do
    /// nothing to it: only its owner and `windowd` move it.
    pub(super) fn in_sheet(&self, id: u64) -> bool {
        self.sheet_is(self.root(id)).is_some()
    }
    pub(super) fn open_sheet(&self) -> Option<u64> {
        let s = self.sheet.as_ref().filter(|s| is_open(s.position))?;
        Some(s.id)
    }
    /// Whether this surface belongs into the scene now.
    pub(super) fn present(&self, w: &Entry) -> bool {
        match self.sheet_is(w.normal.owner(w.id)) {
            Some(s) => s.position != CLOSED,
            None => (w.normal.role != 0 || w.desktop == self.current) && !w.minimized,
        }
    }
    /// The height that the sheet wants of the desktop. None if it has no say:
    /// it is a window, or was never drawn.
    pub(super) fn sheet_height(&self) -> Option<u32> {
        let s = self.sheet.as_ref().filter(|s| s.position != WINDOW)?;
        self.position(s.id)?;
        Some(if is_open(s.position) { s.height } else { 0 })
    }
    /// For a surface that shows its first picture as a window.
    pub(super) fn first_form(&self, id: u64) -> Option<(Geometry, u8)> {
        let f = self.sheet.as_ref().filter(|s| s.id == id)?.form;
        f.known.then_some((f.place, f.prior))
    }
    pub(super) fn forget_sheet(&mut self, id: u64) {
        if self.sheet_is(id).is_some() {
            self.wish = 0;
        }
        self.sheet.take_if(|s| s.id == id);
    }
    pub(super) fn saved_form(&self, id: u64) -> Option<Option<crate::restore::Saved>> {
        let f = self.sheet_is(id)?.form;
        Some(f.known.then(|| crate::restore::Saved {
            output: 1,
            normal: bounds(&f.place),
            mode: f.mode,
            prior: f.prior,
            desktop: self.current,
            minimized: false,
        }))
    }
    /// The open sheet fills the room at the top.
    pub(super) fn fit_sheet(&mut self, s: &mut Scene) {
        let Some(i) = self.open_sheet().and_then(|id| self.position(id)) else {
            return;
        };
        let mut g = self.history[i].normal;
        g.content = Rect {
            x: 0,
            y: 0,
            w: self.room.output.0,
            h: self.room.top,
        };
        self.put(s, i, g, g);
        // Dialogs have new places too, and this decides which lie above it.
        s.layers.order_roles();
    }
    /// Gives a surface this place: `normal` for good, and `g` on the screen.
    fn put(&mut self, s: &mut Scene, i: usize, normal: Geometry, g: Geometry) {
        let w = &mut self.history[i];
        (w.normal, w.shown) = (normal, g);
        let layer = w.parked.as_mut().or_else(|| {
            let slots = s.layers.slots.iter_mut().flatten();
            slots.into_iter().find(|l| l.image.surface == w.id)
        });
        if let Some(layer) = layer
            && layer.image.geometry != g
        {
            layer.image.geometry = g;
            self.moved.insert(w.id);
        }
    }
    /// Before the window becomes a sheet.
    fn keep_form(&mut self, i: usize, now: Geometry) {
        self.settle(i, now, None);
        let w = &self.history[i];
        let form = Form {
            place: w.normal,
            mode: now.mode,
            prior: w.prior,
            known: true,
        };
        if let Some(s) = &mut self.sheet {
            s.form = form;
        }
    }
}
impl Desk {
    /// A client asks for a role. The right to the sheet is looked at first, so
    /// a program without it hears the same at any time.
    pub fn ask_role(
        &mut self,
        l: &AttachedDesktop,
        rights: Grants,
        generation: u64,
        q: &Role,
        mut by: Asked,
    ) -> Result<Geometry, Status> {
        if q.role != SHEET {
            if by.busy {
                return Err(BUSY);
            }
            return self.role(l, rights, generation, q, by.geometry);
        }
        by.geometry = by.before.unwrap_or(by.geometry);
        let g = by.geometry;
        if q.generation != generation
            || !rights.role(SHEET)
            || !g.policy
            || g.relative.is_some()
            || !matches!(g.role, 0 | SHEET)
            || self.suspended
            || !self.current.as_ref().is_some_and(|s| s.enabled)
        {
            return Err(UNAVAILABLE);
        }
        if !(168..=sumi_proto::window::MAX_WIDTH).contains(&l.width)
            || !(132..=sumi_proto::window::MAX_HEIGHT).contains(&l.height)
        {
            return Err(UNSUPPORTED);
        }
        // Fullscreen by its own wish before the first picture. That size is no
        // place for the window, and its client has the one before.
        let drawn = self.spaces.position(by.id).is_some();
        let new = self.spaces.sheet.is_none();
        if new && !drawn && g.mode != NORMAL && by.saved.is_none() {
            return Err(UNAVAILABLE);
        }
        let sheet = self.spaces.sheet.get_or_insert_with(|| Sheet::new(&by));
        if sheet.id != by.id {
            return Err(BUSY);
        }
        if !drawn && (g.role, g.mode) == (0, NORMAL) {
            // It can have got another shape since.
            sheet.form.place = g;
        }
        let moved = self.move_sheet(l, q.x, q.y);
        if new && moved.is_err() {
            self.spaces.sheet = None;
        }
        moved
    }
    /// Brings the sheet to one of its positions. A height of 0 is the one that
    /// it had. Also while the screen belongs to somebody else. Its client hears
    /// of it by `placement` and `sheet_at`.
    pub fn move_sheet(
        &mut self,
        l: &AttachedDesktop,
        position: u32,
        height: u32,
    ) -> Result<Geometry, Status> {
        let ws = &self.spaces;
        let sheet = ws.sheet.as_ref().ok_or(UNAVAILABLE)?;
        let (id, was, form) = (sheet.id, sheet.position, sheet.form);
        let height = match height {
            _ if position == WINDOW => sheet.height,
            0 => sheet.height,
            h => h,
        };
        let screen = (l.width, l.height);
        let there = Room::new(screen, height, ws.room.bottom).top;
        if height < LEAST {
            return Err(BAD_MESSAGE);
        }
        if is_open(position) && there < LEAST {
            return Err(NO_SPACE);
        }
        let entry = ws.position(id);
        let now = self.scene.as_ref().and_then(|s| ws.layer(s, id));
        let mapped = entry.zip(now.map(|l| l.image.geometry));
        if let Some((_, now)) = mapped
            && (was, position) == (WINDOW, WINDOW)
        {
            return Ok(now);
        }
        let mut place = form.place;
        let g = if position != WINDOW {
            Geometry {
                content: Rect {
                    x: 0,
                    y: 0,
                    w: l.width,
                    h: there.max(LEAST),
                },
                mode: NORMAL,
                mask: Default::default(),
                bare: true,
                role: SHEET,
                ..place
            }
        } else {
            if mapped.is_some() && !form.known {
                self.cascade(l, &mut place);
            }
            let room = Room {
                output: screen,
                ..self.spaces.room
            };
            match form.mode {
                NORMAL => place,
                mode => framed(place, output_of(room, 0).place(bounds(&place), mode), mode),
            }
        };
        let changed = is_open(was) != is_open(position) || (was == WINDOW) != (position == WINDOW);
        if let Some((i, now)) = mapped
            && was == WINDOW
        {
            self.spaces.keep_form(i, now);
        }
        if let Some(s) = &mut self.spaces.sheet {
            (s.position, s.height) = (position, height);
        }
        let Some((i, _)) = mapped else {
            return Ok(g);
        };
        if changed {
            self.release_input(id);
            self.spaces.dismiss_children(id);
        }
        let normal = if position == WINDOW { place } else { g };
        let Some(s) = self.scene.as_mut() else {
            return Ok(g);
        };
        let ws = &mut self.spaces;
        if changed || !is_open(position) {
            ws.put(s, i, normal, g);
        }
        if changed {
            if position == WINDOW {
                (ws.history[i].prior, ws.wish) = (form.prior, 0);
            }
            // The next `show` gives the window its place in the room.
            ws.history[i].room = Room::default();
            for w in &mut ws.history {
                if w.normal.owner(w.id) == id {
                    (w.desktop, w.minimized) = (ws.current, false);
                }
            }
            let focused = s.focused;
            if position == CLOSED {
                ws.rebuild(s);
                // The window behind gets the keys from the sheet, not from nobody.
                s.focused &= focused;
            } else {
                // It comes as a new window does.
                ws.touch(id);
                ws.rebuild(s);
                s.menu = None;
                self.held = [0; 4];
                self.grab = Grab::None;
                self.pointer.reset();
            }
        }
        self.make_room(l, self.spaces.room.bottom);
        let layer = self
            .scene
            .as_ref()
            .and_then(|s| self.spaces.layer(s, id))
            .ok_or(UNAVAILABLE)?;
        Ok(layer.image.geometry)
    }
    /// What is down in this surface or its child is not for another one.
    fn release_input(&mut self, id: u64) {
        let child = self.spaces.child(id);
        let ours = |other: u64| other == id || Some(other) == child;
        if self
            .drag
            .is_some_and(|d| d.owns(id) || child.is_some_and(|c| d.owns(c)))
        {
            self.stop_drag();
        }
        if self.front().is_some_and(ours) {
            self.held = [0; 4];
            self.grab = Grab::None;
            // Not a full reset: the bar may hold a press of its own.
            self.pointer.mode = sumi_proto::window::FREE_POINTER;
        }
    }
    /// The bar came back on a screen that is too low for both.
    pub(super) fn squeeze_sheet(&mut self, l: &AttachedDesktop, bottom: u32) {
        let ws = &self.spaces;
        if ws.open_sheet().is_some()
            && let Some(height) = ws.sheet_height()
            && Room::new((l.width, l.height), height, bottom).top < LEAST
        {
            // Closing is refused only without a sheet.
            let _ = self.move_sheet(l, CLOSED, 0);
        }
    }
    /// Where the sheet is and its height there, for its owner. None before its
    /// first picture.
    pub fn sheet_at(&self, id: u64) -> Option<(u32, u32)> {
        let s = self.spaces.sheet.as_ref().filter(|s| s.id == id)?;
        self.spaces.position(id)?;
        let height = if is_open(s.position) { self.top() } else { 0 };
        Some((s.position, height))
    }
    /// Whether the first picture of this surface looks for a place where it hides
    /// no other window.
    pub fn looks_for_place(&self, id: u64) -> bool {
        self.spaces.first_form(id).is_none()
    }
    /// Whether this is the sheet, and not as a window. Its client may not know
    /// that yet.
    pub fn is_sheet(&self, id: u64) -> bool {
        self.spaces.sheet_is(id).is_some()
    }
    pub fn sheet_closed(&self, id: u64) -> bool {
        let s = self.spaces.sheet_is(id);
        s.is_some_and(|s| s.position == CLOSED)
    }
    /// Whether the client of this surface is told that it has the keys. Before
    /// its first picture a surface expects them, but not a closed sheet.
    pub fn sheet_keys(&self, id: u64) -> bool {
        if self.spaces.position(id).is_some() {
            self.focused(id)
        } else {
            !self.sheet_closed(id)
        }
    }
    /// Whether a picture of this surface is refused, as nobody would see it. A
    /// closed sheet may draw: the picture is for the next time that it opens.
    pub fn hides(&self, id: u64) -> bool {
        !self.visible(id) && !self.sheet_closed(id)
    }
}
