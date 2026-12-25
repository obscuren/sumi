//! What a terminal asks of the desktop's clipboard, and the input that waits
//! for the answer. One request is under way at a time, so an answer is for the
//! last one, and what was typed after a paste comes after its text.
//!
//! A paste can end without its text, for many reasons. Then all keys from behind
//! it are left out. They were typed for a line that is not there, and a Return
//! would run what stands on the line without the text. To keep only the letters
//! would not be safe: in a pager or at a question a letter is a command too.
//! Only a copy goes on, as it types nothing.
//!
//! This lasts beyond the loss, as nobody has seen then that the text is missing.
//! A line that is being typed must not end in the middle either: its tail with a
//! Return would be a command of its own. So it ends only when no key has come for
//! `LOOK_NS`, or with a new paste. It has no longest time: the half line is still
//! there, and whatever is typed without a pause would be put behind it. A Ctrl+C
//! gets through soon all the same.
//!
//! When a bound of `Hold` is reached the request can still be answered: its text
//! is refused, and the next request waits for that answer before it is sent.
use crate::strip::Says;
use std::collections::VecDeque;
use sumi_proto::{
    screen::{
        MAX_INPUTS,
        mods::{CTRL, SUPER},
    },
    window::{
        BUTTON, Edit, Gesture, KEY, LocalInput, OrderedInput,
        admission::{Evidence, Purpose},
    },
};
use sumi_window::{
    hold::{Held, Hold, Input, LIMIT_NS, LOOK_NS, is_press},
    strip::{Nothing, Strip},
};

/// Super+Backspace takes the screen back from a program that has borrowed it.
pub fn takes_back(events: &[LocalInput]) -> bool {
    events
        .iter()
        .any(|e| (e.kind, e.code, e.mods, e.value) == (KEY, 0x2a, SUPER, 1))
}

