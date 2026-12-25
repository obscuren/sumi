//! The desktop slides down when the sheet comes, and up when it goes. The person
//! can drag its upper edge as well.
//!
//! What is shown on the way is only a view. The windows, the sheet and the keys
//! are in their last state from the start, and each program hears of its last size
//! then. So a slide holds up nothing, and to end one it is enough to forget it.
//! The view is that of a room whose top is the edge as it is now (`Spaces::view`).
//! Frames are painted from it, and a click hits what it shows.
use super::*;
use crate::state::{Geometry, Hit};
use sumi_proto::{
    screen::{ScreenInput, mods},
    window::{
        FREE_POINTER, FULLSCREEN, MAXIMIZED, POPUP,
        desktop::{
            BACKGROUND, SHEET,
            sheet::{CLOSED, CONVERSATION, LEAST, RUNNER},
        },
    },
};

const TIME_NS: u64 = 300_000_000;
/// In a drag the windows get a new size at most this often.
const PACE_NS: u64 = 16_000_000;
/// The person takes the edge in so many lines.
pub(crate) const STRIP: u32 = 14;
/// Over a maximised window. Its title bar begins below them.
const OVER_WINDOW: u32 = 4;
/// Whoever lets go of the edge above this line has the conversation.
const TALK: u32 = 170;

/// Where the edge is at a time. A frame asks, so a slow one makes fewer steps, and
/// one that comes too late is at the end.
#[derive(Clone, Copy, Debug)]
pub struct Slide {
    from: u32,
    to: u32,
    began: u64,
    time: u64,
}
impl Slide {
    pub fn to(from: u32, to: u32, now: u64, jump: bool) -> Self {
        Self {
            from,
            to,
            began: now,
            time: if jump { 0 } else { TIME_NS },
        }
    }
    /// It starts fast and comes to rest.
    pub fn edge(&self, now: u64) -> u32 {
        let left = u128::from(self.time.saturating_sub(now.saturating_sub(self.began)));
        if left == 0 {
            return self.to;
        }
        let way = u128::from(self.from.abs_diff(self.to));
        let time = u128::from(self.time);
        // Never more than `way`.
        let rest = (way * left * left).div_ceil(time * time) as u32;
        if self.from < self.to {
            self.to - rest
        } else {
            self.to + rest
        }
    }
    pub fn done(&self, now: u64) -> bool {
        now.saturating_sub(self.began) >= self.time
    }
}
/// Where a drag that ends here leaves the sheet.
pub fn position(edge: u32) -> u32 {
    match edge {
        0..LEAST => CLOSED,
        LEAST..TALK => RUNNER,
        _ => CONVERSATION,
    }
}

/// How long the frames of a slide took to paint, for one line in the log.
#[derive(Clone, Copy, Default)]
pub struct Frames {
    began: u64,
    ended: u64,
    count: usize,
    /// In microseconds. A slide has no more than 20 points of 60 Hz.
    took: [u32; 24],
}
impl Frames {
    /// A frame was painted from `began` to `ended`. The first one after the slide
    /// shows its end, and is the last of it.
    pub fn painted(&mut self, slides: bool, began: u64, ended: u64) -> Option<Self> {
        if self.count == 0 {
            if !slides {
                return None;
            }
            self.began = began;
        }
        if let Some(t) = self.took.get_mut(self.count) {
            *t = (ended.saturating_sub(began) / 1000).min(u32::MAX.into()) as u32;
        }
        self.count += 1;
        self.ended = ended;
        (!slides).then(|| std::mem::take(self))
    }
}
impl std::fmt::Display for Frames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = self.ended.saturating_sub(self.began) / 1_000_000;
        write!(
            f,
            "slide of {} frames in {ms} ms, painted in us:",
            self.count
        )?;
        for t in self.took.iter().take(self.count) {
            write!(f, " {t}")?;
        }
        Ok(())
    }
}

/// The person has the edge in the hand.
#[derive(Clone, Copy)]
pub(super) struct Pull {
    edge: u32,
    /// From the pointer to the edge.
    below: i64,
    /// The height that the sheet had before.
    height: u32,
    /// Until then the windows keep the size that they were told.
    next: u64,
    /// A click alone moves nothing.
    moved: bool,
    /// The seat ended it. The next `follow_hand` knows the screen and does the rest.
    over: bool,
}
/// What moves the edge of the desktop.
#[derive(Clone, Copy, Default)]
pub(super) enum Motion {
    #[default]
    Rest,
    /// It can be over already. Then the desktop is at rest too.
    Slide(Slide),
    Hand(Pull),
}
impl Motion {
    fn hand(&self) -> Option<&Pull> {
        match self {
            Self::Hand(p) => Some(p),
            _ => None,
        }
    }
}
/// The last places, while an event of the pointer is judged by what is shown.
#[derive(Default)]
pub(super) struct Away {
    last: Vec<(u64, Geometry)>,
}

