//! What the desk tells `Keys` (keys.rs), and what it asks. `Desk::sight` is all that
//! `Keys` sees of windows and frames.
use super::{controls::Did, *};
use crate::{
    keys::{Asked, Choice, Owner, Sight, types},
    observe::Grants,
    state::Geometry,
};
use sumi_proto::{
    screen::ScreenInput,
    window::desktop::{ACTIVATE, Manage, SWITCH},
};

/// An event that was read, and what it met.
pub(super) struct Read<'a> {
    pub e: &'a ScreenInput,
    /// It was for the edge of the desktop, and nothing below that was clicked.
    pub edge: bool,
    /// See `Desk::on_row`.
    pub row: Option<Option<u64>>,
}

/// What a frame shows, noted when it was painted: a window can be gone when it is shown.
#[derive(Clone, Copy, Default)]
pub(super) struct Noted {
    pub front: Option<Owner>,
    /// The next one below that.
    pub behind: Option<Owner>,
    /// How often a window had opened or come to the front.
    raises: u64,
}
impl Desk {
    fn owner_of(&self, id: u64, g: &Geometry) -> Owner {
        let root = g.owner(id);
        Owner {
            id,
            root,
            pid: self.owners.get(&root).map(|o| o.pid),
        }
    }
    fn owner(&self) -> Option<Owner> {
        let scene = self.scene.as_ref().filter(|s| s.focused)?;
        let top = scene.layers.top()?.image;
        Some(self.owner_of(top.surface, &top.geometry))
    }
    /// The window that is in front in this scene once this one has gone.
    fn next(&self, scene: &Scene, gone: Option<Owner>) -> Option<Owner> {
        let mut layers = scene.layers;
        layers.remove(gone?.id);
        let top = layers.top()?.image;
        Some(self.owner_of(top.surface, &top.geometry))
    }
    pub(super) fn note(&self, scene: &Scene) -> Noted {
        let front = self.front_of(scene);
        Noted {
            front,
            behind: self.next(scene, front),
            raises: self.spaces.raises(),
        }
    }
    /// The window that a frame of this scene shows in front.
    fn front_of(&self, scene: &Scene) -> Option<Owner> {
        let top = scene.layers.top()?.image;
        let there = scene.layers.visible(top.surface);
        there.then(|| self.owner_of(top.surface, &top.geometry))
    }
    pub(super) fn sight(&self) -> Sight {
        let owner = self.owner();
        let is = |test: fn(&Self, u64) -> bool| owner.is_some_and(|o| test(self, o.id));
        Sight {
            now: self.controls.now,
            owner,
            next: self.scene.as_ref().and_then(|s| self.next(s, owner)),
            seen: is(Self::on_screen),
            in_view: is(Self::shown_to_user),
            undrawn: owner.is_some_and(|o| self.sheet_waits(o.root)),
            menu: self.bar_of(owner.map(|o| o.id)).is_some(),
            front: self.noted.front,
            behind: self.noted.behind,
            front_since: self.front_since,
            shown: self.shown,
            painted: self.frames.latest().map_or(self.shown, |f| f.0.submission),
            raised: owner.map_or(0, |o| self.spaces.raised(o.id)),
            raises: self.spaces.raises(),
            raises_shown: self.noted.raises,
            chooser: self.controls.chooser_id(),
        }
    }
    /// The bar, if this is a menu of it.
    pub(super) fn bar_of(&self, id: Option<u64>) -> Option<u64> {
        let root = self.spaces.root(id?);
        self.spaces.is_panel(root).then_some(root)
    }
    /// Whether the last frame has this window in view.
    pub(super) fn on_screen(&self, id: u64) -> bool {
        self.presented
            .as_ref()
            .is_some_and(|s| s.layers.visible(id))
    }
    /// And it stays there: a frame that is still on its way can be from before the
    /// person's choice, and hide the window again.
    pub(super) fn shown_to_user(&self, id: u64) -> bool {
        self.on_screen(id) && self.frames.coming().all(|(_, s)| s.layers.visible(id))
    }
    /// The window that keeps the keys while a new one waits for its first frame.
    pub(super) fn keeps_keys(&self, id: u64, g: &Geometry) -> Option<u64> {
        let had = self.owner()?;
        // What Super+Space or a click on the bar brings is chosen.
        let chosen = self.controls.hold.is_some() || self.awaits_bar(g);
        (g.role == 0 && !chosen && !had.shares(&self.owner_of(id, g))).then_some(had.id)
    }
    /// Whether the person clicked on the bar for this surface: its menu.
    pub(super) fn awaits_bar(&self, g: &Geometry) -> bool {
        self.controls.keys.awaits_bar()
            && g.relative.is_some_and(|r| self.spaces.is_panel(r.parent))
    }
    /// A frame is on the screen. A new window that it shows takes the keys.
    pub(super) fn arrive(&mut self) {
        let Some(shown) = &self.presented else { return };
        self.spaces.see(&shown.layers);
        let noted = self.notes.remove(&self.shown);
        let noted = noted.unwrap_or_else(|| self.note(shown));
        let was = std::mem::replace(&mut self.noted, noted);
        self.front_new = was.front.map(|f| f.id) != noted.front.map(|f| f.id);
        if self.front_new {
            self.front_since = self.controls.now;
        }
        // The newest of those that the frame shows. Another one can have been in front of
        // it, and be gone since.
        let shows = |id: &u64| shown.layers.iter().any(|l| l.image.surface == *id);
        let front = shown.layers.top().map(|l| l.image.surface);
        let coming = self.scene.as_ref().map(|s| s.layers.coming);
        let mut coming = coming.into_iter().flatten().flatten().rev().filter(shows);
        if let Some(id) = coming.next()
            && (front != Some(id) || self.on_screen(id))
        {
            // What is down is not for it. A drop that was made can still arrive.
            if let Some(id) = self.keys() {
                // This one can have the keys back before it hears that they went.
                self.note_reset(id, (self.pointer.mode, self.held != [0; 4]));
            }
            self.scene = self.scene.map(|s| s.settled_on(id));
            self.held = [0; 4];
            self.grab = Grab::None;
            self.pointer.reset();
        }
    }
    /// The display says when the last frame came. windowd may hear of it much later.
    pub fn seen_at(&mut self, time: u64) {
        if std::mem::take(&mut self.front_new) {
            self.front_since = time;
        }
    }
    /// Tells `Keys` what programs and frames did. Answers with the window that a frame has
    /// just shown in front: it has to hear of its keys before the first of them.
    pub(super) fn follow(&mut self) -> Option<u64> {
        let s = self.sight();
        let c = &mut self.controls;
        if let Some(old) = c.keys.owner()
            && s.owner.is_none_or(|new| !new.shares(&old))
        {
            // A launcher that has lost the keys is over. It would keep them from everybody.
            c.drop_owner(old.id);
        }
        let had = c.keys.owner().filter(|_| c.keys.has());
        c.keys.look(&s);
        let id = s.owner.filter(|_| c.keys.has() && had != s.owner)?.id;
        self.focused(id).then_some(id)
    }
    /// The person chose this, and the desk has done it.
    pub(super) fn choose(&mut self, c: Choice, at: u64) {
        let s = self.sight();
        self.controls.keys.choose(c, at, &s);
    }
    /// A button is down in the tray or in a menu of the bar. What is there acts when the
    /// button comes up, and can start a program then. With the menu.
    pub(super) fn on_row(&self) -> Option<Option<u64>> {
        if let Some((strip, _)) = self.pointer.capture {
            return (!self.spaces.is_panel(strip)).then_some(None);
        }
        let menu = self.keys().filter(|&id| self.bar_of(Some(id)).is_some());
        (menu.is_some() && matches!(self.grab, Grab::Client(_))).then_some(menu)
    }
    /// After an event of the person. No program can move the keys in between: `follow` has
    /// looked just before the events, and windowd hears of nothing else until it has read
    /// them all. So whatever moved here, the person did.
    pub(super) fn person_did(&mut self, read: Read) {
        let Read { e, edge, row } = read;
        if (e.kind, e.value) == (BUTTON, 1) && !edge {
            let strip = self.pointer.capture.map(|(id, _)| id);
            let bar = strip.is_some_and(|id| self.spaces.is_panel(id));
            let bar = bar && self.controls.hold.is_none();
            self.choose(if bar { Choice::Bar } else { Choice::Click }, e.time_ns);
        }
        for did in std::mem::take(&mut self.controls.did) {
            let s = self.sight();
            let keys = &mut self.controls.keys;
            match did {
                Did::Choose(c) => keys.choose(c, e.time_ns, &s),
                Did::Start => keys.start(None, e.time_ns, &s),
                Did::SendAway { id, goes } => keys.send_away(id, goes, e.time_ns, &s),
            }
        }
        let s = self.sight();
        if e.kind == BUTTON
            && let Some(menu) = row
            && self.on_row().is_none()
        {
            self.controls.keys.start(menu, e.time_ns, &s);
        }
        let had = self.controls.keys.owner().map(|o| o.id);
        if s.owner.map(|o| o.id) != had {
            self.choose(Choice::Here, e.time_ns);
        }
    }