fn is_copy(e: &LocalInput) -> bool {
    (e.kind, e.code, e.mods, e.value) == (KEY, 6, SUPER, 1)
}
fn is_paste(e: &LocalInput) -> bool {
    matches!(
        (e.kind, e.code, e.mods, e.value),
        (KEY, 0x19, SUPER, 1) | (BUTTON, 3, 0, 1)
    )
}
fn is_interrupt(e: &LocalInput) -> bool {
    (e.kind, e.code, e.mods) == (KEY, 6, CTRL)
}
/// Whether a copy among these has no proof, as that is for a press behind it.
pub fn loses_copy(events: &[LocalInput]) -> bool {
    let copy = events.iter().position(is_copy);
    copy.is_some_and(|i| events[i + 1..].iter().any(is_press))
}
/// Leaves some events out. A letter stays with its own key.
pub fn keep(
    events: &mut Vec<LocalInput>,
    edits: &mut Vec<Edit>,
    mut stays: impl FnMut(usize, &LocalInput) -> bool,
) {
    let mut left = 0;
    let places: Vec<_> = events
        .iter()
        .enumerate()
        .map(|(i, e)| {
            stays(i, e).then(|| {
                left += 1;
                left - 1
            })
        })
        .collect();
    edits.retain_mut(|edit| {
        let place = places.get(usize::from(edit.index)).copied().flatten();
        edit.index = place.unwrap_or_default();
        place.is_some()
    });
    let mut places = places.into_iter();
    events.retain(|_| places.next().flatten().is_some());
}
/// A press, or a repeat of a key that is held down. Not a modifier, nor the keys of
/// a paste that are still down: those type nothing.
fn types(e: &LocalInput) -> bool {
    is_press(e) || e.kind == KEY && e.code < 0xe0 && e.value == 2 && e.mods & SUPER == 0
}
/// `windowd` ends a batch at each copy and paste, but not beyond a few in one.
/// The proof is then for the last press only, so a paste before that has none.
/// This cuts there and gives what comes behind it.
fn cut(b: &mut OrderedInput) -> Option<OrderedInput> {
    let i = b.events.iter().position(is_paste)?;
    if !b.events[i + 1..].iter().any(types) {
        return None;
    }
    let mut rest = b.clone();
    keep(&mut rest.events, &mut rest.edits, |n, _| n > i);
    keep(&mut b.events, &mut b.edits, |n, _| n <= i);
    Some(rest)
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

/// What can wait, in its order.
enum Waits {
    Input(Input),
    /// Takes the place of a proof that will not come, as that is of another focus.
    NoMore,
    /// The terminal was ready to end here, so no proof comes either. Behind it is
    /// what was pressed when that was called off, and `Requests::not_taken` has what
    /// was pressed in between. A new focus does not change that, so it is no proof.
    NotTaken,
}
impl Held for Waits {
    fn size(&self) -> (usize, usize) {
        match self {
            Self::Input(input) => input.size(),
            Self::NoMore | Self::NotTaken => (0, 1),
        }
    }
    fn is_proof(&self) -> bool {
        matches!(self, Self::Input(Input::Gesture(_)) | Self::NoMore)
    }
}
/// What was pressed in the focus `epoch` while the terminal was ready to end.
#[derive(Default)]
struct NotTaken {
    epoch: u64,
    copy: bool,
    paste: bool,
    /// Something was typed behind that paste.
    typed: bool,
    keys: Vec<u16>,
}
/// How the terminal is when something comes from its window.
#[derive(Clone, Copy)]
pub struct Takes {
    /// The desktop can ask it to end, and it says so.
    pub ready: bool,
    /// It is ready to end, for instance before a log-out.
    pub prepared: bool,
    pub focus: Option<u64>,
    /// A program has borrowed the screen.
    pub lent: bool,
    /// A middle click pastes.
    pub primary: bool,
}

#[derive(Default)]
pub struct Requests {
    input: Hold<Waits>,
    /// The desktop has a request and owes the answer.
    asked: bool,
    /// It is a paste, and its text is still wanted.
    paste: bool,
    /// It is a copy.
    copy: bool,
    /// Pressed while the answer to an older request was still due, and until
    /// when the desktop believes that press.
    queued: Option<(Request, u64)>,
    /// The terminal has said that it is ready to end.
    frozen: bool,
    /// The text of a paste that came since then.
    text: Option<String>,
    /// What was pressed since then, or since shortly before.
    missed: NotTaken,
    /// The same, for each `Waits::NotTaken` that has not had its turn.
    not_taken: VecDeque<NotTaken>,
    /// The keys of a paste were handled, and its proof comes next.
    pressed: bool,
    /// The next proof goes on, as the press that it is for did.
    proof: bool,
    /// What `cut` has left of a batch. Nothing waits before it.
    rest: Option<OrderedInput>,
    /// When the last paste was lost. Keys have the time of their press, by the
    /// same clock, so this also finds those that were still on their way.
    lost: u64,
    /// A press before this is behind it too, and moves it on.
    blind: u64,
    /// The same for a Ctrl+C, which moves only the other one on. So whoever
    /// presses it again and again gets through.
    interrupt: u64,
    /// The keys whose press was left out. Their repeats are left out too, however
    /// late they come, until the key is pressed anew. A new focus has none of them.
    out: Vec<u16>,
    epoch: u64,
    news: bool,
    /// What the person is told of all this.
    pub strip: Strip,
    /// Something was left out behind the paste that this tells of.
    left_out: bool,
}
impl Requests {
    /// All input of the window comes in here. With text edits a batch is an event of
    /// another kind, so there is one place for both.
    pub fn window(&mut self, input: Input, takes: Takes) {
        let epoch = match &input {
            Input::Batch(b) => b.epoch,
            Input::Gesture(g) => g.epoch,
        };
        if !takes.ready || takes.focus != Some(epoch) {
            return;
        }
        match input {
            input if !takes.prepared => self.input.push(Waits::Input(input)),
            Input::Batch(b) if !takes.lent => self.not_taken(&b, takes.primary),
            _ => (),
        }
    }
    /// The next input that need not wait. A request ends this until its answer.
    pub fn next(&mut self, now: u64) -> Option<Input> {
        self.next_for(now, false)
    }
    fn next_for(&mut self, now: u64, lent: bool) -> Option<Input> {
        while !self.frozen {
            let input = self.rest.take().map(|b| Waits::Input(Input::Batch(b)));
            let input = input.or_else(|| self.input.take(now));
            if !self.input.waits() {
                self.abandon(now);
            }
            match input? {
                Waits::NoMore => self.unproved(now),
                Waits::NotTaken => {
                    self.unproved(now);
                    self.miss(now)
                }
                Waits::Input(Input::Gesture(g)) => {
                    self.pressed = false;
                    if self.proof {
                        return Some(Input::Gesture(g));
                    }
                }
                Waits::Input(Input::Batch(mut b)) => {
                    self.unproved(now);
                    if !lent {
                        self.rest = cut(&mut b);
                    }
                    self.leave_out(&mut b, lent);
                    if !b.events.is_empty() {
                        return Some(Input::Batch(b));
                    }
                }
            }
        }
        None
    }
    /// The keys that were left out are those of one focus.
    fn focus(&mut self, epoch: u64) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.out.clear()
        }
    }
    /// The terminal takes no input while it is ready to end. If that is called off, a
    /// paste among it is a lost one.
    fn not_taken(&mut self, b: &OrderedInput, primary: bool) {
        let missed = &mut self.missed;
        if missed.epoch != b.epoch {
            missed.epoch = b.epoch;
            missed.keys.clear()
        }
        for e in b.events.iter().filter(|e| is_press(e)) {
            if is_paste(e) {
                missed.paste |= e.kind == KEY || primary
            } else if is_copy(e) {
                missed.copy = true
            } else {
                missed.typed |= missed.paste && e.kind == KEY
            }
            if e.kind == KEY && !missed.keys.contains(&e.code) {
                missed.keys.push(e.code)
            }
        }
    }
    /// The end was called off, and what waited before it has gone on.
    fn miss(&mut self, now: u64) {
        let missed = self.not_taken.pop_front().unwrap_or_default();
        if missed.copy {
            self.nothing_copied(now)
        }
        if missed.paste {
            self.focus(missed.epoch);
            self.out.extend(missed.keys);
            self.lost(now);
            if missed.typed {
                self.tell_left_out()
            }
        }
    }
    /// Takes out what was typed behind a lost paste. A copy goes on: it types
    /// nothing, and the person sees what is selected. So does the mouse: the
    /// terminal tells no program of it, and a selection or a drag must learn of
    /// its release. If programs can ask for the mouse one day, a press is like a
    /// key here. A program that has borrowed the screen gets the mouse already,
    /// so there only the keys that end the loan go on.
    fn leave_out(&mut self, b: &mut OrderedInput, lent: bool) {
        self.focus(b.epoch);
        let mut typed = false;
        keep(&mut b.events, &mut b.edits, |_, e| {
            let repeat = e.kind == KEY && e.value == 2 && self.out.contains(&e.code);
            if e.kind == KEY && e.value == 1 {
                self.out.retain(|code| *code != e.code)
            }
            let until = if is_interrupt(e) {
                self.interrupt
            } else {
                self.blind
            };
            let harmless = if lent {
                takes_back(std::slice::from_ref(e))
            } else {
                e.kind != KEY || is_copy(e)
            };
            let on_its_way = e.time_ns <= self.lost;
            let blind = e.time_ns < until && types(e) && (lent || !is_paste(e));
            let stays = harmless || !on_its_way && !blind && !repeat;
            // The repeats of a key go on behind a paste that came, and nobody types blind there.
            let counts = !repeat || self.blind != 0;
            if !stays && types(e) && counts {
                typed |= e.kind == KEY && !is_paste(e);
                let until = e.time_ns.saturating_add(LOOK_NS);
                self.blind = self.blind.max(until);
                if !is_interrupt(e) {
                    self.interrupt = self.interrupt.max(until)
                }
                if e.kind == KEY && !self.out.contains(&e.code) {
                    self.out.push(e.code)
                }
            } else if is_interrupt(e) && is_press(e) {
                // The line is gone, and so is the reason to wait.
                self.blind = 0
            }
            if is_press(e) {
                // The mouse goes on, but its paste was pressed before the loss as well.
                self.proof = stays && (!on_its_way || is_copy(e))
            }
            stays
        });
        if typed {
            self.tell_left_out()
        }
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
                    Waits::Input(Input::Batch(b)) => {
                        !takes_back(&b.events) && events.len() + b.events.len() <= MAX_INPUTS
                    }
                    Waits::Input(Input::Gesture(_)) | Waits::NoMore => true,
                    Waits::NotTaken => false,
                })
            {
                if let Waits::Input(Input::Batch(mut more)) = more {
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
        let queued = self.queued.take().map(|(r, _)| r.is_paste());
        if queued == Some(false) {
            self.nothing_copied(now)
        }
        if std::mem::take(&mut self.paste) || queued == Some(true) {
            self.lost(now)
        }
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
            } else {
                self.nothing_copied(now)
            }
            return None;
        }
        // The proof ends as long after its press as a wait may last. So a request
        // that was late at its turn waits for less.
        self.input.wait(now.min(expires.saturating_sub(LIMIT_NS)));
        if r.is_paste() {
            // What comes behind it waits for its text, or is lost with it.
            self.blind = 0;
            self.interrupt = 0
        }
        if self.asked {
            self.queued = Some((r, expires));
            return None;
        }
        self.asked = true;
        self.paste = r.is_paste();
        self.copy = !r.is_paste();
        Some(r)
    }
    /// An answer came, whichever it is. Says whether a text is still wanted. Call
    /// `took` then.
    pub fn answered(&mut self) -> bool {
        self.asked = false;
        self.copy = false;
        self.input.go_on();
        std::mem::take(&mut self.paste)
    }
    /// The desktop has a copy.
    pub fn copied(&mut self) {
        self.answered();
        self.strip.went_through(Nothing::Copied)
    }
    /// The answer is no.
    pub fn refused(&mut self, now: u64) {
        let copy = self.copy;
        if self.answered() {
            self.lost(now)
        } else if copy {
            self.nothing_copied(now)
        }
    }
    /// The text of a paste came. Says whether the terminal took it.
    pub fn took(&mut self, taken: bool, now: u64) {
        if taken {
            self.strip.went_through(Nothing::Pasted)
        } else {
            self.lost(now)
        }
    }
    /// The keys of a copy were handled, and nothing comes of it.
    pub fn nothing_copied(&mut self, now: u64) {
        self.strip.say(Nothing::Copied, now < self.blind)
    }
    /// The words for the strip.
    pub fn says(&self) -> Option<Says> {
        Some(match self.strip.says()? {
            Nothing::Copied => Says::Copied,
            Nothing::Pasted if self.left_out => Says::LeftOut,
            Nothing::Pasted => Says::Pasted,
        })
    }
    /// Once for each time that the strip is there. It comes with that sentence then, or
    /// begins anew with it.
    fn tell_left_out(&mut self) {
        if !self.left_out && self.strip.says() == Some(Nothing::Pasted) {
            self.left_out = true;
            self.strip.say(Nothing::Pasted, true)
        }
    }
    /// When the strip goes away. Call `tick` then, also if nothing else happens.
    pub fn strip_ends(&self) -> u64 {
        self.strip.ends(self.blind)
    }
    pub fn tick(&mut self, now: u64) {
        self.strip.tick(now, self.blind)
    }
    /// A paste has ended without its text. What was typed until now is left out,
    /// and what is typed before anybody can have seen that.
    pub fn lost(&mut self, now: u64) {
        self.lost = now;
        self.blind = now.saturating_add(LOOK_NS);
        self.interrupt = self.blind;
        self.news = true;
        self.left_out &= self.strip.says() == Some(Nothing::Pasted);
        self.strip.say(Nothing::Pasted, true)
    }
    /// The keys of a paste or a middle click were handled. `windowd` sends the
    /// proof right behind them. If something else comes, it gave none.
    pub fn pressed(&mut self) {
        self.pressed = true;
    }
    /// That proof will not come any more. If it does, it is too late for it.
    fn unproved(&mut self, now: u64) {
        if std::mem::take(&mut self.pressed) {
            self.proof = false;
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
    pub fn freeze(&mut self, on: bool) -> bool {
        let new = std::mem::replace(&mut self.frozen, on) != on;
        if on && new {
            // What comes when this is called off belongs behind it, also if it comes
            // before this is called again.
            self.not_taken.push_back(NotTaken::default());
            self.input.push(Waits::NotTaken)
        }
        if !on
            && new
            && let Some(last) = self.not_taken.back_mut()
        {
            *last = std::mem::take(&mut self.missed)
        }
        new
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
        self.abandon(now);
        self.input.drop_proofs();
        self.input.push(Waits::NoMore);
    }
}
#[cfg(test)]
mod tests;
