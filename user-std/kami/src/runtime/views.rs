//! **Another window of the app opens only for a press of the person**, and one press opens at most
//! one. The desktop asks for the proof of a press, which it sends right after the batch that has the
//! press. So what a key does comes before its proof, and what a click does comes after it, as a
//! click does something at the release.
//!
//! A request that input makes waits for the proof of that input's press. Any other request is
//! dropped: a job that ends must not open a window with a press that was for something else.
//!
//! A press that did nothing behind a lost paste (`Scene::lost`) proves nothing here either. The desktop would
//! take its proof, and then something else could open a window with it.
use super::{
    clipboard::{Left, Turn},
    *,
};
use sumi_proto::window::Gesture;

#[derive(Default)]
pub(super) struct Views {
    /// The app sets this at any time. It counts only during a turn.
    request: WindowRequest,
    /// Input has asked for a window, in the batch with the last press or after it. Presses that come
    /// in one batch have one proof, so they count as one.
    asked: bool,
    /// The proof of the last press, if nothing has used it.
    proof: Option<Gesture>,
}
impl Views {
    pub fn new(request: WindowRequest) -> Self {
        Self {
            request,
            ..Self::default()
        }
    }
    /// `act` gives the window its turn.
    pub fn turn(
        &mut self,
        turn: Turn,
        prepared: bool,
        act: impl FnOnce(Turn) -> Result<Left>,
    ) -> Result<Left> {
        // Nobody did anything. What the last press can still do stays as it is, and a request from this
        // turn is dropped in the next one.
        if matches!(turn, Turn::Lost) {
            return act(turn);
        }
        let pressed = matches!(&turn, Turn::Batch(b, ..) if exchange_press(&b.events).is_some());
        match &turn {
            Turn::Proof(g) if !prepared => self.proof = Some(g.clone()),
            Turn::Batch(..) if !pressed => (),
            _ => self.forget(),
        }
        // Whatever asked before this turn was not this input.
        self.request.take();
        let left = act(turn)?;
        // Without a proof, or a press whose proof is still to come, there is nothing to wait for.
        if self.request.take() && (pressed || self.proof.is_some()) {
            self.asked = true
        }
        if matches!(left, Left::Dragged | Left::Blind) {
            self.forget()
        }
        Ok(left)
    }
    /// The last press can open no window any more.
    pub fn forget(&mut self) {
        self.asked = false;
        self.proof = None
    }
    /// The proof with which to open a window now. Until it is there, the request stays.
    pub fn take(&mut self, now: u64) -> Option<Gesture> {
        if !self.asked {
            return None;
        }
        let proof = self.proof.take()?;
        self.asked = false;
        // The desktop would refuse it.
        (now < proof.expires).then_some(proof)
    }
}
