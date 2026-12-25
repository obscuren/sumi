//! A drag of the selection: its text, and what the desktop is told while the
//! button is down.
use crate::requests::keep;
use sumi_exchange::wire::Message;
use sumi_proto::window::{BUTTON, Edit, KEY, LocalInput, MOTION, admission::Evidence};

/// Motion has no place in it, so once is enough for all that is handled together.
/// Input that waited comes in one go, and the channel to the desktop is short.
#[derive(Default)]
pub struct Drag {
    /// The serial of its press, and what was selected then. The desktop fetches
    /// the text only after the release.
    text: Option<(u64, String)>,
    held: bool,
    moved: bool,
}
impl Drag {
    /// Nothing waits for an answer to this. A refusal has the serial of the
    /// press, so it is never taken for the answer to a copy or a paste.
    pub fn start(&mut self, press: Evidence, text: String) -> Message {
        *self = Self {
            text: Some((press.serial, text)),
            held: true,
            moved: false,
        };
        Message::DragCopy(press)
    }
    pub fn held(&self) -> bool {
        self.held
    }
    /// What to tell the desktop, if it may still know of a drag.
    pub fn cancel(&mut self) -> Option<Message> {
        std::mem::take(self)
            .text
            .is_some()
            .then_some(Message::DragCancel)
    }
    /// The desktop has ended this one. It can be an older one.
    pub fn ended(&mut self, serial: u64) {
        if self.text.as_ref().is_some_and(|t| t.0 == serial) {
            *self = Self::default()
        }
    }
    /// The answer to a request for the text. It is given once.
    pub fn fetch(&mut self, serial: u64, id: u64) -> Message {
        match self.text.take_if(|t| !self.held && t.0 == serial) {
            Some((_, text)) => Message::Data(id, text),
            None => Message::Refused(id),
        }
    }
    /// The first key or button ends a drag. If that is Escape it was for the drag
    /// alone, and is taken out.
    pub fn input(
        &mut self,
        events: &mut Vec<LocalInput>,
        edits: &mut Vec<Edit>,
    ) -> impl Iterator<Item = Message> + use<> {
        let mut tell = [None, None];
        let mut escape = None;
        for (i, e) in events.iter().enumerate() {
            if !self.held {
                break;
            }
            match (e.kind, e.code, e.value) {
                (BUTTON, 1, 0) => {
                    tell = [self.settle(), Some(Message::DragRelease)];
                    self.held = false;
                }
                (KEY | BUTTON, code, 1) => {
                    tell = [None, self.cancel()];
                    escape = ((e.kind, code) == (KEY, 0x29)).then_some(i);
                }
                (MOTION, ..) => self.moved = true,
                _ => (),
            }
        }
        if let Some(escape) = escape {
            keep(events, edits, |i, _| i != escape)
        }
        tell.into_iter().flatten()
    }
    /// Call this when there is no more input to handle for now.
    pub fn settle(&mut self) -> Option<Message> {
        std::mem::take(&mut self.moved).then_some(Message::DragMotion)
    }
}
