//! The desktop's clipboard, and what a window gets while it has not answered yet. **What a person
//! types after Super+V comes after the text**, and the answer comes a moment later. So all input
//! and every proof goes through [`Hold`], in the order in which it came. One request is under way at
//! a time. After a copy, a cut or a paste the rest waits until the desktop has answered.
//!
//! While something waits, the window's text mode is on, whatever has the focus. A key that waits has to
//! bring its text, as the focus can be in a field at its turn.
//!
//! If the answer takes too long, the input goes on without it. The request then stands until the
//! next press, as nobody has typed anything after it yet. From that press on its text is refused.
use super::{drag, *};
use sumi::clipboard::{Content, Event, about_windows};
use sumi::lifecycle::Dispatcher;
use sumi_exchange::wire::Message;
use sumi_proto::window::{BUTTON, Gesture, MOTION, OrderedInput};
use sumi_window::hold::{Held, Hold, LIMIT_NS, count};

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

/// What the window gets, one after the other.
pub(super) enum Turn {
    Batch(OrderedInput, seen::Look, Option<drag::Source>),
    /// The proof of the last press of the batch before it.
    Proof(Gesture),
    /// The person closes the window. What was typed and pasted before that belongs in it, so that
    /// the app can ask whether to save it.
    Close,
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
    /// The desktop owes an answer, also if nobody wants it any more.
    asked: bool,
    responder: Option<Responder>,
    /// Pressed while an answer that nobody wants any more was still due.
    queued: Option<(u16, Gesture, Responder)>,
    drag: Option<drag::Source>,
    held: bool,
    /// The pointer moved, and the desktop has not been told.
    moved: bool,
    preview: Option<drag::Target>,
}
impl<D: Desktop> Clipboard<D> {
    pub fn new(desktop: Option<D>) -> Self {
        Self {
            desktop,
            input: Hold::default(),
            focus: None,
            key: None,
            asked: false,
            responder: None,
            queued: None,
            drag: None,
            held: false,
            moved: false,
            preview: None,
        }
    }
    /// A batch that came just now. The person clicked at what the window shows now, also if the
    /// batch has to wait and the window changes meanwhile.
    pub fn batch(&mut self, b: OrderedInput, scene: &Scene) {
        let mut look = scene.look_at(&b.events);
        look.last = self.holds().then_some(scene.next);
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
    /// What the window gets next, unless it waits.
    pub fn next(&mut self, now: u64) -> Option<Turn> {
        self.input.take(now)
    }
    /// Call `next` then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        self.input.deadline()
    }
    pub fn cancel(&mut self) {
        if let Some(desktop) = &mut self.desktop {
            desktop.invalidate()
        }
        self.key = None;
        self.queued = None;
        self.drag = None;
        self.held = false;
        self.moved = false;
        self.preview = None;
        self.responder = None;
    }
    /// The desktop has no clipboard for this window any more.
    pub fn lost(&mut self) {
        self.desktop = None;
        self.cancel();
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
        while let Some(turn) = self.input.take(now) {
            close |= self.turn(turn, scene, prepared, now)? == Left::Close
        }
        self.cancel();
        Ok(close)
    }
    pub fn focus(&mut self, epoch: Option<u64>) {
        self.cancel();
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
                self.cancel();
                return Ok(Left::Close);
            }
            // The session ends, and the window stays as it is.
            _ if prepared => self.cancel(),
            Turn::Batch(b, look, drag) => {
                let (press, last) = (exchange_press(&b.events), look.last);
                if let Some(key) = press {
                    self.cancel();
                    if self.focus == Some(b.epoch) && scene.popup.is_none() {
                        self.key = key;
                        self.drag = drag
                    }
                } else {
                    self.dragged(&b, scene)
                }
                scene.dispatch_seen(b.events, b.edits, look)?;
                // A paste that waited is not for a field that nobody had seen, and so on.
                if press.is_some() && last.is_some_and(|last| scene.asks_since(last)) {
                    self.cancel()
                }
            }
            Turn::Proof(g) if Some(g.epoch) == self.focus => return Ok(self.proof(g, scene, now)),
            Turn::Proof(_) => (),
        }
        // Motion that waited comes in one go. It has no place in it, so once is enough.
        if self.input.is_empty() {
            self.tell_motion()
        }
        Ok(Left::Nothing)
    }
    fn dragged(&mut self, b: &OrderedInput, scene: &Scene) {
        let Some(source) = &self.drag else { return };
        let mut events = b.events.iter();
        let released = events.any(|e| (e.kind, e.code, e.value) == (BUTTON, 1, 0));
        if self.focus != Some(b.epoch) || !source.active(scene) || released && !self.held {
            self.cancel()
        } else if released {
            self.tell_motion();
            self.held = false;
            if !self.desktop.as_mut().is_some_and(D::drag_release) {
                self.cancel()
            }
        } else if self.held {
            self.moved |= b.events.iter().any(|e| e.kind == MOTION)
        }
    }
    fn tell_motion(&mut self) {
        if std::mem::take(&mut self.moved) && !self.desktop.as_mut().is_some_and(D::drag_motion) {
            self.cancel()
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
                self.cancel()
            }
            return Left::Dragged;
        }
        match self.key.take() {
            Some(key @ (OPEN | SAVE)) => return Left::Key(key, g),
            Some(key) => {
                if let Some(target) = Responder::new(scene, key == PASTE, key == CUT) {
                    self.ask(key, g, target, now)
                }
            }
            None => (),
        }
        Left::Nothing
    }
    fn ask(&mut self, key: u16, g: Gesture, target: Responder, now: u64) {
        let ends = g.expires;
        let Some(desktop) = self.desktop.as_mut().filter(|_| now < ends) else {
            return;
        };
        if self.asked {
            self.queued = Some((key, g, target))
        } else if desktop.request(key, &g, &target) {
            self.asked = true;
            self.responder = Some(target)
        } else {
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
                self.lost();
                return None;
            }
        };
        // An app that is ready to end does not change any more.
        //
        // The text of a drag is only asked for at the drop. What is selected, or whether it is
        // secret, can change after the release without an event or a new window.
        let changed = |source: &drag::Source| !source.unchanged(scene);
        if prepared || self.drag.as_ref().is_some_and(changed) {
            self.cancel()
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
                self.asked = false;
                if let Some(t) = self.responder.take()
                    && event == Event::Cut
                {
                    t.cut(scene)
                }
                self.input.go_on();
                if let Some((key, g, target)) = self.queued.take() {
                    self.ask(key, g, target, now)
                }
            }
            Err(_) => self.lost(),
        }
        None
    }
}
#[cfg(test)]
mod tests;
