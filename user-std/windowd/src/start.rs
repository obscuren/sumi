//! Super+Space. It opens and closes the sheet, or starts the launcher, as one
//! of them has bound the key. If nobody has, the press is owed for ten seconds
//! to whoever binds it next.
//!
//! Who presses it types on at once, and those keys are for what it brings. So
//! from the press on no window has the keys that the person has not chosen
//! after it: a new window comes below the sheet, and a program that brings one
//! forward brings it there. A choice is a click in a window, the switcher, the
//! bar after a click on it, and a shortcut that leaves another window in front.
//! Closing the sheet chooses nothing: the window from before has the keys again.
//!
//! The sheet can still show an old picture, or none. The keys wait for one that
//! was made after the press, at most 64 of them and ten seconds. Then they are dropped
//! until it shows, until Escape, or until another choice. After that the person has
//! to pause before a key counts again (keys.rs).
//! A program that has no such picture three seconds after windowd has opened the
//! sheet is taken for hung. It loses the sheet and the keys that waited, and the
//! press is owed again. One that lives and asks to close after the first second keeps
//! its place, and the window from before has the keys again after a pause. Ten seconds
//! after a sheet that went, or a press that nobody has taken, the window in front has
//! the keys again.
use super::*;
use crate::keys::Press;
use sumi_proto::{
    ACCESS_DENIED, NOT_FOUND, OK, Stamp, UNAVAILABLE,
    input::KEY,
    screen::{ScreenInput, mods},
    window::{
        FREE_POINTER,
        admission::{self, Binding},
        desktop::{
            chooser::SPACE,
            sheet::{CLOSED, RUNNER, WINDOW},
        },
    },
};

const OWED_NS: u64 = 10_000_000_000;