impl Desk {
    /// Whether the desktop slides. Without this it jumps. A drag is no slide.
    pub fn set_motion(&mut self, on: bool) {
        self.slides = on;
        if !on {
            self.stop_slide();
        }
    }
    #[cfg(feature = "desktop-tests")]
    pub fn motion_on(&self) -> bool {
        self.slides
    }
    fn stop_slide(&mut self) {
        if let Motion::Slide(_) = self.motion {
            self.motion = Motion::Rest;
        }
    }
    /// Where the upper edge of the desktop is shown, if not at its last place.
    fn on_the_way(&self) -> Option<u32> {
        let now = self.controls.now;
        match self.motion {
            Motion::Hand(p) => Some(p.edge),
            Motion::Slide(s) if !s.done(now) => Some(s.edge(now)),
            _ => None,
        }
    }
    /// The upper edge of the desktop as it is shown.
    pub fn edge(&self) -> u32 {
        self.on_the_way().unwrap_or(self.spaces.edge())
    }
    /// Whether the next frame can differ from this one without any event.
    pub fn sliding(&self) -> bool {
        !self.pulling() && self.on_the_way().is_some()
    }
    /// Whether the person drags the edge.
    pub fn pulling(&self) -> bool {
        self.motion.hand().is_some()
    }
    /// When the windows get the size that a drag has for them by now.
    pub fn pull_deadline(&self) -> u64 {
        let open = self.spaces.open_sheet().is_some();
        let due = |p: &&Pull| open && p.moved && p.edge.max(LEAST) != self.spaces.edge();
        self.motion.hand().filter(due).map_or(u64::MAX, |p| p.next)
    }
    /// This scene as it is shown now.
    pub(super) fn view(&self, mut scene: Scene) -> Scene {
        if let Some(edge) = self.on_the_way() {
            self.spaces.view(&mut scene, edge);
        }
        scene
    }
    /// The room at the top has changed. The desktop was shown at `from`.
    pub(super) fn slide_from(&mut self, from: u32) {
        if self.pulling() {
            return;
        }
        let to = self.spaces.edge();
        let shown = self.current.as_ref().is_some_and(|s| s.enabled) && !self.suspended;
        // A window beside the desktop's room, or no sheet at all, leaves nothing
        // that could slide.
        if !self.slides || !shown || self.spaces.sheet_height().is_none() {
            self.motion = Motion::Rest;
        } else if !matches!(self.motion, Motion::Slide(s) if s.to == to) {
            self.motion = Motion::Slide(Slide::to(from, to, self.controls.now, from == to));
        }
    }
    /// The slide is over, and so is a drag, where it is.
    pub(super) fn end_motion(&mut self, l: &AttachedDesktop) {
        if self.let_go_of_edge(l) {
            self.close_sheet(l);
        }
        self.motion = Motion::Rest;
    }
    /// Another picture is on the screen, or there will be one.
    pub(super) fn end_motion_soon(&mut self) {
        match &mut self.motion {
            Motion::Hand(p) => p.over = true,
            other => *other = Motion::Rest,
        }
    }
    /// There is no sheet any more.
    pub(super) fn forget_motion(&mut self) {
        if self.spaces.sheet_id().is_none() {
            self.motion = Motion::Rest;
        }
    }
    /// Somebody else moves the sheet. From here the desktop slides.
    pub(super) fn take_from_hand(&mut self) {
        if let Motion::Hand(p) = self.motion {
            self.spaces.set_height(p.height);
            self.slide_off(p.edge);
        }
    }
    /// The hand lets go of the edge here.
    fn slide_off(&mut self, edge: u32) {
        let to = self.spaces.edge();
        self.motion = Motion::Slide(Slide::to(edge, to, self.controls.now, !self.slides));
    }
    /// What the hand does to the sheet. `move_sheet` takes the edge from it, so it is
    /// put aside. The sheet is open afterwards: `most` has room for it, and without a
    /// sheet there is no drag.
    fn by_hand(&mut self, act: impl FnOnce(&mut Self)) {
        let hand = std::mem::take(&mut self.motion);
        act(self);
        self.motion = hand;
    }
    /// The hand is far enough from the top for a sheet that is closed.
    fn open_by_hand(&mut self, l: &AttachedDesktop, now: u64, out: &mut Vec<(u64, Routing)>) {
        let far = self.motion.hand().is_some_and(|p| p.edge >= LEAST);
        if far && self.spaces.open_sheet().is_none() {
            // It comes as the runner, and `follow_hand` does the rest.
            self.by_hand(|d| d.person_opens(l, now, out));
        }
    }
    /// The windows and the open sheet follow the hand. Below `LEAST` only the view does.
    /// The room can have become smaller since the hand moved.
    pub(super) fn follow_hand(&mut self, l: &AttachedDesktop) {
        let (now, most) = (self.controls.now, self.spaces.most(l));
        let Motion::Hand(p) = &mut self.motion else {
            return;
        };
        if p.over {
            return self.end_motion(l);
        }
        p.edge = p.edge.min(most);
        let height = p.edge.max(LEAST);
        let open = self.spaces.open_sheet().is_some();
        if !open || !p.moved || now < p.next || height == self.spaces.edge() {
            return;
        }
        p.next = now.saturating_add(PACE_NS);
        // Only a sheet that is gone cannot be moved, and then no drag is left.
        self.by_hand(|d| {
            let _ = d.move_sheet(l, position(height), height);
        });
    }
    /// True: the sheet is open and has to close.
    fn let_go_of_edge(&mut self, l: &AttachedDesktop) -> bool {
        let Motion::Hand(p) = self.motion else {
            return false;
        };
        self.slide_off(p.edge);
        if !p.moved {
            return false;
        }
        let position = position(p.edge);
        let height = match position {
            RUNNER => self.spaces.runner().unwrap_or(p.edge),
            _ => p.edge,
        };
        if position != CLOSED {
            // As in `follow_hand`.
            let _ = self.move_sheet(l, position, height);
            return false;
        }
        self.spaces.set_height(p.height);
        self.spaces.open_sheet().is_some()
    }
    /// The hand on the edge, and a click on a sheet that goes away. True: the event
    /// is for nobody else, and a press is no choice of the person.
    pub(super) fn edge_input(
        &mut self,
        l: &AttachedDesktop,
        e: &ScreenInput,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if let Motion::Hand(p) = &mut self.motion {
            let Some(s) = self.scene.as_mut().filter(|_| !p.over) else {
                return false;
            };
            match (e.kind, e.code, e.value) {
                (REL, 0, by) => s.x = s.x.saturating_add_signed(by).min(l.width - 1),
                (REL, 1, by) => {
                    s.y = s.y.saturating_add_signed(by).min(l.height - 1);
                    let most = i64::from(self.spaces.most(l));
                    p.moved = true;
                    p.edge = (i64::from(s.y) + p.below).clamp(0, most) as u32;
                    self.open_by_hand(l, e.time_ns, out);
                    self.follow_hand(l);
                }
                (REL, ..) => {}
                (BUTTON, 1, 0) => {
                    s.buttons &= !1;
                    if self.let_go_of_edge(l) {
                        self.person_closes(l, e.time_ns, out);
                    }
                }
                (BUTTON, ..) => {}
                _ => return false,
            }
            return true;
        }
        if (e.kind, e.value) != (BUTTON, 1) || !self.pointer_is_free() {
            return false;
        }
        let edge = self.edge();
        let Some(s) = self.scene.as_mut() else {
            return false;
        };
        let (y, open) = (s.y, self.spaces.open_sheet().is_some());
        if (e.code, e.mods & mods::SUPER, s.buttons) == (1, 0, 0)
            && !self.controls.locked
            && self.spaces.most(l) >= LEAST
            && let Some(height) = self.spaces.sheet_drawn()
            && on_strip(s, edge, open)
        {
            s.buttons = 1;
            self.motion = Motion::Hand(Pull {
                edge,
                below: i64::from(edge) - i64::from(y),
                height,
                next: 0,
                moved: false,
                over: false,
            });
            return true;
        }
        // The sheet that is still to be seen here has no keys and hears nothing.
        !open && y < edge && self.sliding()
    }
    fn pointer_is_free(&self) -> bool {
        let popup = |s: &Scene| {
            let top = s.layers.top().and_then(|l| l.image.geometry.relative);
            top.is_some_and(|r| r.role == POPUP)
        };
        matches!(self.grab, Grab::None)
            && self.pointer.capture.is_none()
            && self.pointer.mode == FREE_POINTER
            && !self.controls.picking()
            && self.chooser_deadline() == u64::MAX
            && !self.menu_open()
            && !self.scene.as_ref().is_some_and(popup)
    }
    /// For an event of the pointer the windows are where they are shown. `places_last`
    /// undoes that, so not for an event that can give a window a new place: one of a menu
    /// or of a frame that the person holds.
    pub(super) fn places_shown(&mut self, e: &ScreenInput, away: &mut Away) {
        let held = matches!(self.grab, Grab::Frame { .. } | Grab::Context { .. });
        if !matches!(e.kind, BUTTON | REL) || !self.sliding() || self.menu_open() || held {
            return;
        }
        let Some(mut s) = self.scene else { return };
        let view = self.view(s);
        for l in s.layers.slots.iter_mut().flatten() {
            let shown = |v: &&Layer| v.image.surface == l.image.surface;
            if let Some(v) = view.layers.iter().find(shown) {
                away.last.push((l.image.surface, l.image.geometry));
                l.image.geometry = v.image.geometry;
            }
        }
        s.cut = view.cut;
        self.scene = Some(s);
    }
    /// And after it they are in their last places again. If the person took a frame,
    /// the slide ends, and the pointer goes with what it has.
    pub(super) fn places_last(&mut self, away: &mut Away) {
        if away.last.is_empty() {
            return;
        }
        let Some(s) = self.scene.as_mut() else { return };
        s.cut = 0;
        let top = s.layers.top().map(|l| l.image);
        for l in s.layers.slots.iter_mut().flatten() {
            let last = away.last.iter().find(|(id, _)| *id == l.image.surface);
            if let Some((_, g)) = last {
                l.image.geometry = *g;
            }
        }
        let (part, y, start) = match &mut self.grab {
            Grab::Frame { part, y, start, .. } => (*part, Some(y), Some(start)),
            Grab::Context { part, y, .. } => (*part, Some(y), None),
            _ => (Hit::Desk, None, None),
        };
        if part != Hit::Desk
            && let (Some(y), Some(shown)) = (y, top)
            && let Some((_, last)) = away.last.iter().find(|(id, _)| *id == shown.surface)
        {
            *y = same_point(*y, shown.geometry, *last);
            s.y = *y;
            if let Some(start) = start {
                *start = *last;
            }
            self.motion = Motion::Rest;
        }
        away.last.clear();
    }
}
/// Whether the pointer is where the person can take the edge. `s` is as it is shown.
fn on_strip(s: &Scene, edge: u32, open: bool) -> bool {
    let mut layers = s.layers.iter().rev().map(|l| l.image.geometry);
    let top = layers.find(|g| g.hit(s.x, s.y) != Hit::Desk);
    let below = match top {
        Some(g) if g.role == SHEET => 0,
        // An open one has a handle, and what is below it is the desktop's.
        _ if open => return false,
        Some(g) if g.role == BACKGROUND => STRIP,
        Some(g) if g.mode == MAXIMIZED => OVER_WINDOW,
        Some(_) => return false,
        None => STRIP,
    };
    (edge.saturating_sub(STRIP)..edge + below).contains(&s.y)
}
/// The line of the frame at `to` that is this one at `from`. What is near an end
/// stays as far from it, so a title bar is still one, and so is a border.
fn same_point(y: u32, from: Geometry, to: Geometry) -> u32 {
    let (a, b) = (from.outer(), to.outer());
    let (down, up) = (y.saturating_sub(a.y), (a.y + a.h).saturating_sub(y));
    if down < 28 {
        b.y + down
    } else if up <= 12 {
        (b.y + b.h).saturating_sub(up)
    } else {
        let part = u64::from(down) * u64::from(b.h) / u64::from(a.h);
        b.y + (part as u32).clamp(28, b.h.saturating_sub(13).max(28))
    }
}
/// Whether a window has the whole screen. Then the sheet lies over it, and no
/// window makes room.
pub(super) fn covered(s: &Scene) -> bool {
    let mut all = s.layers.iter().map(|l| l.image.geometry);
    all.any(|g| g.role == 0 && g.mode == FULLSCREEN)
}
