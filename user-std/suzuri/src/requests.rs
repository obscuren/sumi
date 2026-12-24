//! What a terminal asks of the desktop's clipboard, and the input that waits
//! for the answer. One request is under way at a time, so an answer is for the
//! last one, and what was typed after a paste comes after its text.
//!
//! A paste can end without its text, for many reasons. Then all keys from behind
//! it are left out. They were typed for a line that is not there, and a Return
//! would run what stands on the line without the text. To keep only the letters
//! would not be safe: in a pager or at a question a letter is a command too.
//!
//! When a bound of `Hold` is reached the request can still be answered: its text
//! is refused, and the next request waits for that answer before it is sent.
use sumi_proto::{
    screen::{MAX_INPUTS, mods::SUPER},
    window::{
        Gesture, KEY, LocalInput, OrderedInput,
        admission::{Evidence, Purpose},
    },
};
use sumi_window::hold::{Hold, Input, LIMIT_NS};

/// Super+Backspace takes the screen back from a program that has borrowed it.
pub fn takes_back(events: &[LocalInput]) -> bool {
    events
        .iter()
        .any(|e| (e.kind, e.code, e.mods, e.value) == (KEY, 0x2a, SUPER, 1))
}

pub struct Request {
    pub evidence: Evidence,
    /// Of a copy: what was selected when its keys were handled. The terminal can
    /// show something else by the time the request goes.
    pub text: Option<String>,
}
impl Request {
    fn is_paste(&self) -> bool {
        matches!(self.evidence.purpose, Purpose::Paste | Purpose::Primary)
    }
}