/// The person's last choice was Super+Space. This says who has the keys on the desk, and
/// `Keys` what becomes of a key.
pub(super) struct Hold {
    /// The sheet that has the keys. None: nobody has them.
    sheet: Option<u64>,
    /// No picture of it since the press has been on the screen yet.
    waits: bool,
    /// When the person asked for it.
    since: u64,
    /// Without a sheet: when the window from before has the keys again.
    until: u64,
    /// Until then the press is for whoever binds the key.
    owed: bool,
    before: Before,
    /// The person clicked on the bar, and typed nothing since.
    bar: bool,
}
/// Who had the keys before the press, and has them again if nothing comes.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Window(u64),
    /// There were windows, but the person had clicked beside them.
    Nobody,
    /// There was no window.
    Empty,
}
impl Hold {
    fn new(before: Before, until: u64) -> Self {
        Self {
            sheet: None,
            waits: false,
            since: 0,
            until,
            owed: false,
            before,
            bar: false,
        }
    }
    fn sheet_went(&mut self, at: u64) {
        (self.sheet, self.waits) = (None, false);
        self.until = at.saturating_add(OWED_NS);
    }
}
impl Desk {
    /// The window that has the keys. `focused` says whether it knows.
    pub(super) fn keys(&self) -> Option<u64> {
        self.front()
            .filter(|_| self.scene.as_ref().is_some_and(|s| s.focused))
    }
    /// Whether the keys are with this window or with its dialog or pop-up.
    fn keys_in(&self, root: u64) -> bool {
        self.keys().is_some_and(|id| self.spaces.root(id) == root)
    }
    fn before(&self) -> Before {
        let launcher = |id: u64| self.controls.keys.is_closed(id);
        match (&self.controls.hold, self.keys(), self.front()) {
            (Some(hold), ..) => hold.before,
            // It closes now, and what lies below it has the keys then.
            (_, Some(id), _) if launcher(id) => {
                let mut all = self.scene.iter().flat_map(|s| s.layers.iter().rev());
                let next = all.find(|l| l.image.geometry.takes_keys() && l.image.surface != id);
                next.map_or(Before::Empty, |l| Before::Window(l.image.surface))
            }
            (_, Some(id), _) => Before::Window(id),
            (_, None, Some(_)) => Before::Nobody,
            _ => Before::Empty,
        }
    }
    /// Super+Space, if it is not for the launcher.
    pub(super) fn super_space(
        &mut self,
        l: &AttachedDesktop,
        e: &ScreenInput,
        out: &mut Vec<(u64, Routing)>,
    ) -> bool {
        if (e.kind, e.code, e.value, e.mods) != (KEY, SPACE, 1, mods::SUPER) {
            return false;
        }
        let sheet = self.spaces.sheet_id();
        let owner = self.controls.starter();
        if owner.is_some() && owner != sheet {
            return false;
        }
        self.spaces.consume(e.code);
        if owner.is_none() || self.controls.locked {
            self.end_begun(e.time_ns, out);
            self.owe(e.time_ns, true);
        } else if self.spaces.open_sheet().is_some() {
            self.person_closes(l, e.time_ns, out);
        } else {
            self.person_opens(l, e.time_ns, out);
        }
        true
    }
    /// With the key, or by the edge of the desktop (slide.rs).
    pub(super) fn person_opens(
        &mut self,
        l: &AttachedDesktop,
        now: u64,
        out: &mut Vec<(u64, Routing)>,
    ) {
        self.end_begun(now, out);
        self.bring_sheet(l, now, Choice::Sheet);
    }
    /// In the same two ways.
    pub(super) fn person_closes(
        &mut self,
        l: &AttachedDesktop,
        now: u64,
        out: &mut Vec<(u64, Routing)>,
    ) {
        self.end_begun(now, out);
        self.close_sheet(l);
        self.choose(Choice::Here, now);
    }
    /// The person does something else now. So the launcher or the switcher closes.
    fn end_begun(&mut self, at: u64, out: &mut Vec<(u64, Routing)>) {
        if let Some(cancel) = self.controls.cancel_active() {
            let s = self.sight();
            self.controls.keys.send_away(cancel.0, true, at, &s);
            out.push(cancel);
        }
        self.end_pick();
        self.stop_drag();
        if let Some(s) = &mut self.scene {
            s.menu = None;
        }
    }
    /// Escape while the keys are for nobody yet. It undoes the press.
    pub(super) fn escape_start(&mut self, l: &AttachedDesktop, e: &ScreenInput) -> bool {
        if (e.kind, e.code, e.value, e.mods) != (KEY, 0x29, 1, 0)
            || self.controls.busy()
            || self.menu_open()
        {
            return false;
        }
        let Some(hold) = &self.controls.hold else {
            return false;
        };
        if hold.sheet.is_some() && !hold.waits {
            return false;
        }
        self.spaces.consume(e.code);
        if self.spaces.open_sheet().is_some() {
            self.close_sheet(l);
        } else if let Some(hold) = self.drop_hold() {
            self.give_back(hold.before);
        }
        self.choose(Choice::Here, e.time_ns);
        true
    }
    /// Nobody has the keys until something comes that the person chose.
    fn owe(&mut self, at: u64, owed: bool) {
        let mut hold = Hold::new(self.before(), at.saturating_add(OWED_NS));
        hold.owed = owed;
        self.let_go();
        self.controls.hold = Some(hold);
        self.keep_hold();
        self.choose(Choice::Here, at);
    }
    /// What is down in the window in front is not for the next one.
    fn let_go(&mut self) {
        self.stop_drag();
        self.held = [0; 4];
        self.grab = Grab::None;
        self.pointer.reset();
    }
    /// Closed it comes as the runner, and as a window it comes forward. It has
    /// the keys, and they wait for its picture.
    fn bring_sheet(&mut self, l: &AttachedDesktop, now: u64, by: fn(u64) -> Choice) {
        let Some(id) = self.spaces.sheet_id() else {
            return;
        };
        let mut hold = Hold::new(self.before(), u64::MAX);
        // The person can have clicked on the bar while the press was owed.
        hold.bar = self.controls.hold.as_ref().is_some_and(|h| h.bar);
        let place = match self.spaces.sheet_position() {
            Some(WINDOW) => {
                self.bring_window(id);
                Ok(None)
            }
            Some(CLOSED) => self.move_sheet(l, RUNNER, 0).map(Some),
            _ => {
                // Also on the other desktops, where a window was chosen since.
                self.spaces.touch(id);
                Ok(None)
            }
        };
        let Ok(place) = place else {
            // The screen is too low for it.
            return self.owe(now, false);
        };
        self.spaces.want_picture(place);
        hold.sheet = Some(id);
        hold.waits = true;
        hold.since = now;
        self.controls.hold = Some(hold);
        self.keep_hold();
        self.choose(by(id), now);
    }
    fn bring_window(&mut self, id: u64) {
        let had = self.keys();
        let Some(s) = self.scene.as_mut() else { return };
        let Some(key) = self.spaces.bring(s, id) else {
            return;
        };
        if had != Some(key) {
            self.let_go();
        }
    }
    /// By the keyboard. The window from before the press has the keys again.
    pub(super) fn close_sheet(&mut self, l: &AttachedDesktop) {
        let hold = self.controls.hold.take();
        self.shut_sheet(l, hold);
    }
    fn shut_sheet(&mut self, l: &AttachedDesktop, hold: Option<Hold>) {
        // Closing is refused only without a sheet.
        let _ = self.move_sheet(l, CLOSED, 0);
        if let Some(hold) = hold {
            self.give_back(hold.before);
        }
    }
    fn give_back(&mut self, before: Before) {
        let had = self.keys();
        self.raise_before(before);
        let Some(s) = self.scene.as_mut() else { return };
        s.focused = before != Before::Nobody && s.layers.top().is_some();
        if self.keys() != had {
            // What is down in the sheet is not for the next one.
            self.held = [0; 4];
        }
    }
    /// Above the windows that came by themselves meanwhile.
    fn raise_before(&mut self, before: Before) {
        let Some(s) = self.scene.as_mut() else { return };
        if let Before::Window(id) = before {
            let here = |id: &u64| s.layers.iter().any(|l| l.image.surface == *id);
            // A pop-up can be gone. Its window is not.
            let window = || self.spaces.key_of(family::root(id));
            let id = Some(id).filter(here).unwrap_or_else(window);
            if s.layers.top().is_none_or(|l| l.image.surface != id) && s.layers.raise(id) {
                self.spaces.touch(id);
            }
        }
    }
    /// The sheet, or its dialog, lies in front. False if it is not on the desk.
    fn raise_sheet(&mut self, id: u64) -> bool {
        let Some(s) = self.scene.as_mut() else {
            return false;
        };
        let on_desk = |id: &u64| s.layers.iter().any(|l| l.image.surface == *id);
        if !on_desk(&id) {
            return false;
        }
        let id = self.spaces.child(id).filter(on_desk).unwrap_or(id);
        s.layers.raise(id);
        self.spaces.keep_front(id);
        true
    }
    /// The person turned to a terminal that is still to come, or to a menu of the
    /// bar. If nothing comes of it, or the sheet closes, the next in front is the
    /// window from before, and none that came by itself.
    fn turn_away(&mut self) {
        let Some(hold) = self.drop_hold() else { return };
        self.raise_before(hold.before);
        if let Some(id) = hold.sheet {
            self.raise_sheet(id);
        }
    }
    /// The person chose something else. A sheet without a picture closes, as the
    /// picture would come over what was chosen.
    fn drop_hold(&mut self) -> Option<Hold> {
        let hold = self.controls.hold.take()?;
        self.spaces.close_undrawn();
        Some(hold)
    }
    /// After each event and before the clients hear who has the keys. It takes
    /// them back from a window that came by itself.
    pub(super) fn keep_hold(&mut self) {
        let clicked = std::mem::take(&mut self.controls.clicked);
        let began = std::mem::take(&mut self.controls.began);
        let chose = std::mem::take(&mut self.spaces.chose);
        let captured = self.pointer.capture.is_some();
        let Some(hold) = &mut self.controls.hold else {
            return;
        };
        let sheet = hold.sheet;
        if clicked && captured {
            hold.bar = true;
        }
        match began {
            Some(SPACE) => {
                if let Some(hold) = self.drop_hold() {
                    self.give_back(hold.before);
                }
                return;
            }
            Some(_) => {
                // A terminal comes. Until then the keys stay where they are.
                self.turn_away();
                return;
            }
            None => {}
        }
        let ours = sheet.is_some_and(|id| self.keys_in(id));
        if ours {
            return;
        }
        if chose || clicked && !captured {
            self.drop_hold();
            return;
        }
        let there = sheet.filter(|&id| self.spaces.sheet_id() == Some(id));
        let there = there.filter(|_| self.spaces.sheet_position() != Some(CLOSED));
        if there != sheet {
            // It is gone. Nobody chose the window behind it.
            let now = self.controls.now;
            self.controls.keys.sheet_went(now, now);
            if let Some(hold) = &mut self.controls.hold {
                hold.sheet_went(now);
            }
        }
        self.held = [0; 4];
        let focused = there.is_some_and(|id| self.raise_sheet(id));
        if let Some(s) = self.scene.as_mut() {
            s.focused = focused;
            // A window that waits for its first frame stays behind. Nobody chose it.
            s.layers.coming = Default::default();
        }
    }
    /// Whether a window that is new on the screen gets no keys.
    pub(super) fn holds_back(&mut self, id: u64, g: &state::Geometry) -> bool {
        let Some(hold) = &self.controls.hold else {
            return false;
        };
        if !g.takes_keys() || self.spaces.position(id).is_some() {
            return false;
        }
        let Some(r) = g.relative else {
            return hold.sheet != Some(id);
        };
        if hold.sheet == Some(r.parent) {
            return false;
        }
        if hold.bar && self.spaces.is_panel(r.parent) {
            // The menu of the bar, which the person clicked for.
            self.turn_away();
            self.choose(Choice::Bar, self.controls.now);
            return false;
        }
        true
    }
    /// Whether the person stands behind a request of this client to bring a
    /// window forward. `answer`: it is the switcher's to a choice that counts.
    pub(super) fn chosen_by(&mut self, id: Option<u64>, answer: bool) -> bool {
        let Some(hold) = &mut self.controls.hold else {
            return false;
        };
        let clicked = hold.bar && id.is_none_or(|id| self.spaces.is_panel(id));
        if clicked {
            hold.bar = false;
        }
        answer || clicked || id.is_some() && hold.sheet == id && !hold.waits
    }
    /// After a request that `chosen_by` has judged. `had` is what it found.
    pub(super) fn settle_hold(&mut self, chosen: bool, had: (Option<u64>, [u64; 4])) {
        let Some(hold) = &self.controls.hold else {
            return;
        };
        if chosen && !hold.sheet.is_some_and(|id| self.keys_in(id)) {
            self.drop_hold();
            return;
        }
        self.keep_hold();
        if self.keys() == had.0 {
            // The keys did not move, so no reset releases these.
            self.held = had.1;
        }
    }
    /// The bar asks for what Super+Space brings, and the sheet has the key.
    pub(super) fn request_sheet(&mut self, l: &AttachedDesktop, now: u64) {
        self.typed_on();
        let held = self.controls.hold.as_ref().and_then(|h| h.sheet);
        match held.filter(|_| self.spaces.open_sheet().is_some()) {
            None => self.bring_sheet(l, now, Choice::SheetOfBar),
            // The keys were for the switcher's choice.
            Some(id) if self.controls.keys.awaits_answer() => self.choose(Choice::Sheet(id), now),
            Some(_) => {}
        }
    }
    /// Once in a turn. Gives a press that is owed to who has bound the key, and
    /// answers with the sheet's launch if its program is taken for hung.
    pub fn start_turn(&mut self, l: &AttachedDesktop, now: u64) -> Option<u64> {
        let ready = self.current.is_some() && !self.suspended;
        let end = self.hold_end();
        if ready && now >= end {
            self.end_hold();
        }
        if ready
            && now < end
            && self.controls.hold.as_ref().is_some_and(|h| h.owed)
            && !self.controls.locked
            && let Some(owner) = self.controls.starter()
        {
            if self.spaces.sheet_id() == Some(owner) {
                self.bring_sheet(l, now, Choice::OwedSheet);
            } else {
                // Refused in the middle of something. Then the next turn asks.
                let _ = self.request_launcher(now);
            }
        }
        let hidden = |id| self.spaces.position(id).is_some() && self.hides(id);
        let seen = ready && self.spaces.sheet_id().is_some_and(|id| !hidden(id));
        self.spaces.await_picture(seen, now)
    }
    /// When `start_turn` has something to do.
    pub fn start_deadline(&self) -> u64 {
        self.spaces.picture_deadline()
    }
    /// So long nobody has the keys. `start_turn` ends that.
    pub(super) fn hold_end(&self) -> u64 {
        let hold = self.controls.hold.as_ref();
        let nobody = hold.filter(|h| h.sheet.is_none() && !self.suspended);
        nobody.map_or(u64::MAX, |h| h.until)
    }
    /// The window in front has the keys again, also if it came by itself meanwhile: it is
    /// what the person sees.
    fn end_hold(&mut self) {
        let Some(hold) = self.controls.hold.take() else {
            return;
        };
        if let Some(s) = self.scene.as_mut() {
            s.focused = hold.before != Before::Nobody && s.layers.top().is_some();
        }
    }
    /// For the client of the sheet: draw, and with this size. What it drew
    /// before does not count any more.
    pub fn take_wanted(&mut self, id: u64) -> Option<state::Geometry> {
        let place = self.spaces.take_wanted(id)?;
        let layer = self
            .scene
            .as_ref()
            .and_then(|s| self.spaces.layer(s, id))
            .map(|l| l.image.geometry);
        layer.or(place)
    }
    /// Whether this is the sheet, and no picture from after it was opened is on the screen.
    pub(super) fn sheet_waits(&self, id: u64) -> bool {
        let hold = self.controls.hold.as_ref();
        if !hold.is_some_and(|h| h.waits && h.sheet == Some(id)) {
            return false;
        }
        let commit = self.spaces.fresh_picture(id);
        let shown = self.presented.iter().flat_map(|s| s.layers.iter());
        let mut all = shown.map(|l| l.image);
        !all.any(|i| i.surface == id && commit.is_some_and(|c| i.commit >= c))
    }
    /// The sheet has its picture on the screen.
    pub(super) fn sheet_drew(&mut self) {
        let s = self.sight();
        let window = self.spaces.sheet_position() == Some(WINDOW);
        let Some(hold) = self.controls.hold.as_mut().filter(|h| h.waits) else {
            return;
        };
        if s.in_view && !s.undrawn && s.owner.map(|o| o.root) == hold.sheet {
            hold.waits = false;
            self.controls.shown_after = Some(s.now.saturating_sub(hold.since));
            if window {
                // From now on it is a window like the others.
                self.controls.hold = None;
            }
        }
    }
    /// For the log: how long the first picture took, from the key or the hand of the person until it was
    /// on the screen, in nanoseconds. Each opening is told once.
    pub fn take_sheet_shown(&mut self) -> Option<u64> {
        self.controls.shown_after.take()
    }
    /// Its client was let go at `at`.
    pub(super) fn sheet_gone(&mut self, id: u64, at: u64) {
        let Some(hold) = self.controls.hold.as_mut().filter(|h| h.sheet == Some(id)) else {
            return;
        };
        hold.owed = hold.waits;
        hold.sheet_went(at);
        self.controls.keys.sheet_went(at, self.controls.now);
    }
    /// Whether a request of the sheet's own program closes it. One that was on
    /// its way while the person opened it does not.
    pub(super) fn may_close(&self, id: u64) -> bool {
        let hold = self.controls.hold.as_ref();
        !hold.is_some_and(|h| h.waits && h.sheet == Some(id))
    }
    /// Its program closes it without the picture. What was typed for it is lost, and no
    /// other window gets the rest of that line.
    pub(super) fn sheet_gave_up(&mut self, id: u64) {
        let hold = self.controls.hold.as_mut();
        if let Some(hold) = hold.filter(|h| h.sheet == Some(id)) {
            hold.waits = false;
        }
        self.sheet_moved(id, None);
        let s = self.sight();
        self.controls.keys.sheet_gave_up(id, &s);
    }
    /// The sheet went to another position at the wish of its program. As a window
    /// it keeps the keys. Closed it gives them back, as it does by its key: Escape
    /// is for the program once the sheet shows. `press`: that has started a program there.
    pub(super) fn sheet_moved(&mut self, id: u64, press: Option<Press>) {
        let position = self.spaces.sheet_position();
        let over = matches!(position, Some(CLOSED | WINDOW));
        let hold = &mut self.controls.hold;
        let hold = hold.take_if(|h| over && h.sheet == Some(id) && !h.waits);
        // The window from before does not go above what the person has started.
        let came = press.is_some_and(|p| p.raises != self.spaces.raises());
        if let Some(hold) = hold.filter(|_| position == Some(CLOSED) && !came) {
            self.give_back(hold.before);
        }
        if let Some(press) = press {
            let s = self.sight();
            self.controls.keys.started(press, &s);
        }
    }
    /// The screen is locked, or not any more. The seat says it as well, before
    /// this or after it.
    pub fn lock(&mut self, l: &AttachedDesktop, locked: bool) -> Result<(), Status> {
        if !self.controls.leased {
            return Err(UNAVAILABLE);
        }
        self.controls.locked = locked;
        if locked {
            let hold = self.drop_hold();
            if self.spaces.open_sheet().is_some() {
                self.shut_sheet(l, hold);
            } else if let Some(hold) = hold {
                self.give_back(hold.before);
            }
            self.controls.keys.release_sheet(self.controls.now);
            self.end_motion(l);
        }
        Ok(())
    }
    /// The same, from the connection of a broker, and the answer to it. `from` is
    /// who sent it, and `place` whose sheet that connection holds.
    pub fn lock_by(
        &mut self,
        l: &AttachedDesktop,
        broker: Option<&Stamp>,
        from: &Stamp,
        place: Option<Binding>,
        handles: usize,
        msg: &[u8],
    ) -> Status {
        let mut judge = || {
            if handles != 0 {
                return Err(BAD_MESSAGE);
            }
            let (binding, locked) = admission::parse_locked(msg)?;
            if broker != Some(from) {
                return Err(ACCESS_DENIED);
            }
            if place != Some(binding) {
                return Err(NOT_FOUND);
            }
            self.lock(l, locked)
        };
        judge().err().unwrap_or(OK)
    }
    /// Whether some connection has the place of the sheet. Only that one can
    /// tell of a lock.
    pub fn lease(&mut self, leased: bool) {
        self.controls.leased = leased;
        if !leased {
            self.controls.locked = false;
            self.hold_on_seat();
        }
    }
    /// A seat that is disabled may be locked. What was typed before is over, and
    /// if nobody can say more, so is the press.
    pub(super) fn hold_on_seat(&mut self) {
        let away = self.current.as_ref().is_some_and(|s| !s.enabled);
        if away
            && (self.controls.locked || !self.controls.leased)
            && let Some(hold) = self.drop_hold()
        {
            self.give_back(hold.before);
        }
    }
    /// Whether windows make room for a sheet, or did.
    pub fn has_sheet(&self) -> bool {
        self.spaces.sheet_id().is_some()
    }
    /// The surface keeps the keys, but what was down in it is not any more.
    pub(super) fn note_reset(&mut self, id: u64, had: (u8, bool)) {
        if had.0 != FREE_POINTER || had.1 {
            let old = self.resets.remove(&id).unwrap_or_default();
            let pointer = old.pointer || had.0 != FREE_POINTER;
            self.resets.insert(
                id,
                Reset {
                    pointer,
                    keys: old.keys || had.1,
                },
            );
        }
    }
    /// What the client of this surface has to hear, as nothing else tells it. If
    /// it has not the keys any more, it hears that.
    pub fn take_reset(&mut self, id: u64) -> Option<Reset> {
        self.resets.remove(&id).filter(|_| self.focused(id))
    }
    /// What the bar asks for from now on is not for the last click on it.
    pub(super) fn typed_on(&mut self) {
        if let Some(hold) = &mut self.controls.hold {
            hold.bar = false;
        }
    }
}
/// `windowd` ended what a client had, and the client keeps the keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reset {
    /// It had taken the pointer.
    pub pointer: bool,
    /// Something was down.
    pub keys: bool,
}
