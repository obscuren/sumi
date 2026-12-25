//! When the screen in front hears no key: a part of what was typed never arrived, or what was
//! in front went away by itself. The rest of a line, with Return, must not run there (D7v).
//! And when a box in front of it hears none: it came by itself, and the person cannot have
//! read it yet (D7x).
use super::*;
use crate::keys::is_modifier;
use crate::room::PAUSE_NS;

impl State {
    /// Whether what is typed now goes to the program in front, and to no box, sheet or form.
    pub(super) fn front_hears(&self) -> bool {
        !self.boxed(self.front)
            && !self.reviewing()
            && (self.front != DESKTOP || self.takes_input())
    }
    /// A key is pressed or repeats, for whatever it is. A press ends the wait of the screen in
    /// front if nothing is over it, if there was a pause before it, and if no other key is
    /// down whose press the screen was not told: it would not hear of the end of such a chord
    /// either. A key that hangs does not matter, but a modifier always does: with Ctrl down, a
    /// letter is a command. An `old` key goes nowhere, so for the screen in front it is itself a
    /// loss.
    pub(super) fn key_down(&mut self, e: &InputEvent, old: bool) {
        let hangs = |code| !is_modifier(code) && self.typing.hangs(code, e.time_ns);
        if !hangs(e.code) {
            // If its own release was lost, a press tells that it was up.
            let mut others = self.held.keys().filter(|code| **code != e.code);
            let ends = e.value == 1 && self.front_hears() && others.all(|&code| hangs(code));
            self.pauses.key(ends.then_some(self.front), e.time_ns);
        }
        if old && self.front_hears() {
            self.pauses.begin(self.front, e.time_ns);
        }
    }
    /// The key `code`, pressed just now, goes nowhere: nothing in front takes it. The person
    /// may have typed it for the screen in front, whose line now lacks it. The boxes over that
    /// screen can close, one after the other, so the wait is the screen's. A modifier alone
    /// types nothing.
    pub(super) fn missed(&mut self, code: u16) {
        if !is_modifier(code) {
            self.pauses.begin(self.front, self.last_ns);
        }
    }
    /// A key that was down before a box came repeats, and the box does not hear it either:
    /// it was erasing the line, say.
    pub(super) fn repeat_missed(&mut self, e: &InputEvent) {
        if self.unread && !self.front_hears() && !self.typing.hangs(e.code, e.time_ns) {
            self.missed(e.code);
        }
    }
    /// A key is about to be let go. If it counted as one that hangs, its last repeats began no
    /// new wait. But a person held it, so the wait begins now.
    pub(super) fn key_up(&mut self, e: &InputEvent) {
        if !is_modifier(e.code) && self.typing.hangs(e.code, e.time_ns) {
            self.pauses.renew(e.time_ns);
        }
    }
    /// Another screen comes to the front at `at`, or what was over the one in front goes. Only
    /// now can the person look at a line that lost a part.
    pub(super) fn uncovered(&mut self, at: u64) {
        self.pauses.renew(at.max(self.now_ns));
    }
    /// Since when what `dispd` itself shows in front can be seen: a form, a sheet or a box.
    fn seen_since(&self) -> Option<u64> {
        if self.front == DESKTOP && self.protected() {
            return self.form_since();
        }
        if let Some(review) = &self.consent {
            return review.since();
        }
        if !self.require_prompt_ack {
            // Nobody says when a box can be seen. Only tests do without.
            return Some(0);
        }
        let (id, at) = self.visible_prompt?;
        (self.prompt_id() == Some(id)).then_some(at)
    }
    /// Whether it was on the screen for long enough to be read.
    fn was_seen(&self, now: u64) -> bool {
        self.seen_since()
            .is_some_and(|at| now.saturating_sub(at) >= PAUSE_NS)
    }
    /// Whether a key pressed at `now` counts for the box in front. For one that came by
    /// itself, the first that does was pressed when the box had been there for a while, and
    /// after a pause (`quiet`). From then on all of them count.
    pub(super) fn box_hears(&mut self, now: u64, quiet: bool) -> bool {
        if self.unread && quiet && self.was_seen(now) {
            self.unread = false;
        }
        !self.unread
    }
    /// The same for a button that went down at `now`. A line that is typed has no clicks in
    /// it, so the keys do not matter.
    pub(super) fn box_feels(&self, now: u64) -> bool {
        !self.unread || self.was_seen(now)
    }
    /// The person has read what is in front, and the next key counts for it.
    #[cfg(test)]
    pub fn has_been_read(&mut self) {
        self.unread = false;
    }
    /// The form on F6 is a new one, and the person did not ask for it. If it is not in front,
    /// what they type is for something else.
    pub(super) fn form_came(&mut self) {
        if self.front == DESKTOP {
            self.unread = true;
        }
    }
    /// What was in front went away, and no key or click of the person did it. They may be in
    /// the middle of a word that was meant for it.
    pub(super) fn gone_by_itself(&mut self) {
        self.pauses.begin(self.front, self.now_ns.max(self.last_ns));
    }
    /// The events that waited for the program behind `conn` were thrown away: there were too
    /// many, or the person went to another screen. The log does not say how many: that could
    /// be the length of a password. The keys that are down stay known, so a chord of
    /// `dispd`'s own goes on, but the program hears no more of them.
    pub fn input_dropped(&mut self, conn: u64) {
        let Some(n) = self.screen_of(conn).or_else(|| self.borrowed_by(conn)) else {
            return;
        };
        self.pauses.begin(n, self.last_ns);
        self.release_keys(n, self.last_ns);
        self.out.push(Action::Log(format!("screen {n} input lost")));
    }
}
