//! Per-surface keyboard context. The seat establishes physical origin.
//! No application endpoint can write an input event into this path.
use std::collections::VecDeque;
use sumi_input::layout::{Layout, Mods};
use sumi_proto::{BAD_MESSAGE, NO_SPACE, Status, UNAVAILABLE, window::*};

/// How many earlier clipboard presses keep their proof.
const EARLIER: usize = 7;
/// How long a press has a proof.
const LIMIT_NS: u64 = 2_000_000_000;

/// What only this press can prove, if anything.
fn purpose(e: &LocalInput) -> Option<admission::Purpose> {
    use admission::Purpose;
    use sumi_proto::screen::mods::SUPER;
    if e.value != 1 {
        return None;
    }
    match (e.kind, e.code, e.mods) {
        (KEY, 6, SUPER) => Some(Purpose::Copy),
        (KEY, 0x1b, SUPER) => Some(Purpose::Cut),
        (KEY, 0x19, SUPER) => Some(Purpose::Paste),
        (KEY, 0x12, SUPER) => Some(Purpose::Open),
        (KEY, 0x16, SUPER) => Some(Purpose::SaveAs),
        (BUTTON, 1, 0) => Some(Purpose::Drag),
        (BUTTON, 3, 0) => Some(Purpose::Primary),
        _ => None,
    }
}
/// The broker asks about these a moment after the press, when the person may
/// have pressed something else already.
fn clipboard(p: admission::Purpose) -> bool {
    use admission::Purpose::*;
    matches!(p, Copy | Cut | Paste | Primary)
}
/// Cut a batch after each clipboard press. The proof follows its batch, so
/// each of these presses gets its own, and the program hears of what came
/// after the press only after the proof.
pub fn parts(mut events: Vec<LocalInput>) -> Vec<Vec<LocalInput>> {
    let mut parts = Vec::new();
    // More than have a proof at a time need no part of their own.
    while parts.len() <= EARLIER
        && let Some(i) = events
            .iter()
            .position(|e| purpose(e).is_some_and(clipboard))
        && i + 1 < events.len()
    {
        let rest = events.split_off(i + 1);
        parts.push(std::mem::replace(&mut events, rest));
    }
    parts.push(events);
    parts
}
/// Whether a window may ask for text, for the pointer or to activate another one. `front` is that it
/// has the input. The first key after that has its text only if the window could ask before. It gets
/// nothing by asking, as `Keyboard::edits` is for the window with the input.
pub fn may_ask(ordinal: u32, front: bool) -> bool {
    front || ordinal == SetTextInput::OP
}
/// Whether a line has a hole if a client gets none of these.
pub fn types(events: &[LocalInput]) -> bool {
    let types = |e: &LocalInput| crate::pause::types(e.kind, e.code, e.value);
    events.iter().any(types)
}
/// A line for the log about a clipboard proof that the desktop has asked about. It
/// names no program and no text. `appd` has no log in a login session, so only
/// this tells why nothing was copied or pasted. `appd` waits for an answer as
/// long as a proof can last, so it has heard each one that allows something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Note {
    purpose: admission::Purpose,
    /// Milliseconds since the press, if it still had its proof.
    after: Option<u64>,
    allowed: bool,
}
impl std::fmt::Display for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use admission::Purpose::*;
        let what = match self.purpose {
            Copy => "copy",
            Cut => "cut",
            Primary => "middle click",
            _ => "paste",
        };
        let how = if self.allowed { "allowed" } else { "refused" };
        match self.after {
            Some(ms) => write!(f, "clipboard: {what} {how} {ms} ms after its press"),
            None => write!(
                f,
                "clipboard: {what} {how}, its press does not count any more"
            ),
        }
    }
}
#[derive(Default)]
pub struct Keyboard {
    pub text: bool,
    accent: Option<char>,
    next: u64,
    ticket: Option<Gesture>,
    usage: Option<admission::Purpose>,
    chooser: bool,
    /// Clipboard presses before the last press, oldest first. Each is still
    /// good for its own purpose, once, until its time is up.
    earlier: VecDeque<(admission::Purpose, Gesture)>,
    /// The last press that has a line in the log.
    noted: u64,
}
impl Keyboard {
    pub fn reset(&mut self) {
        self.accent = None;
        self.ticket = None;
        self.earlier.clear();
    }
    pub fn set_text(&mut self, enabled: bool) -> bool {
        self.text = enabled;
        !enabled && self.accent.take().is_some()
    }
    fn key(&mut self, e: &LocalInput) -> Option<(u8, String)> {
        use sumi_proto::screen::mods;
        // A text-mode change cannot arrive between events of one batch.
        if e.ends_composition() {
            self.accent = None;
            return None;
        }
        if e.kind != KEY || !matches!(e.value, 1 | 2) {
            return None;
        }
        if e.value == 1 && e.mods == mods::ALT && matches!(e.code, 0x34 | 0x35) {
            let accent = if e.code == 0x34 { '´' } else { '`' };
            self.accent = Some(accent);
            return Some((PREEDIT, accent.to_string()));
        }
        if matches!(e.code, 0x29 | 0x2a) && self.accent.take().is_some() {
            return Some((CANCEL_TEXT, String::new()));
        }
        if e.mods & !mods::SHIFT != 0 {
            return None;
        }
        let ch = Layout::by_name("us")?
            .char_for(e.code, Mods(e.mods as u8))
            .filter(|c| !c.is_control())?;
        let Some(accent) = self.accent.take() else {
            return Some((COMMIT_TEXT, ch.to_string()));
        };
        Some((COMMIT_TEXT, accented(accent, ch)))
    }
    pub fn edits(&mut self, events: &[LocalInput]) -> Vec<Edit> {
        if !self.text {
            return Vec::new();
        }
        events
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                self.key(e).map(|(kind, text)| Edit {
                    index: i as u8,
                    kind,
                    text,
                })
            })
            .collect()
    }
    /// A serial is useful only on this precise stamped surface connection.
    /// The initiating endpoint consumes it for a single activation.
    pub fn issue(
        &mut self,
        epoch: u64,
        now: u64,
        events: &[LocalInput],
    ) -> Result<Option<Gesture>, Status> {
        let Some(e) = events
            .iter()
            .rev()
            .find(|e| e.value == 1 && (e.kind == BUTTON || (e.kind == KEY && e.code < 0xe0)))
        else {
            return Ok(None);
        };
        let expires = e.time_ns.checked_add(LIMIT_NS).ok_or(BAD_MESSAGE)?;
        if now >= expires || e.time_ns > now {
            return Ok(None);
        }
        self.next = self.next.checked_add(1).ok_or(NO_SPACE)?;
        let ticket = Gesture {
            epoch,
            serial: self.next,
            expires,
        };
        if let Some(last) = self.ticket.take()
            && let Some(purpose) = self.usage.filter(|p| clipboard(*p))
        {
            if self.earlier.len() == EARLIER {
                self.earlier.pop_front();
            }
            self.earlier.push_back((purpose, last));
        }
        self.chooser = matches!((e.kind, e.code, e.mods), (KEY, 0x28, 0) | (BUTTON, 1, 0));
        self.usage = purpose(e);
        self.ticket = Some(ticket.clone());
        Ok(Some(ticket))
    }
    /// When a clipboard press was, as long as its proof is kept. Ask this before
    /// `exchange`, which uses the proof up.
    pub fn pressed(&self, q: &admission::Evidence) -> Option<u64> {
        let last = self.usage.zip(self.ticket.as_ref());
        let earlier = self.earlier.iter().map(|(purpose, t)| (*purpose, t));
        let mut kept = earlier.chain(last);
        let (_, t) =
            kept.find(|(p, t)| (*p, t.epoch, t.serial) == (q.purpose, q.epoch, q.serial))?;
        Some(t.expires - LIMIT_NS)
    }
    /// What to log of an answer. A program can ask as often as it likes, so of a
    /// press only the first answer is told, and a permission, which can come after
    /// a refusal but only once. A press that never was gives nothing. One that was
    /// for something else, such as a letter, gives a refusal.
    pub fn note(
        &mut self,
        q: &admission::Evidence,
        pressed: Option<u64>,
        now: u64,
        allowed: bool,
    ) -> Option<Note> {
        let new = (self.noted + 1..=self.next).contains(&q.serial);
        if !clipboard(q.purpose) || !(new || allowed) {
            return None;
        }
        self.noted = self.noted.max(q.serial);
        Some(Note {
            purpose: q.purpose,
            after: pressed.map(|at| now.saturating_sub(at) / 1_000_000),
            allowed,
        })
    }
    /// A clipboard press outlives the next press here, and only here. The
    /// broker asks in the order of the presses, so the ones before it end.
    pub fn exchange(&mut self, q: admission::Evidence, now: u64) -> Result<(), Status> {
        let asked = |(purpose, t): &(admission::Purpose, Gesture)| {
            (*purpose, t.epoch, t.serial) == (q.purpose, q.epoch, q.serial) && now < t.expires
        };
        if let Some(i) = self.earlier.iter().position(asked) {
            self.earlier.drain(..=i);
            return Ok(());
        }
        if self.usage != Some(q.purpose)
            && !(self.chooser
                && matches!(
                    q.purpose,
                    admission::Purpose::Open | admission::Purpose::SaveAs
                ))
        {
            return Err(UNAVAILABLE);
        }
        self.consume(
            &Activate {
                epoch: q.epoch,
                serial: q.serial,
                target: 0,
            },
            now,
        )?;
        if clipboard(q.purpose) {
            self.earlier.clear();
        }
        Ok(())
    }
    pub fn consume(&mut self, q: &Activate, now: u64) -> Result<(), Status> {
        let t = self.ticket.as_ref().ok_or(UNAVAILABLE)?;
        if (q.epoch, q.serial) != (t.epoch, t.serial) || now >= t.expires {
            return Err(UNAVAILABLE);
        }
        self.ticket = None;
        Ok(())
    }
}
#[cfg(test)]
mod tests;