    /// When `take_kept` has something to do.
    pub fn kept_deadline(&self) -> u64 {
        self.controls.keys.wake_at().min(self.hold_end())
    }
    /// Call this at each wakeup, before what woke windowd is handled.
    pub fn clock(&mut self, now: u64) {
        self.controls.now = now;
        self.expire_drag(now);
    }
    /// The client of the window in front did not take keys.
    pub fn keys_lost(&mut self) {
        self.controls.keys.lose(self.controls.now);
    }
    /// On an empty desktop the keys are for the test, which starts programs with
    /// them. It types into a new window at once.
    #[cfg(any(test, feature = "desktop-tests"))]
    pub fn forget_loss(&mut self) {
        let s = self.sight();
        self.controls.keys.forget(&s);
    }
    /// For the log: whether keys were dropped, once the person has stopped typing.
    /// Never which, and not how many: that can be the length of a password.
    pub fn take_dropped(&mut self, now: u64) -> bool {
        self.controls.keys.take_lost(now)
    }
    /// Why the last key was lost that did not wait, and nothing about the key.
    #[cfg(feature = "desktop-tests")]
    pub fn take_why(&mut self) -> Option<&'static str> {
        self.controls.why.take()
    }
    /// When `take_dropped` has something to say.
    pub fn dropped_deadline(&self) -> u64 {
        self.controls.keys.lost_deadline()
    }
    /// The keys that waited, once their window has the focus and is on screen.
    /// Call this after the clients have heard of a new focus.
    pub fn take_kept(&mut self, now: u64) -> Option<(u64, Routing)> {
        self.follow();
        self.sheet_drew();
        self.launcher_drew();
        let s = self.sight();
        let (id, events) = self.controls.keys.take(now, &s, &mut self.held)?;
        let mut route = Routing::default();
        for e in &events {
            route.send(e, None);
        }
        Some((id, route))
    }
    /// The client of this surface was let go at `at`, a moment ago.
    pub fn retire_surface(&mut self, id: u64, at: u64) {
        self.sheet_gone(id, at);
        self.remove_surface(id);
    }
    /// A client's own request. `ready` is why it is refused unseen, if it is.
    /// The switcher's says where the keys go that were typed since the
    /// choice, and a refusal is an answer too.
    pub fn manage_by(
        &mut self,
        id: u64,
        l: &AttachedDesktop,
        rights: Grants,
        generation: u64,
        q: &Manage,
        ready: Result<(), Status>,
    ) -> Result<(), Status> {
        let found = (self.keys(), self.held);
        let activate = q.operation == ACTIVATE;
        let answer = activate.then(|| self.controls.keys.due(id)).flatten();
        let result = ready.and_then(|()| match answer {
            Some(a) if a.overruled => Err(sumi_proto::UNAVAILABLE),
            _ => self.manage_now(l, rights, generation, q),
        });
        let done = result.is_ok();
        let mut chosen = false;
        if done {
            chosen =
                (activate || q.operation == SWITCH) && self.chosen_by(Some(id), answer.is_some());
            self.settle_hold(chosen, found);
        }
        let moved = done && self.keys() != found.0;
        if done && !moved {
            // The focus did not move, so no reset releases these keys.
            self.held = found.1;
        }
        let asked = Asked {
            by: id,
            bar: self.spaces.is_panel(id),
            activate,
            done,
            moved,
            answer,
            chosen,
            kept: self.controls.hold.is_some(),
        };
        let s = self.sight();
        self.controls.keys.asked(&asked, &s);
        result
    }
    /// A key that no window gets. The log of a test desktop says why.
    pub(super) fn note_why(&mut self, e: &ScreenInput, _why: &'static str) {
        if types(e.kind, e.code, e.value) {
            #[cfg(feature = "desktop-tests")]
            {
                self.controls.why = Some(_why);
            }
        }
    }
}
