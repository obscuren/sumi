//! The desktop's clipboard, and what a window gets while it has not answered yet. **What a person
//! types after Super+V comes after the text**, and the answer comes a moment later. So all input
//! and every proof goes through [`Hold`], in the order in which it came. One request is under way at
//! a time. After a copy, a cut or a paste the rest waits until the desktop has answered.
//!
//! A key that waits brings its text, as every key does. Whether something takes that is asked at its
//! turn, see `TextOwner`.
//!
//! If the answer takes too long, the input goes on without it. The request then stands until the
//! next press, as nobody has typed anything after it yet. From that press on its text is refused.
//!
//! A paste that ends without its text, for whatever reason, is lost. See [`lost`] for
//! what becomes of the input behind it.
use super::{drag, *};
use sumi::clipboard::{Content, Event, about_windows};
use sumi::lifecycle::Dispatcher;
use sumi_exchange::wire::Message;
use sumi_proto::window::{BUTTON, Gesture, KEY, LocalInput, MOTION, OrderedInput};
use sumi_window::hold::{Held, Hold, LIMIT_NS, count};
use sumi_window::strip::Nothing;

/// The calls of `sumi::clipboard::Clipboard` that a window needs. Each says whether it went out. The
/// tests have a desktop that takes its time.
pub(super) trait Desktop {
    /// `key` is that of a copy, a cut or a paste.
    fn request(&mut self, key: u16, proof: &Gesture, of: &Responder) -> bool;
    fn begin_drag(&mut self, proof: &Gesture, what: &DragText) -> bool;
    fn drag_motion(&mut self) -> bool;
    fn drag_release(&mut self) -> bool;
    /// Nobody wants what was asked for any more. Its answer still comes.
    fn invalidate(&mut self);
    /// What came. It changes nothing yet.
    fn message(&mut self) -> sumi::clipboard::Result<Message>;
    /// Acts on a message that is about the clipboard.
    fn receive(
        &mut self,
        message: Message,
        focus: Option<u64>,
        insert: impl FnOnce(Content<'_>) -> bool,
        drop_text: impl FnOnce(&str, bool) -> bool,
    ) -> sumi::clipboard::Result<Event>;
}

pub(super) const COPY: u16 = 6;
pub(super) const CUT: u16 = 27;
pub(super) const PASTE: u16 = 25;
pub(super) const OPEN: u16 = 18;
pub(super) const SAVE: u16 = 22;

/// Whether the desktop's clipboard is asked for something.
fn asks(key: u16) -> bool {
    matches!(key, COPY | CUT | PASTE)
}
/// The keys of a copy or a cut.
pub(super) fn copies(e: &LocalInput) -> bool {
    e.kind == KEY && matches!(e.code, COPY | CUT) && e.mods == keys::SUPER
}

/// What the window gets, one after the other.
pub(super) enum Turn {
    Batch(OrderedInput, seen::Look, Option<drag::Source>),
    /// The proof of the last press of the batch before it.
    Proof(Gesture),
    /// The person closes the window. What was typed and pasted before that belongs in it, so that
    /// the app can ask whether to save it.
    Close,
    /// Only for the picture: a copy or a paste was lost, and nothing else is there to do.
    Lost,
}
impl Held for Turn {
    fn size(&self) -> (usize, usize) {
        match self {
            Self::Batch(b, ..) => count(&b.events),
            _ => (0, 1),
        }
    }
    fn is_proof(&self) -> bool {
        matches!(self, Self::Proof(_))
    }
}
/// What is left to do after a turn, as it has nothing to do with the clipboard.
#[derive(Debug, PartialEq)]
pub(super) enum Left {
    Nothing,
    /// The proof was for a drag, and is used up.
    Dragged,
    /// The proof was that of a press that did nothing, or that could not wait for its turn. It is for
    /// nothing else either.
    Blind,
    /// Super+O or Super+S.
    Key(u16, Gesture),
    Close,
}

pub(super) struct Clipboard<D> {
    /// Without one there is nothing to wait for.
    pub desktop: Option<D>,
    input: Hold<Turn>,
    focus: Option<u64>,
    /// Of the last press, until its proof comes.
    key: Option<u16>,
    /// Such a proof is of no use any more from then on.
    key_ends: u64,
    /// The proof of the last press is of no use, see [`Left::Blind`].
    blind: bool,
    /// The key of a request to which the desktop owes an answer, also if nobody wants that any more.
    asked: Option<u16>,
    responder: Option<Responder>,
    /// The wait is for the text of a paste. If it ends before that, the paste is lost, although the text
    /// can still come.
    pastes: bool,
    /// Pressed while an answer that nobody wants any more was still due.
    queued: Option<(u16, Gesture, Responder)>,
    drag: Option<drag::Source>,
    held: bool,
    /// The pointer moved, and the desktop has not been told.
    moved: bool,
    preview: Option<drag::Target>,
    /// Of each batch, whether it came behind a lost paste.
    #[cfg(test)]
    behind: Vec<bool>,
}
impl<D: Desktop> Clipboard<D> {
    pub fn new(desktop: Option<D>) -> Self {
        Self {
            desktop,
            input: Hold::default(),
            focus: None,
            key: None,
            key_ends: 0,
            blind: false,
            asked: None,
            responder: None,
            pastes: false,
            queued: None,
            drag: None,
            held: false,
            moved: false,
            preview: None,
            #[cfg(test)]
            behind: Vec::new(),
        }
    }
    /// A batch that came just now. The person clicked at what the window shows now, also if the
    /// batch has to wait and the window changes meanwhile.
    pub fn batch(&mut self, b: OrderedInput, scene: &Scene) {
        let mut look = scene.look_at(&b.events);
        look.last = self.holds().then_some(scene.next);
        look.pastes = true;
        let pressed = exchange_press(&b.events).is_some() && scene.popup.is_none();
        let drag = (pressed && self.desktop.is_some())
            .then(|| drag::Source::pressed(scene, &b.events))
            .flatten();
        self.push(Turn::Batch(b, look, drag))
    }
    /// Something waits, or would if it came now.
    pub fn holds(&self) -> bool {
        self.input.waits() || !self.input.is_empty()
    }
    pub fn push(&mut self, turn: Turn) {
        self.input.push(turn)
    }
    /// What the window gets next, unless it waits. Make a picture before the next call.
    pub fn next(&mut self, scene: &mut Scene, now: u64) -> Option<Turn> {
        let turn = self.input.take(now);
        let unproved = self.key.take_if(|key| asks(*key) && now >= self.key_ends);
        let over = !self.input.waits() && std::mem::take(&mut self.pastes);
        if over {
            // The answer before it can still come, but this one is not asked for then.
            self.queued = None
        }
        match unproved {
            None if !over => return turn,
            Some(COPY | CUT) => scene.copy_lost(now),
            _ => scene.paste_lost(),
        }
        turn.or(Some(Turn::Lost))
    }
    /// Call `next` then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        let proof = if self.key.is_some_and(asks) {
            self.key_ends
        } else {
            u64::MAX
        };
        self.input.deadline().min(proof)
    }
    /// Nothing that was asked for is wanted any more.
    pub fn cancel(&mut self, scene: &mut Scene, now: u64) {
        match self.give_up() {
            Some(PASTE) => scene.paste_lost(),
            Some(COPY | CUT) => scene.copy_lost(now),
            _ => (),
        }
    }
    /// Returns the key of a request that has not gone out and does not go any more. One that has been
    /// asked for is lost with its answer, or a paste with the end of the wait.
    pub fn give_up(&mut self) -> Option<u16> {
        if let Some(desktop) = &mut self.desktop {
            desktop.invalidate()
        }
        let queued = self.queued.take().map(|(key, ..)| key);
        let given_up = self.key.take().or(queued.filter(|key| *key != PASTE));
        self.drag = None;
        self.held = false;
        self.moved = false;
        self.preview = None;
        self.responder = None;
        given_up
    }
    /// The desktop has no clipboard for this window any more.
    pub fn lost(&mut self, scene: &mut Scene, now: u64) {
        self.desktop = None;
        self.cancel(scene, now);
        if matches!(self.asked.take(), Some(COPY | CUT)) {
            scene.copy_lost(now)
        }
        self.input.go_on();
    }
    /// The window's focus changes, or another document comes. What waited was typed before that, so
    /// it goes on at once, without a text and without further requests.
    pub fn leave(&mut self, scene: &mut Scene, app: &mut Dispatcher<()>, now: u64) -> Result<()> {
        if self.flush(scene, app.prepared(), now)? {
            app.close()
        }
        Ok(())
    }
    /// Another document comes, from the picker or the desktop. What waited was typed for the one that
    /// is there, and it can still open a dialog. So it goes on first, also if the new one is refused.
    /// Only then `read` reads the file and hands it to the app.
    ///
    /// Returns whether the app has the file. `None`: it takes no files, or the session ends.
    pub fn document(
        &mut self,
        scene: &mut Scene,
        app: &mut Dispatcher<()>,
        now: u64,
        read: Option<impl FnOnce() -> Option<()>>,
    ) -> Result<Option<bool>> {
        self.leave(scene, app, now)?;
        let Some(read) = read.filter(|_| !app.prepared()) else {
            return Ok(None);
        };
        let taken = scene.hand_over(read);
        if taken {
            scene.change_document()
        }
        Ok(Some(taken))
    }
    /// The session asks whether it may end, or says that it does. Returns whether the message is
    /// valid.
    ///
    /// The app is asked about its window now. So a wish to close it that has waited is dropped: a
    /// second question would only stop the session from ending.
    pub fn session(
        &mut self,
        message: sumi_proto::app::termination::Message,
        scene: &mut Scene,
        app: &mut Dispatcher<()>,
        now: u64,
    ) -> Result<bool> {
        self.flush(scene, app.prepared(), now)?;
        Ok(app.session_message(message))
    }
    /// Returns whether the person has closed the window.
    fn flush(&mut self, scene: &mut Scene, prepared: bool, now: u64) -> Result<bool> {
        self.input.go_on();
        self.input.drop_proofs();
        let mut close = false;
        let mut pressed = false;
        while let Some(turn) = self.next(scene, now) {
            pressed |= matches!(&turn, Turn::Batch(b, ..) if b.events.iter().any(is_press));
            close |= self.turn(turn, scene, prepared, now)? == Left::Close
        }
        self.cancel(scene, now);
        // Its proof can still be on its way.
        self.blind |= pressed;
        Ok(close)
    }
    pub fn focus(&mut self, epoch: Option<u64>, scene: &mut Scene, now: u64) {
        self.cancel(scene, now);
        self.focus = epoch
    }
    /// Give the window what is next.
    pub fn turn(
        &mut self,
        turn: Turn,
        scene: &mut Scene,
        prepared: bool,
        now: u64,
    ) -> Result<Left> {
        match turn {
            Turn::Close => {
                self.cancel(scene, now);
                return Ok(Left::Close);
            }
            // The session ends, and the window stays as it is.
            _ if prepared => {
                self.cancel(scene, now);
                if let Turn::Batch(b, ..) = &turn {
                    self.blind |= b.events.iter().any(is_press);
                    scene.not_taken(&b.events)
                }
            }
            Turn::Batch(b, look, drag) => {
                let (press, last) = (exchange_press(&b.events), look.last);
                if press.is_some() {
                    self.cancel(scene, now);
                    if self.focus == Some(b.epoch) && scene.popup.is_none() {
                        self.drag = drag
                    }
                } else {
                    self.dragged(&b, scene, now)
                }
                #[cfg(test)]
                self.behind.push(scene.is_behind(&b.events[0]));
                let time = b.events.iter().rfind(|e| is_press(e)).map(|e| e.time_ns);
                let last_press = scene.dispatch_seen(b.events, b.edits, look)?;
                if last_press.asks
                    && let (Some(Some(key)), Some(time)) = (press, time)
                {
                    self.key = Some(key);
                    self.key_ends = time.saturating_add(LIMIT_NS);
                    if self.focus != Some(b.epoch) {
                        self.cancel(scene, now)
                    }
                }
                // A paste that waited is not for a field that nobody had seen, and so on.
                let unseen = press.is_some() && last.is_some_and(|last| scene.asks_since(last));
                if last_press.left_out || unseen {
                    self.cancel(scene, now)
                }
                // Its proof comes after this batch, maybe when the time to look is over.
                if time.is_some() {
                    self.blind = last_press.left_out
                }
            }
            Turn::Proof(_) if self.blind => return Ok(Left::Blind),
            Turn::Proof(g) if Some(g.epoch) == self.focus => return Ok(self.proof(g, scene, now)),
            Turn::Proof(_) | Turn::Lost => (),
        }
        // Motion that waited comes in one go. It has no place in it, so once is enough.
        if self.input.is_empty() {
            self.tell_motion(scene, now)
        }
        Ok(Left::Nothing)
    }
    fn dragged(&mut self, b: &OrderedInput, scene: &mut Scene, now: u64) {
        let Some(source) = &self.drag else { return };
        let mut events = b.events.iter();
        let released = events.any(|e| (e.kind, e.code, e.value) == (BUTTON, 1, 0));
        if self.focus != Some(b.epoch) || !source.active(scene) || released && !self.held {
            self.cancel(scene, now)
        } else if released {
            self.tell_motion(scene, now);
            self.held = false;
            if !self.desktop.as_mut().is_some_and(D::drag_release) {
                self.cancel(scene, now)
            }
        } else if self.held {
            self.moved |= b.events.iter().any(|e| e.kind == MOTION)
        }
    }
    fn tell_motion(&mut self, scene: &mut Scene, now: u64) {
        if std::mem::take(&mut self.moved) && !self.desktop.as_mut().is_some_and(D::drag_motion) {
            self.cancel(scene, now)
        }
    }
    fn proof(&mut self, g: Gesture, scene: &mut Scene, now: u64) -> Left {
        if let Some(source) = &self.drag {
            self.held = source.unchanged(scene)
                && self
                    .desktop
                    .as_mut()
                    .is_some_and(|desktop| desktop.begin_drag(&g, &source.snapshot));
            if !self.held {
                self.cancel(scene, now)
            }
            return Left::Dragged;
        }
        match self.key.take() {
            Some(key @ (OPEN | SAVE)) => return Left::Key(key, g),
            Some(key) => {
                let target = Responder::new(scene, key == PASTE, key == CUT);
                self.ask(key, g, target, scene, now)
            }
            None => (),
        }
        Left::Nothing
    }
    /// Without a `target` there is nothing to copy, or nobody who takes a text.
    fn ask(
        &mut self,
        key: u16,
        g: Gesture,
        target: Option<Responder>,
        scene: &mut Scene,
        now: u64,
    ) {
        let ends = g.expires;
        let desktop = self.desktop.as_mut().filter(|_| now < ends);
        let mut taken = false;
        if let (Some(desktop), Some(target)) = (desktop, target) {
            if self.asked.is_some() {
                self.queued = Some((key, g, target));
                taken = true
            } else if desktop.request(key, &g, &target) {
                self.asked = Some(key);
                self.responder = Some(target);
                taken = true
            }
        }
        self.pastes = taken && key == PASTE;
        if !taken {
            if key == PASTE {
                scene.paste_lost()
            } else {
                scene.copy_lost(now)
            }
            return;
        }
        // The proof ends as long after its press as a wait may last. So a request that was late at
        // its turn waits for less.
        self.input.wait(now.min(ends.saturating_sub(LIMIT_NS)))
    }
    /// The desktop has a message. Returns it if it is about the reading of windows, which comes the
    /// same way. What waits and what is dragged stay as they are then.
    pub fn receive(&mut self, scene: &mut Scene, prepared: bool, now: u64) -> Option<Message> {
        let message = match self.desktop.as_mut()?.message() {
            Ok(message) if about_windows(&message) => return Some(message),
            Ok(message) => message,
            Err(_) => {
                self.lost(scene, now);
                return None;
            }
        };
        // An app that is ready to end does not change any more.
        //
        // The text of a drag is only asked for at the drop. What is selected, or whether it is
        // secret, can change after the release without an event or a new window.
        let changed = |source: &drag::Source| !source.unchanged(scene);
        if prepared || self.drag.as_ref().is_some_and(changed) {
            self.cancel(scene, now)
        }
        let desktop = self.desktop.as_mut()?;
        let target = self.responder.as_ref();
        let preview = &mut self.preview;
        let result = {
            // One incoming message selects exactly one synchronous handler.
            let ui = std::cell::RefCell::new(&mut *scene);
            desktop.receive(
                message,
                self.focus,
                |content| target.is_some_and(|t| t.insert(&mut ui.borrow_mut(), content)),
                |text, moving| {
                    let preview = preview.take();
                    preview.is_some_and(|p| p.publish(&mut ui.borrow_mut(), text, moving))
                },
            )
        };
        match result {
            Ok(Event::Idle) => (),
            Ok(Event::Preview(on)) => {
                self.preview = if on {
                    drag::Target::preview(scene)
                } else {
                    None
                };
            }
            Ok(Event::Dropped(_)) => self.preview = None,
            Ok(Event::DragEnded) => {
                // A copy or refusal ends only its matching drag. It
                // never authorizes deleting the source selection.
                self.held = false;
                self.moved = false;
                self.drag = None;
            }
            Ok(Event::Moved) => {
                if let Some(source) = self.drag.take()
                    && !self.held
                {
                    source.moved(scene);
                }
            }
            Ok(event @ (Event::Copied | Event::Cut | Event::Inserted | Event::Cancelled)) => {
                let asked = self.asked.take();
                let target = self.responder.take();
                match (event, asked) {
                    (Event::Inserted, _) => scene.not_nothing(Nothing::Pasted),
                    (Event::Copied | Event::Cut, _) => scene.not_nothing(Nothing::Copied),
                    (_, Some(COPY)) => scene.copy_lost(now),
                    // Without a target the text can be on the clipboard all the same.
                    (_, Some(CUT)) if target.is_some() => scene.copy_lost(now),
                    _ => (),
                }
                if let Some(t) = target
                    && event == Event::Cut
                {
                    t.cut(scene)
                }
                self.input.go_on();
                if let Some((key, g, target)) = self.queued.take() {
                    self.ask(key, g, Some(target), scene, now)
                } else if std::mem::take(&mut self.pastes) && event != Event::Inserted {
                    scene.paste_lost()
                }
            }
            Err(_) => self.lost(scene, now),
        }
        None
    }
}
#[cfg(test)]
mod tests;
