//! Hit-test on the seat, never on a coordinate supplied by a client.
//! The broker can test one destination at a time. No public client sees
//! a foreign surface id or the pointer path across other applications.
use super::{Desk, Grab, Scene, state::Hit};
use sumi_proto::{
    Status, UNAVAILABLE,
    window::admission::{Evidence, Purpose},
};

#[derive(Clone, Copy)]
pub(super) struct Drag {
    source: u64,
    launch: u64,
    epoch: u64,
    serial: u64,
    until: u64,
    target: Option<u64>,
    claimed: bool,
    began: u64,
    released: Option<u64>,
    /// The last line for the log is written.
    told: bool,
}
/// For the log: how a drop went. `appd`, which carries the text, has no log
/// (invariant A4), and does not tell windowd when it gives up. So these lines say
/// only what windowd saw. A drop has at most three: `Released(true)`, `Asked` if
/// the question came in time, and one of the last four. No names of windows or
/// programs, no text. The numbers are milliseconds since the release.
///
/// No line proves that a text arrived or who was slow. `appd` waits only a short
/// time for each answer (`Clients::target`), and a question does not say when it
/// was sent. So if `Asked` has more milliseconds than that, or `Allowed` that many
/// more than `Asked`, `appd` may have given up before windowd answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// The button went up, and whether that was over a window that can take it.
    /// If not, there is no other line.
    Released(bool),
    /// The button went up after the drag had run out of time, wherever that was.
    /// Milliseconds since the drag began. There is no other line.
    Late(u64),
    /// The desktop asked for the window, and windowd agreed.
    Asked(u64),
    /// It asked again with the text at hand, and windowd agreed.
    Allowed(u64),
    /// It asked in time, but by then the window could not have the text.
    Refused(u64),
    /// The time for the drop was over. Nothing wakes windowd for that, so this is
    /// when it saw it: at the next question or at whatever happened next.
    Expired(u64),
    /// A key, a click, another drag, or a change of the windows or of the seat
    /// came while there was still time.
    Stopped(u64),
}
impl std::fmt::Display for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Released(true) => write!(f, "drop: released over a window"),
            Self::Released(false) => write!(f, "drop: released where no window takes it"),
            Self::Late(ms) => write!(f, "drop: released too late, {ms} ms after the drag began"),
            Self::Asked(ms) => write!(
                f,
                "drop: the desktop asked which window gets it, seen after {ms} ms"
            ),
            Self::Allowed(ms) => write!(f, "drop: windowd allowed the text after {ms} ms"),
            Self::Refused(ms) => write!(f, "drop: windowd refused the text after {ms} ms"),
            Self::Expired(ms) => write!(f, "drop: out of time, seen after {ms} ms"),
            Self::Stopped(ms) => write!(
                f,
                "drop: not allowed yet after {ms} ms, then a key, a click or a change of the windows"
            ),
        }
    }
}
fn hit(s: &Scene) -> Option<u64> {
    if s.menu.is_some() || super::pointer::Pointer::passive_at(s).is_some() {
        return None;
    }
    let l = s.layers.iter().rev().find(|l| {
        let g = l.image.geometry;
        g.takes_keys() && g.pick(s.x, s.y, false) != Hit::Desk
    })?;
    let id = l.image.surface;
    if l.image.geometry.pick(s.x, s.y, false) != Hit::Content
        || s.layers.iter().any(|other| {
            other
                .image
                .geometry
                .relative
                .is_some_and(|r| r.parent == id && r.modal)
        })
    {
        return None;
    }
    Some(id)
}
impl Drag {
    pub(super) fn release(&mut self, scene: &Scene, now: u64, notes: &mut Vec<Note>) -> bool {
        if self.target.is_some() {
            return false;
        }
        if now >= self.until {
            notes.push(Note::Late(millis(self.began, now)));
            return false;
        }
        self.released = Some(now);
        self.target = hit(scene).filter(|id| *id != self.source);
        self.until = self.until.min(now.saturating_add(2_000_000_000));
        notes.push(Note::Released(self.target.is_some()));
        self.target.is_some()
    }
    fn is(&self, q: Evidence) -> bool {
        (self.launch, self.serial) == (q.epoch, q.serial)
    }
    /// The last line of a drop. If its time was over, that is the cause,
    /// whatever comes now.
    fn end(&mut self, last: fn(u64) -> Note, now: u64, notes: &mut Vec<Note>) {
        if let Some(at) = self.released
            && !std::mem::replace(&mut self.told, true)
        {
            let over = now >= self.until;
            let last = if over { Note::Expired } else { last };
            notes.push(last(millis(at, now)));
        }
    }
    pub(super) fn owns(&self, id: u64) -> bool {
        self.source == id || self.target == Some(id)
    }
}
fn millis(from: u64, to: u64) -> u64 {
    to.saturating_sub(from) / 1_000_000
}
pub(super) fn stop(drag: &mut Option<Drag>, now: u64, notes: &mut Vec<Note>) {
    if let Some(mut d) = drag.take() {
        d.end(Note::Stopped, now, notes);
    }
}
impl Desk {
    /// What there is to say in the log since the last call.
    pub fn drag_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.drag_notes)
    }
    /// Call this at each wakeup, before what woke windowd is handled: a key long
    /// after a drop is not what ended it. Only the log depends on this time.
    pub fn drag_clock(&mut self, now: u64) {
        self.drag_now = now;
        if let Some(d) = &mut self.drag
            && now >= d.until
        {
            d.end(Note::Expired, now, &mut self.drag_notes);
        }
    }
    pub(super) fn stop_drag(&mut self) {
        stop(&mut self.drag, self.drag_now, &mut self.drag_notes);
    }
    /// For the log only. The broker asks each client in turn, so a refusal says
    /// something only for the window that the text was dropped on. The broker
    /// ends the drag then and does not ask again.
    pub fn drag_refused(&mut self, id: u64, q: Evidence, now: u64) {
        if let Some(d) = &mut self.drag
            && d.is(q)
            && d.target == Some(id)
            && matches!(q.purpose, Purpose::Drop | Purpose::Deliver)
        {
            d.end(Note::Refused, now, &mut self.drag_notes);
        }
    }
    pub fn drag_start(
        &mut self,
        id: u64,
        launch: u64,
        q: Evidence,
        now: u64,
    ) -> Result<(), Status> {
        // Keyboard::exchange already consumed the client's focus epoch.
        // Seat transitions have a separate, display-wide counter.
        let epoch = self.current.as_ref().ok_or(UNAVAILABLE)?.epoch;
        if q.purpose != Purpose::Drag
            || !self.accepts(epoch)
            || !self.focused(id)
            || !matches!(self.grab, Grab::Client(1))
            || self.pointer.mode != sumi_proto::window::FREE_POINTER
        {
            return Err(UNAVAILABLE);
        }
        self.stop_drag();
        self.drag = Some(Drag {
            source: id,
            launch,
            epoch,
            serial: q.serial,
            until: now.saturating_add(30_000_000_000),
            target: None,
            claimed: false,
            began: now,
            released: None,
            told: false,
        });
        Ok(())
    }
    /// For broker queries the epoch field carries the source launch.
    /// The seat epoch captured at drag start must still be current.
    pub fn drag_target(&mut self, id: u64, q: Evidence, now: u64) -> Result<(), Status> {
        let mut d = self.drag.ok_or(UNAVAILABLE)?;
        if !d.is(q)
            || now >= d.until
            || !self.accepts(d.epoch)
            || !self.focused(d.source)
            || d.source == id
            || !self.visible(id)
        {
            self.drag_refused(id, q, now);
            return Err(UNAVAILABLE);
        }
        let s = self.scene.as_ref().ok_or(UNAVAILABLE)?;
        match q.purpose {
            Purpose::Hover
                if d.target.is_none()
                    && matches!(self.grab, Grab::Client(1))
                    && hit(s) == Some(id) =>
            {
                Ok(())
            }
            Purpose::Drop if d.target == Some(id) && !d.claimed => {
                self.drag.as_mut().unwrap().claimed = true;
                if let Some(at) = d.released.filter(|_| !d.told) {
                    self.drag_notes.push(Note::Asked(millis(at, now)));
                }
                Ok(())
            }
            Purpose::Deliver if d.target == Some(id) && d.claimed => {
                self.drag = None;
                d.end(Note::Allowed, now, &mut self.drag_notes);
                Ok(())
            }
            _ => Err(UNAVAILABLE),
        }
    }
}