#[derive(Default)]
pub struct Requests {
    input: Hold,
    /// The desktop has a request and owes the answer.
    asked: bool,
    /// It is a paste, and its text is still wanted.
    paste: bool,
    /// Pressed while the answer to an older request was still due, and until
    /// when the desktop believes that press.
    queued: Option<(Request, u64)>,
    /// The terminal has said that it is ready to end.
    frozen: bool,
    /// The text of a paste that came since then.
    text: Option<String>,
    /// The keys of a paste were handled, and its proof comes next.
    pressed: bool,
    /// When the last paste was lost. Keys have the time of their press, by the
    /// same clock, so this also finds those that were still on their way.
    lost: u64,
    news: bool,
}
impl Requests {
    pub fn push(&mut self, input: Input) {
        self.input.push(input);
    }
    /// The next input that need not wait. A request ends this until its answer.
    pub fn next(&mut self, now: u64) -> Option<Input> {
        self.next_for(now, false)
    }
    fn next_for(&mut self, now: u64, lent: bool) -> Option<Input> {
        while !self.frozen {
            let input = self.input.take(now);
            if !self.input.waits() {
                self.abandon(now);
            }
            match input? {
                Input::Gesture(g) => {
                    self.pressed = false;
                    // All proofs are good for as long after their press.
                    if g.expires.saturating_sub(LIMIT_NS) > self.lost {
                        return Some(Input::Gesture(g));
                    }
                }
                Input::Batch(mut b) => {
                    self.unproved(now);
                    self.leave_out(&mut b, lent);
                    if !b.events.is_empty() {
                        return Some(Input::Batch(b));
                    }
                }
            }
        }
        None
    }
    /// Takes out what was typed behind a lost paste. The mouse goes on: the
    /// terminal tells no program of it, and a selection or a drag must learn of
    /// its release. If programs can ask for the mouse one day, a press is like a
    /// key here. A program that has borrowed the screen gets the mouse already,
    /// so there nothing goes on.
    fn leave_out(&self, b: &mut OrderedInput, lent: bool) {
        let stays = |e: &LocalInput| e.time_ns > self.lost || !(lent || e.kind == KEY);
        let mut left = 0;
        let places: Vec<_> = b
            .events
            .iter()
            .map(|e| {
                stays(e).then(|| {
                    left += 1;
                    left - 1
                })
            })
            .collect();
        b.edits.retain_mut(|edit| {
            let place = places.get(usize::from(edit.index)).copied().flatten();
            edit.index = place.unwrap_or_default();
            place.is_some()
        });
        b.events.retain(stays);
    }
    /// The next input for a program that has borrowed the screen. Its channel is
    /// short and a wait can have collected a lot, so batches go together as far
    /// as they fit. Proofs are of no use to it.
    pub fn next_lent(&mut self, now: u64) -> Option<Input> {
        let mut input = self.next_for(now, true)?;
        if let Input::Batch(b) = &mut input {
            let events = &mut b.events;
            while !takes_back(events)
                && let Some(more) = self.input.take_if(now, |i| match i {
                    Input::Batch(b) => {
                        !takes_back(&b.events) && events.len() + b.events.len() <= MAX_INPUTS
                    }
                    Input::Gesture(_) => true,
                })
            {
                if let Input::Batch(mut more) = more {
                    self.leave_out(&mut more, true);
                    events.extend(more.events);
                }
            }
        }
        Some(input)
    }
    /// Call `next` then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        if self.frozen {
            return u64::MAX;
        }
        self.input.deadline()
    }
    fn abandon(&mut self, now: u64) {
        if self.paste || self.queued.as_ref().is_some_and(|(r, _)| r.is_paste()) {
            self.lost(now)
        }
        self.paste = false;
        self.queued = None;
        self.input.go_on();
    }
    /// The person pressed the keys of a request. What to send, if it can go now.
    pub fn ask(
        &mut self,
        purpose: Purpose,
        g: Gesture,
        text: Option<String>,
        now: u64,
    ) -> Option<Request> {
        let evidence = Evidence {
            purpose,
            epoch: g.epoch,
            serial: g.serial,
        };
        self.send(Request { evidence, text }, g.expires, now)
    }
    fn send(&mut self, r: Request, expires: u64, now: u64) -> Option<Request> {
        if now >= expires {
            if r.is_paste() {
                self.lost(now)
            }
            return None;
        }
        // The proof ends as long after its press as a wait may last. So a request
        // that was late at its turn waits for less.
        self.input.wait(now.min(expires.saturating_sub(LIMIT_NS)));
        if self.asked {
            self.queued = Some((r, expires));
            return None;
        }
        self.asked = true;
        self.paste = r.is_paste();
        Some(r)
    }
    /// An answer came, whichever it is. Says whether a text is still wanted. Call
    /// `lost` if there is none then.
    pub fn answered(&mut self) -> bool {
        self.asked = false;
        self.input.go_on();
        std::mem::take(&mut self.paste)
    }
    /// A paste has ended without its text. What was typed until now is left out.
    pub fn lost(&mut self, now: u64) {
        self.lost = now;
        self.news = true;
    }
    /// The keys of a paste or a middle click were handled. `windowd` sends the
    /// proof right behind them. If something else comes, it gave none.
    pub fn pressed(&mut self) {
        self.pressed = true;
    }
    /// That proof will not come any more.
    fn unproved(&mut self, now: u64) {
        if std::mem::take(&mut self.pressed) {
            self.lost(now)
        }
    }
    /// Whether a paste was lost since the last call.
    pub fn news(&mut self) -> bool {
        std::mem::take(&mut self.news)
    }
    /// Whether the terminal is ready to end, for instance before a log-out. It
    /// must not change then, so nothing goes on. All waits as it is until this
    /// is called off. Says whether that is new.
    pub fn freeze(&mut self, on: bool, now: u64) -> bool {
        // The terminal takes no more proofs then.
        if on {
            self.unproved(now)
        }
        std::mem::replace(&mut self.frozen, on) != on
    }
    pub fn frozen(&self) -> bool {
        self.frozen
    }
    /// The text of a paste that came in the meantime.
    pub fn keep(&mut self, text: String) {
        self.text = Some(text);
    }
    /// That text, when it can go on. Call this before `next`.
    pub fn kept(&mut self) -> Option<String> {
        self.text.take_if(|_| !self.frozen)
    }
    /// The request that had to wait for this answer. Call it before `next`:
    /// what was typed after the request waits for that one's answer too.
    pub fn again(&mut self, now: u64) -> Option<Request> {
        if self.asked {
            return None;
        }
        let (r, expires) = self.queued.take()?;
        self.send(r, expires, now)
    }
    /// The window's focus changes. What waited was typed in the old one, so
    /// nothing waits any more and nothing more is asked. Take what is left of it
    /// before the new focus counts.
    pub fn leave(&mut self, now: u64) {
        self.unproved(now);
        self.abandon(now);
        self.input.drop_proofs();
    }
}
#[cfg(test)]
mod tests;
