//! Keys typed while the focus moves to another window that the person chose:
//! with the keyboard, at the bar, in a menu or with a button in a title. The
//! shell's switcher answers a moment after Super is up, and a covered window
//! takes no input before a frame has shown it. A key pressed in between is
//! meant for the new window, so it waits here for that window. It also waits if
//! the window is in view, but a frame that is on its way will hide it again.
//!
//! At the bar the wait begins with the click, as the bar is a program and asks for
//! the window a moment later. If it asks for none in two seconds, the window in
//! front has the keys, if it is still the one from the click.
//!
//! The person's last choice wins. A button press, the start of the launcher
//! or a shortcut that picks a window or a desktop ends the wait: the keys that
//! waited are dropped, and the switcher's answer to the older choice is
//! refused. Only a shortcut that leaves in front the very window the keys wait
//! for changes nothing. Another Super+Tab drops them when its choice is made,
//! not when Tab goes down, and the keys after it wait for its own answer.
//!
//! The switcher has two seconds for its answer. Once the window is known, its
//! keys can go nowhere else. They wait for its picture until ten seconds after
//! the choice.
//!
//! The 65th key drops all of them. So do these limits, a refused switch, the
//! end of the switcher before its answer, and the loss of the new window or of
//! its focus. windowd can be behind and read a key after such an end that was
//! pressed before it. That key is dropped as well: it was never for the window
//! that is in front then. After any of these the person has to pause before a
//! key counts again (pause.rs). A choice of the person is no loss, and neither
//! is a new seat epoch: what is typed around a lock screen or an admin box is
//! not theirs.
//!
//! The protocol does not number the answers. They are counted, and a choice
//! that has no answer after two seconds is forgotten at the next choice. If
//! its answer still comes then, it is taken for the answer to that next one.
//! The next choice's own answer then has nothing to be checked against, and is
//! carried out even if the person has overruled that choice.
use super::{controls::Controls, pause::types, *};
use crate::observe::Grants;
use sumi_proto::{
    screen::ScreenInput,
    window::desktop::{ACTIVATE, Manage, SWITCH},
};

/// Presses and repeats. Each press can add one release.
const MAX_KEYS: usize = 64;
/// Since the choice: for the switcher's answer, and for what the bar does.
const LIMIT_NS: u64 = 2_000_000_000;
/// Since the choice: for the picture of the window, once that is known.
const PICTURE_NS: u64 = 10_000_000_000;
/// They choose a row in a menu, and close it.
pub(super) const RETURN: u16 = 0x28;
const ESCAPE: u16 = 0x29;

