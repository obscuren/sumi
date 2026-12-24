//! What a drag of the selection tells the desktop while the button is down.
use sumi_proto::window::{BUTTON, KEY, LocalInput, MOTION};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tell {
    Motion,
    Release,
    Cancel,
}
/// Motion has no place in it, so once is enough for all that is handled together.
/// Input that waited comes in one go, and the channel to the desktop is short.
#[derive(Default)]
pub struct Drag {
    held: bool,
    moved: bool,
}
impl Drag {
    pub fn start(&mut self) {
        self.held = true;
    }
    pub fn held(&self) -> bool {
        self.held
    }
    pub fn end(&mut self) {
        *self = Self::default();
    }
    pub fn input(&mut self, events: &[LocalInput]) -> impl Iterator<Item = Tell> + use<> {
        let any = |f: fn(&LocalInput) -> bool| self.held && events.iter().any(f);
        let mut tell = [None, None];
        if any(|e| matches!((e.kind, e.value), (KEY | BUTTON, 1))) {
            self.end();
            tell = [None, Some(Tell::Cancel)];
        } else if any(|e| (e.kind, e.code, e.value) == (BUTTON, 1, 0)) {
            tell = [self.settle(), Some(Tell::Release)];
            self.end();
        } else if any(|e| e.kind == MOTION) {
            self.moved = true;
        }
        tell.into_iter().flatten()
    }
    /// Call this when there is no more input to handle for now.
    pub fn settle(&mut self) -> Option<Tell> {
        std::mem::take(&mut self.moved).then_some(Tell::Motion)
    }
}
