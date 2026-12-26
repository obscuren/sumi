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
        sheet::{CLOSED, LEAST, RUNNER, STARTED, WINDOW},
    },
};

pub(super) struct Sheet {
    pub(super) id: u64,
    position: u32,
    /// The height that was asked for. There can be less room.
    height: u32,
    /// The last one that its program asked for as the runner, or closed for that.
    runner: Option<u32>,
    form: Form,
    picture: Picture,
    /// Since when it is open without a picture from after that, also by its own program.
    bare_since: Option<u64>,
}
/// The picture that Super+Space waits for, and how long still.
#[derive(Default)]
struct Picture {
    state: Drawn,
    /// The place that the client of a sheet without a picture has to hear.
    place: Option<Geometry>,
    /// Of `DRAW_NS`, while the time does not run.
    left: u64,
    until: Option<u64>,
}
#[derive(Clone, Copy, Default, PartialEq)]
enum Drawn {
    #[default]
    Idle,
    /// The client has to be asked for one.
    Wanted,
    /// It was asked. What it draws from now on counts.
    Asked,
    /// This commit is one.
    Came(u64),
}
/// So long may the program of an open sheet need for a picture.
const DRAW_NS: u64 = 3_000_000_000;
/// So much of it is left at least when a sheet that was covered shows again. It
/// could not draw then.
const AGAIN_NS: u64 = 1_000_000_000;
/// A request to close that comes so long after an opening was not on its way before it.
const MEANT_NS: u64 = 1_000_000_000;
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
            picture: Picture::default(),
            bare_since: None,
            position: WINDOW,
            height: g.content.h,
            runner: None,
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
    pub(crate) fn open_sheet(&self) -> Option<u64> {
        let s = self.sheet.as_ref().filter(|s| is_open(s.position))?;
        Some(s.id)
    }
    /// The upper edge of the desktop.
    pub(crate) fn edge(&self) -> u32 {
        self.sheet_top
    }
    pub(crate) fn sheet_id(&self) -> Option<u64> {
        self.sheet.as_ref().map(|s| s.id)
    }
    pub(crate) fn sheet_position(&self) -> Option<u32> {
        self.sheet.as_ref().map(|s| s.position)
    }
    /// The next picture has to be made from now on. If the client has still to
    /// answer the last such request, that one stands: however often the sheet
    /// opens, no second one goes out, and a program that hangs stays late.
    pub(crate) fn want_picture(&mut self, place: Option<Geometry>) {
        let drawn = self
            .sheet_id()
            .is_some_and(|id| self.position(id).is_some());
        let Some(s) = &mut self.sheet else { return };
        let p = &mut s.picture;
        let late = matches!(p.state, Drawn::Wanted | Drawn::Asked);
        if !late || !drawn && place.is_some() && place != p.place {
            (p.state, p.place) = (Drawn::Wanted, place);
            (p.left, p.until) = (DRAW_NS, None);
        }
    }
    /// Whether the client of this surface has to draw, and where, if it was
    /// never drawn.
    pub(crate) fn take_wanted(&mut self, id: u64) -> Option<Option<Geometry>> {
        let s = self.sheet.as_mut().filter(|s| s.id == id)?;
        let p = &mut s.picture;
        if p.state != Drawn::Wanted {
            return None;
        }
        p.state = Drawn::Asked;
        Some(p.place)
    }
    /// A picture of this surface is in place.
    pub(crate) fn drawn(&mut self, id: u64, commit: u64) {
        if let Some(s) = self.sheet.as_mut().filter(|s| s.id == id) {
            s.bare_since = None;
            if s.picture.state == Drawn::Asked {
                s.picture.state = Drawn::Came(commit);
            }
        }
    }
    pub(crate) fn fresh_picture(&self, id: u64) -> Option<u64> {
        match self.sheet.as_ref().filter(|s| s.id == id)?.picture.state {
            Drawn::Came(commit) => Some(commit),
            _ => None,
        }
    }
    /// Answers with the sheet if its time for a picture is over. `seen`: a
    /// picture of it would be shown now. While it is closed the time stands still.
    pub(crate) fn await_picture(&mut self, seen: bool, now: u64) -> Option<u64> {
        let s = self.sheet.as_mut()?;
        let p = &mut s.picture;
        let late = matches!(p.state, Drawn::Wanted | Drawn::Asked);
        if !late || !seen || s.position == CLOSED {
            if let Some(until) = p.until.take() {
                p.left = until.saturating_sub(now);
            }
            if !seen {
                p.left = p.left.max(AGAIN_NS);
            }
            return None;
        }
        let until = *p.until.get_or_insert(now.saturating_add(p.left));
        if now < until {
            return None;
        }
        *p = Picture::default();
        Some(s.id)
    }
    pub(crate) fn picture_deadline(&self) -> u64 {
        let s = self.sheet.as_ref();
        s.and_then(|s| s.picture.until).unwrap_or(u64::MAX)
    }
    /// Whether the picture is late already, but not yet too late. If nobody waits for one, as when
    /// its program opened the sheet, it is never too late.
    fn picture_is_late(&self, now: u64) -> bool {
        let Some(s) = self.sheet.as_ref().filter(|s| is_open(s.position)) else {
            return false;
        };
        match s.picture.state {
            Drawn::Wanted | Drawn::Asked => {
                let left = s.picture.until.map(|until| until.saturating_sub(now));
                // Earlier openings count too. To ignore a request because this opening is young could
                // leave the program less than that second to ask again before it is taken for hung.
                left.is_some_and(|left| left <= DRAW_NS - MEANT_NS)
            }
            _ => (s.bare_since).is_some_and(|at| now >= at.saturating_add(MEANT_NS)),
        }
    }
    /// Another epoch of the seat.
    pub(crate) fn restart_picture(&mut self) {
        if let Some(s) = &mut self.sheet {
            (s.picture.left, s.picture.until) = (DRAW_NS, None);
        }
    }
    /// The person chose something else before an open sheet had any picture.
    pub(crate) fn close_undrawn(&mut self) {
        let open = self.open_sheet();
        if open.is_some_and(|id| self.position(id).is_none())
            && let Some(s) = &mut self.sheet
        {
            s.position = CLOSED;
        }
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
    pub(crate) fn sheet_height(&self) -> Option<u32> {
        let height = self.sheet_drawn()?;
        Some(if self.open_sheet().is_some() {
            height
        } else {
            0
        })
    }
    /// The height that a drawn sheet has, or will have when it opens.
    pub(crate) fn sheet_drawn(&self) -> Option<u32> {
        let s = self.sheet.as_ref().filter(|s| s.position != WINDOW)?;
        self.position(s.id)?;
        Some(s.height)
    }
    pub(crate) fn set_height(&mut self, height: u32) {
        if let Some(s) = &mut self.sheet {
            s.height = height;
        }
    }
    pub(crate) fn runner(&self) -> Option<u32> {
        self.sheet.as_ref()?.runner
    }
    /// The lowest place that the upper edge of the desktop can have.
    pub(crate) fn most(&self, l: &AttachedDesktop) -> u32 {
        Room::new((l.width, l.height), u32::MAX, self.room.bottom).top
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
            h: self.sheet_top,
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
    /// Whether this request says that the program of the sheet gets no picture done, as when
    /// it has no memory. So it does not hang, and the next opening has all its time.
    pub fn gives_up(&self, id: u64, position: u32) -> bool {
        position == CLOSED
            && self.spaces.sheet_id() == Some(id)
            && self.spaces.picture_is_late(self.controls.now)
    }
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
        let started = q.x == STARTED;
        if self.controls.locked && !started && is_open(q.x) {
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
        let sheet_position = sheet.position;
        if matches!(q.x, CLOSED | RUNNER) && q.y >= LEAST {
            sheet.runner = Some(q.y);
        }
        let late = self.spaces.picture_is_late(self.controls.now);
        let gives_up = self.gives_up(by.id, q.x);
        let stays = matches!(q.x, CLOSED | STARTED) && !gives_up && !self.may_close(by.id);
        let position = match q.x {
            _ if stays => sheet_position,
            STARTED if sheet_position == WINDOW => WINDOW,
            STARTED => CLOSED,
            x => x,
        };
        let pulling = self.pulling();
        let press = (started && !stays && !pulling)
            .then(|| self.controls.keys.take_press(by.id))
            .flatten();
        let moved = if pulling && !gives_up {
            // The edge is in the person's hand.
            let shown = self
                .scene
                .as_ref()
                .and_then(|s| self.spaces.layer(s, by.id));
            shown.map(|l| l.image.geometry).ok_or(UNAVAILABLE)
        } else {
            self.move_sheet(l, position, q.y)
        };
        if new && moved.is_err() {
            self.spaces.sheet = None;
        }
        let closed = self.spaces.sheet_position() == Some(CLOSED);
        let asked = moved.is_ok() && matches!(q.x, CLOSED | STARTED);
        if asked && closed && (late || sheet_position == CLOSED) {
            // It lives, so the next opening has all its time.
            if let Some(sheet) = &mut self.spaces.sheet {
                sheet.picture = Picture::default();
            }
        }
        if gives_up && moved.is_ok() {
            self.sheet_gave_up(by.id);
        } else {
            self.sheet_moved(by.id, press);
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
        self.take_from_hand();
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
            if !is_open(was) && is_open(position) {
                s.bare_since = Some(self.controls.now);
            }
        }
        let Some((i, _)) = mapped else {
            return Ok(g);
        };
        let front = self.keys();
        let keys = front.filter(|&key| self.spaces.root(key) == id);
        let down = self.held != [0; 4] || matches!(self.grab, Grab::Client(_));
        let had = (self.pointer.mode, down);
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
                // If it waits for its first frame, the window in view keeps what is down.
                if keys.is_some() || s.layers.top().map(|l| l.image.surface) != front {
                    s.menu = None;
                    self.held = [0; 4];
                    self.grab = Grab::None;
                    self.pointer.reset();
                }
            }
        }
        if changed && let Some(key) = keys {
            self.note_reset(key, had);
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
    /// A window that goes fullscreen closes the sheet, but not if it takes the
    /// keys from it by that: then the sheet lies over it.
    pub(super) fn clear_for_fullscreen(&mut self, l: &AttachedDesktop) {
        let filled = std::mem::take(&mut self.spaces.filled);
        if filled && self.controls.hold.is_none() && self.spaces.open_sheet().is_some() {
            // Closing is refused only without a sheet.
            let _ = self.move_sheet(l, CLOSED, 0);
            self.end_motion(l);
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
        let height = if is_open(s.position) {
            self.spaces.sheet_top
        } else {
            0
        };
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