/// A choice that the switcher has still to answer. It answers in order.
pub(super) struct Choice {
    owner: u64,
    until: u64,
    /// The person chose something else since.
    overruled: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum Goal {
    /// The window that this switcher's last answer will name.
    Answer(u64),
    Window(u64),
    /// What the bar does after a click. This window had the keys then, if the person
    /// had seen it in front or chosen it.
    Bar(Option<u64>),
    /// The sheet that Super+Space brought (start.rs).
    Sheet,
}
pub(super) struct Kept {
    goal: Goal,
    /// The time of the choice.
    since: u64,
    events: Vec<ScreenInput>,
    /// Keys whose press waits here and whose release has not come yet.
    held: [u64; 4],
    keys: usize,
    /// Dropped, and the pause has not heard of it yet.
    lost: bool,
    /// Another window came to the front meanwhile, and nobody chose it.
    moved: bool,
}
impl Kept {
    pub(super) fn sheet(now: u64) -> Self {
        Self::new(Goal::Sheet, now)
    }
    /// The bar was clicked for the sheet. So the keys since then are for that.
    pub(super) fn for_sheet(self) -> Self {
        Self {
            goal: Goal::Sheet,
            ..self
        }
    }
    /// When what waits is dropped. After a click on the bar it can be given then.
    fn ends(&self) -> u64 {
        self.since.saturating_add(match self.goal {
            Goal::Answer(_) | Goal::Bar(_) => LIMIT_NS,
            Goal::Window(_) => PICTURE_NS,
            // As long as the sheet itself may need (spaces/sheet.rs). That time runs
            // from when windowd opened it, which can be long after the key.
            Goal::Sheet => u64::MAX,
        })
    }
    /// Drops what waits. Can it be part of a line?
    pub(super) fn drop_keys(&mut self) -> bool {
        self.held = [0; 4];
        let mut keys = self.events.drain(..);
        keys.any(|e| types(e.kind, e.code, e.value))
    }
    fn new(goal: Goal, now: u64) -> Self {
        Self {
            goal,
            since: now,
            events: Vec::new(),
            held: [0; 4],
            keys: 0,
            lost: false,
            moved: false,
        }
    }
    /// Takes a key, or drops it with those that waited. False: it is for the
    /// window in front.
    pub(super) fn push(&mut self, e: &ScreenInput, held: &[u64; 4]) -> bool {
        let (i, bit) = (e.code as usize / 64, 1u64 << (e.code % 64));
        let Some(word) = self.held.get_mut(i) else {
            return true;
        };
        let waits = *word & bit != 0;
        match e.value {
            0 if waits => {
                *word &= !bit;
                self.events.push(*e);
            }
            // The window that saw the press gets the release.
            0 => return held[i] & bit == 0,
            2 if !waits => (),
            _ => {
                if self.keys == MAX_KEYS {
                    // So none after it waits either: text with a hole in it is
                    // worse than no text.
                    self.lost = self.drop_keys() | types(e.kind, e.code, e.value);
                } else {
                    *word |= bit;
                    self.keys += 1;
                    self.events.push(*e);
                }
            }
        }
        true
    }
    /// Whether keys were dropped since the pause heard of it.
    pub(super) fn take_lost(&mut self) -> bool {
        std::mem::take(&mut self.lost)
    }
    /// All of it, for the window that is on the screen now. Later repeats and
    /// releases follow their presses.
    pub(super) fn give(self, held: &mut [u64; 4]) -> Option<Routing> {
        for (word, kept) in held.iter_mut().zip(self.held) {
            *word |= kept;
        }
        let mut route = Routing::default();
        for e in &self.events {
            route.send(e, None);
        }
        (!route.actions.is_empty()).then_some(route)
    }
}

impl Controls {
    /// Keys reach no window. `hole`: they can be part of a line.
    pub(super) fn lose(&mut self, hole: bool) {
        if hole {
            self.pause.lose(self.now);
        }
    }
    pub(super) fn lose_key(&mut self, e: &ScreenInput) {
        self.lose(types(e.kind, e.code, e.value));
    }
    /// The same for a key that did not wait. The log of a test desktop says why.
    pub(super) fn lose_at_once(&mut self, e: &ScreenInput, _why: &'static str) {
        self.lose_key(e);
        #[cfg(feature = "desktop-tests")]
        if types(e.kind, e.code, e.value) {
            self.why = Some(_why);
        }
    }
    /// The switcher was told to activate its choice.
    pub(super) fn keep_for_switcher(&mut self, owner: u64, now: u64) {
        let until = now.saturating_add(LIMIT_NS);
        self.choices.retain(|c| now < c.until);
        self.choices.push(Choice {
            owner,
            until,
            overruled: false,
        });
        self.kept = Some(Kept::new(Goal::Answer(owner), now));
        self.pause.started();
        self.chosen(now);
        self.drop_typed();
    }
    /// The person chose something at `at`. The pause is for a line that was meant for the
    /// window before, so it ends if nothing of that was lost. A key from before the choice
    /// can be read after it, and is for nobody.
    pub(super) fn chosen(&mut self, at: u64) {
        self.pause.chosen();
        self.failed_at = at;
    }
    /// A shortcut gave the focus to this window, which is not on screen yet.
    /// None ends an earlier wait.
    pub(super) fn keep_for(&mut self, window: Option<u64>, now: u64) {
        self.kept = window.map(|id| Kept::new(Goal::Window(id), now));
    }
    /// The person chose something else. The answers that are due stay counted,
    /// so that none of them is taken for the answer to a later choice.
    pub(super) fn overrule(&mut self) {
        self.kept = None;
        self.overrule_choices();
    }
    /// A shortcut picked a window or a desktop. If that left the focus where
    /// it was, keys that wait for the window in front still belong to it.
    pub(super) fn overrule_choices(&mut self) {
        for c in &mut self.choices {
            c.overruled = true;
        }
        self.kept.take_if(|k| matches!(k.goal, Goal::Answer(_)));
        self.failed_at = 0;
        self.pause.started();
    }
    /// Whether keys wait for what the switcher says.
    pub(super) fn awaits_answer(&self) -> bool {
        let kept = self.kept.as_ref();
        kept.is_some_and(|k| matches!(k.goal, Goal::Answer(_)))
    }
    /// The switcher is gone, so it will not answer.
    pub(super) fn abandon_choices(&mut self, id: u64) {
        self.choices.retain(|c| c.owner != id);
        let kept = self.kept.as_ref();
        if kept.is_some_and(|k| k.goal == Goal::Answer(id)) {
            self.fail_kept();
        }
    }
    /// The wait is over, and its window never had the keys. The person did not
    /// choose that.
    pub(super) fn fail_kept(&mut self) {
        self.fail_at(self.now);
    }
    fn fail_at(&mut self, now: u64) {
        if let Some(mut kept) = self.kept.take() {
            self.failed_at = now.min(kept.ends());
            // Its window has the keys still, but nobody sees it.
            self.unseen |= matches!(kept.goal, Goal::Window(_));
            let lost = kept.drop_keys();
            self.lose(lost);
            if kept.moved {
                self.pause.change();
            }
        }
    }
    /// The keys are with another window, and not by a choice of the person. `typed`
    /// says whether a line can have begun in the last one.
    pub(super) fn moved_away(&mut self, typed: bool) {
        match &mut self.kept {
            // They are for neither of the two windows.
            Some(kept) if matches!(kept.goal, Goal::Answer(_)) => kept.moved = true,
            _ => {
                self.fail_bar();
                if typed && !self.pause.starting() {
                    self.pause.change();
                }
            }
        }
    }
    /// The keys since a click on the bar are not for what is in front now.
    pub(super) fn fail_bar(&mut self) {
        let kept = self.kept.as_ref();
        if kept.is_some_and(|k| matches!(k.goal, Goal::Bar(_))) {
            self.fail_kept();
        }
    }
    /// Whether the person chose this window, and keys wait for it.
    pub(super) fn waits_for(&self, id: u64) -> bool {
        let kept = self.kept.as_ref();
        kept.is_some_and(|k| k.goal == Goal::Window(id))
    }
    /// The bar opened its menu. That the person closed the last one says nothing of this.
    pub(super) fn bar_brought(&mut self, id: u64, bar: u64) {
        self.closed.take_if(|id| *id == bar);
        if let Some(kept) = &mut self.kept {
            kept.goal = Goal::Window(id);
        }
    }
    /// The person sent this window away.
    pub(super) fn send_away(&mut self, id: u64) {
        self.kept.take_if(|k| k.goal == Goal::Window(id));
    }
    /// What waited too long is dropped.
    fn expire_kept(&mut self, now: u64) {
        let over = |k: &Kept| now >= k.ends() && !matches!(k.goal, Goal::Bar(_));
        if self.kept.as_ref().is_some_and(over) {
            self.fail_at(now);
        }
    }
    /// Every key, before it is given to anyone. `front` has the keyboard. `bar` is the
    /// bar, if that is a menu of it.
    pub(super) fn hear_key(&mut self, e: &ScreenInput, front: Option<u64>, bar: Option<u64>) {
        // One of the last moment still waits, and the turn drops it. So Escape is
        // for the switch then, and not for the sheet.
        self.expire_kept(e.time_ns.saturating_sub(1));
        let kept = self.kept.as_ref();
        if kept.is_some_and(|k| matches!(k.goal, Goal::Window(id) if front != Some(id))) {
            self.fail_kept();
        }
        if let Some(bar) = bar.filter(|_| e.value == 1) {
            self.in_menu(bar, e.code == ESCAPE);
        }
        self.pause.key(e);
    }
    /// Whether this key waits or is dropped, and so is not for the window in
    /// front. `held` has the keys that are down there.
    pub(super) fn keep(&mut self, e: &ScreenInput, held: &[u64; 4]) -> bool {
        if e.value == 2 && self.pause.starting() {
            // It is down since before that. No line goes on with it.
            return true;
        }
        // A launcher that is about to go does not read any more.
        let going = self.owner.is_some_and(|o| self.closing(o.id));
        if e.value != 0 && (e.time_ns < self.failed_at || self.pause.waits() || going) {
            self.lose_at_once(e, "in a pause or after a wait");
            return true;
        }
        let Some(kept) = &mut self.kept else {
            // Nobody had seen the window in front, or not in front.
            let lost = e.value != 0 && (self.unseen || e.time_ns < self.seen_at);
            if lost {
                self.lose_at_once(e, "nobody had seen its window in front");
            }
            return lost;
        };
        let keep = kept.push(e, held);
        let lost = kept.take_lost();
        self.lose(lost);
        keep
    }
    /// An open menu takes the releases, so they are due now.
    pub(super) fn release_kept(&mut self, e: &ScreenInput) {
        let Some(kept) = &mut self.kept else {
            return;
        };
        for code in 0..256u16 {
            if kept.held[code as usize / 64] & 1 << (code % 64) != 0 {
                kept.events.push(ScreenInput {
                    time_ns: e.time_ns,
                    kind: sumi_proto::input::KEY,
                    code,
                    value: 0,
                    mods: 0,
                });
            }
        }
        kept.held = [0; 4];
    }
}

impl Desk {
    /// When keys that still wait are dropped.
    pub fn kept_deadline(&self) -> u64 {
        self.controls.kept.as_ref().map_or(u64::MAX, Kept::ends)
    }
    /// Call this at each wakeup, before what woke windowd is handled.
    pub fn clock(&mut self, now: u64) {
        self.controls.now = now;
        self.expire_drag(now);
    }
    /// The client of the window in front did not take keys.
    pub fn keys_lost(&mut self) {
        self.controls.lose(true);
    }
    /// On an empty desktop the keys are for the test, which starts programs with
    /// them. It types into a new window at once.
    #[cfg(feature = "desktop-tests")]
    pub fn forget_loss(&mut self) {
        self.controls.pause = Default::default();
    }
    /// For the log: whether keys were dropped, once the person has stopped typing.
    /// Never which, and not how many: that can be the length of a password.
    pub fn take_dropped(&mut self, now: u64) -> bool {
        self.controls.pause.take_lost(now)
    }
    /// Why the last key was lost that did not wait, and nothing about the key.
    #[cfg(feature = "desktop-tests")]
    pub fn take_why(&mut self) -> Option<&'static str> {
        self.controls.why.take()
    }
    /// When `take_dropped` has something to say.
    pub fn dropped_deadline(&self) -> u64 {
        self.controls.pause.deadline()
    }
    /// The keys that waited, once their window has the focus and is on screen.
    /// Call this after the clients have heard of a new focus.
    pub fn take_kept(&mut self, now: u64) -> Option<(u64, Routing)> {
        self.follow();
        self.controls.expire_kept(now);
        if let Some(typed) = self.take_typed() {
            return Some(typed);
        }
        let front = self.keys();
        let kept = self.controls.kept.as_mut()?;
        let id = match kept.goal {
            Goal::Window(id) => Some(id),
            // It did nothing.
            Goal::Bar(had) if now >= kept.ends() => had,
            _ => return None,
        };
        let Some(id) = id.filter(|id| front == Some(*id)) else {
            self.controls.fail_kept();
            return None;
        };
        // The window from the click may not show yet. Then they wait for that, if there
        // is time left.
        kept.goal = Goal::Window(id);
        self.controls.expire_kept(now);
        if !self.shown_to_user(id) {
            return None;
        }
        let kept = self.controls.kept.take()?;
        Some((id, kept.give(&mut self.held)?))
    }
    /// The client of this surface was let go at `at`, a moment ago.
    pub fn retire_surface(&mut self, id: u64, at: u64) {
        self.sheet_gone(id, at);
        self.remove_surface(id);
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
        let choices = &mut self.controls.choices;
        let choice = choices.iter().position(|c| activate && c.owner == id);
        let choice = choice.map(|i| choices.remove(i));
        let last = !choices.iter().any(|c| c.owner == id);
        let answer = choice.is_some();
        let now = self.controls.now;
        let result = ready.and_then(|()| match choice {
            Some(c) if c.overruled => Err(sumi_proto::UNAVAILABLE),
            _ => self.manage_now(l, rights, generation, q),
        });
        let mut chosen = false;
        if result.is_ok() {
            chosen = (activate || q.operation == SWITCH) && self.chosen_by(Some(id), answer);
            self.settle_hold(chosen, found);
        }
        let front = self.keys().filter(|_| result.is_ok());
        let moved = result.is_ok() && front != found.0;
        if result.is_ok() && !moved {
            // The focus did not move, so no reset releases these keys.
            self.held = found.1;
        }
        let bar = result.is_ok() && self.spaces.is_panel(id);
        let row = bar && self.controls.pause.in_menu();
        let waits = self.controls.kept.as_ref().map(|k| k.goal);
        let says = match waits {
            Some(Goal::Answer(by)) => by == id && activate && last,
            Some(Goal::Bar(_)) => bar && (activate || moved),
            // An answer after two seconds. The last of several says which window.
            Some(_) => result.is_ok() && answer,
            // Perhaps the menu of the bar has gone before the bar asks.
            None => {
                let chosen = chosen || row && (activate || moved);
                answer || chosen && self.controls.hold.is_none()
            }
        };
        match front {
            Some(window) if says => {
                if answer && moved && waits.is_none() {
                    // Keys went to the last window meanwhile. From now on they wait
                    // for this one, but a line does not go on in it.
                    self.controls.failed_at = now;
                    self.controls.pause.change();
                }
                let goal = Goal::Window(window);
                let kept = &mut self.controls.kept;
                kept.get_or_insert_with(|| Kept::new(goal, now)).goal = goal;
                // It can have had the keys already, before it was chosen.
                (self.controls.unseen, self.controls.seen_at) = (false, 0);
            }
            None if says => self.controls.fail_kept(),
            _ => {}
        }
        if row {
            self.controls.bar_acted(id);
        }
        result
    }
    /// The bar, its menu or the tray was clicked. What it does comes a moment later. A row
    /// of the menu and an icon of the tray can start a program, as Enter does. The bar
    /// itself starts none.
    pub(super) fn click_on_bar(&mut self, e: &ScreenInput) {
        if e.kind != sumi_proto::input::BUTTON {
            return;
        }
        if e.value != 1 {
            self.controls.pause.button_up(e.time_ns);
            return;
        }
        let strip = self.pointer.capture.map(|(id, _)| id);
        let inside = strip.is_none() && matches!(self.grab, Grab::Client(_));
        let menu = self.bar_of(self.keys().filter(|_| inside));
        let bar = strip.filter(|&id| self.spaces.is_panel(id));
        if strip.or(menu).is_some() {
            self.controls.chosen(e.time_ns);
        }
        if bar.is_none() && strip.or(menu).is_some() {
            self.controls.pause.start(e.time_ns, menu.is_some());
        }
        if bar.is_some() && self.controls.hold.is_none() {
            self.await_bar(e.time_ns);
        }
    }
    pub(super) fn await_bar(&mut self, since: u64) {
        let c = &self.controls;
        let had = self.keys().filter(|_| !c.unseen && since >= c.seen_at);
        self.controls.kept = Some(Kept::new(Goal::Bar(had), since));
    }
    /// Whether the person clicked on the bar for this surface: its menu.
    pub(super) fn awaits_bar(&self, g: &state::Geometry) -> bool {
        let kept = self.controls.kept.as_ref();
        kept.is_some_and(|k| matches!(k.goal, Goal::Bar(_)))
            && g.relative.is_some_and(|r| self.spaces.is_panel(r.parent))
    }
}
