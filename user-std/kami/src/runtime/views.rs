//! **Another window of the app opens only for a press of the person, and a button saves a file only for
//! one.** One press opens at most one window or saves at most one file, never both. The desktop asks for the proof of a press, which it sends right after the batch that has the
//! press. So what a key does comes before its proof, and what a click does comes after it, as a
//! click does something at the release.
//!
//! A request that input makes waits for the proof of that input's press. Any other request is
//! dropped: a job that ends must not open a window with a press that was for something else. It is the same
//! for a file, and there the app hears that nothing is saved (`exporting`).
//!
//! A press that did nothing behind a lost paste (`Scene::lost`) proves nothing here either. The desktop would
//! take its proof, and then something else could open a window with it.
use super::{
    clipboard::{Left, Turn},
    exporting::Save,
    *,
};
use sumi_proto::window::Gesture;
use sumi_window::hold::LIMIT_NS;

/// What input has asked for, in the batch with the last press or after it.
#[derive(Default)]
enum Asked {
    #[default]
    Nothing,
    Window,
    Save(Save),
}

pub(super) struct Views {
    /// The app sets this at any time. It counts only during a turn.
    request: WindowRequest,
    /// The app can offer a file at any time. It counts only during a turn too.
    saves: ExportRequest,
    /// Presses that come in one batch have one proof, so they count as one.
    asked: Asked,
    /// When the proof of the last press ends, also if it has not come yet.
    ends: u64,
    /// The proof of the last press, if nothing has used it.
    proof: Option<Gesture>,
}
impl Views {
    pub fn new(request: WindowRequest, saves: ExportRequest) -> Self {
        Self {
            request,
            saves,
            asked: Asked::Nothing,
            ends: 0,
            proof: None,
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
        let mut pressed = false;
        let mut waits = false;
        if let Turn::Batch(b, ..) = &turn {
            pressed = exchange_press(&b.events).is_some();
            // A key that repeats ends the press before it, and has no proof itself.
            if let Some(press) = b.events.iter().rfind(|e| is_press(e)) {
                waits = !prepared;
                self.ends = press.time_ns.saturating_add(LIMIT_NS)
            }
        }
        match &turn {
            Turn::Proof(g) if !prepared => self.proof = Some(g.clone()),
            Turn::Batch(..) if !pressed => (),
            _ => self.forget(),
        }
        // Whatever asked before this turn was not this input.
        self.request.take();
        // Without a proof, or a press whose proof is still to come, there is nothing to wait for.
        let may = matches!(self.asked, Asked::Nothing) && (waits || self.proof.is_some());
        self.saves.begin(may);
        let left = act(turn);
        let (window, save) = (self.request.take(), self.saves.end());
        let left = left?;
        if may && window {
            // The app hears of a file that is not saved, but not of a window that does not open.
            self.asked = Asked::Window
        } else if let Some(save) = save {
            self.asked = Asked::Save(save)
        }
        if matches!(left, Left::Dragged | Left::Blind) {
            self.forget()
        }
        Ok(left)
    }
    /// The last press can open no window and save nothing any more.
    pub fn forget(&mut self) {
        self.asked = Asked::Nothing;
        self.proof = None
    }
    /// The proof with which to open a window now. Until it is there, the request stays.
    pub fn take(&mut self, now: u64) -> Option<Gesture> {
        if !matches!(self.asked, Asked::Window) {
            return None;
        }
        Some(self.used(now)?.1)
    }
    /// The same for a file.
    pub fn save(&mut self, now: u64) -> Option<(Save, Gesture)> {
        if !matches!(self.asked, Asked::Save(_)) {
            return None;
        }
        match self.used(now)? {
            (Asked::Save(save), proof) => Some((save, proof)),
            _ => None,
        }
    }
    fn used(&mut self, now: u64) -> Option<(Asked, Gesture)> {
        if now >= self.ends {
            // The desktop would refuse it.
            self.forget();
            return None;
        }
        let proof = self.proof.take()?;
        Some((std::mem::take(&mut self.asked), proof))
    }
    /// Call [`save`](Self::save) then, also if nothing else happens: the app waits for an answer.
    pub fn deadline(&self) -> u64 {
        match self.asked {
            Asked::Save(_) => self.ends,
            _ => u64::MAX,
        }
    }
}
