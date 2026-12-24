//! What a terminal asks of the desktop's clipboard, and the input that waits
//! for the answer. One request is under way at a time, so an answer is for the
//! last one, and what was typed after a paste comes after its text.
//!
//! Two things break that rule, and both end without a text that nobody asked
//! for. The refusal of a drag looks like that of a request and ends its wait. And
//! when a bound of `Hold` is reached the input goes on, while the request can
//! still be answered: its text is refused, and the next request waits for that
//! answer before it is sent.
use sumi_proto::{
    screen::{MAX_INPUTS, mods::SUPER},
    window::{
        Gesture, KEY, LocalInput, OrderedInput,
        admission::{Evidence, Purpose},
    },
};
use sumi_window::hold::{Hold, Input};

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

#[derive(Default)]
pub struct Requests {
    input: Hold,
    /// The desktop has a request and owes the answer.
    asked: bool,
    /// The focus in which a paste was asked for, as long as its text is wanted.
    paste: Option<u64>,
    /// Pressed while the answer to an older request was still due, and until
    /// when the desktop believes that press.
    queued: Option<(Request, u64)>,
}
impl Requests {
    pub fn push(&mut self, input: Input) {
        self.input.push(input);
    }
    /// The next input that need not wait. A request ends this until its answer.
    pub fn next(&mut self, now: u64) -> Option<Input> {
        let input = self.input.take(now);
        if !self.input.waits() {
            self.abandon();
        }
        input
    }
    /// The next input for a program that has borrowed the screen. Its channel is
    /// short and a wait can have collected a lot, so batches go together as far
    /// as they fit. Proofs are of no use to it.
    pub fn next_lent(&mut self, now: u64) -> Option<Input> {
        let mut input = self.next(now)?;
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
                if let Input::Batch(OrderedInput { events: more, .. }) = more {
                    events.extend(more);
                }
            }
        }
        Some(input)
    }
    /// Call `next` then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        self.input.deadline()
    }
    fn abandon(&mut self) {
        self.paste = None;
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
            return None;
        }
        self.input.wait(now);
        if self.asked {
            self.queued = Some((r, expires));
            return None;
        }
        self.asked = true;
        self.paste = matches!(r.evidence.purpose, Purpose::Paste | Purpose::Primary)
            .then_some(r.evidence.epoch);
        Some(r)
    }
    /// An answer came, whichever it is. If it has a text, that is for this
    /// focus only. Without one nobody wants it any more.
    pub fn answered(&mut self) -> Option<u64> {
        self.asked = false;
        self.input.go_on();
        self.paste.take()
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
    /// The window's focus changes. What waited was typed in the old one, so it
    /// goes on at once, without a text and without further requests. Take it
    /// before the new focus counts.
    pub fn leave(&mut self) {
        self.abandon();
        self.input.drop_proofs();
    }
}
#[cfg(test)]
mod tests;
