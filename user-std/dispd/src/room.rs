//! What waits for a program that is behind (invariant D7v), the screens that hear no key for
//! a while because a part of what was typed never arrived, and what was typed before a box.
use std::collections::{BTreeMap, VecDeque};

use sumi_proto::input::{self, InputEvent};
use sumi_proto::screen::{MAX_INPUTS, ScreenInput};

use crate::keys::is_modifier;

/// How many events wait for one program: 512 keys, about half a minute of fast typing. One
/// more event, and all of them are lost.
pub const ROOM: usize = 1024;
/// How long no key may be pressed before the next one counts again. Less, and it could be
/// the end of a line whose middle is missing.
pub const PAUSE_NS: u64 = 500_000_000;
/// How long a key is down before it is taken for one that hangs, whether it repeats or not.
/// Neither a box nor a screen may wait for such a key for ever.
const HANGS_NS: u64 = 10_000_000_000;

/// Input that has not been sent, oldest first.
#[derive(Clone, Debug, Default)]
pub struct Waiting(VecDeque<ScreenInput>);

impl Waiting {
    /// Adds `e`. False if there was no room for it. Then the caller has to throw all away.
    #[must_use]
    pub fn add(&mut self, e: ScreenInput) -> bool {
        if is_move(&e) {
            join(&mut self.0, e);
        } else {
            self.0.push_back(e);
        }
        self.0.len() <= ROOM
    }
    /// The oldest, as many as one message holds.
    pub fn take_part(&mut self) -> Vec<ScreenInput> {
        let part = self.0.len().min(MAX_INPUTS);
        self.0.drain(..part).collect()
    }
    /// Puts back what [`Waiting::take_part`] gave.
    pub fn put_back(&mut self, part: Vec<ScreenInput>) {
        for e in part.into_iter().rev() {
            self.0.push_front(e);
        }
    }
    /// Whether a key was pressed or repeated in it. A modifier alone types nothing, and most
    /// keys that switch the screen begin with one.
    pub fn typed(&self) -> bool {
        self.0
            .iter()
            .any(|e| e.kind == input::KEY && e.value != 0 && !is_modifier(e.code))
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &ScreenInput> {
        self.0.iter()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// The screens that hear no key until the person has paused, each with the time a key was
/// last pressed.
#[derive(Debug, Default)]
pub struct Pauses(BTreeMap<u8, u64>);

impl Pauses {
    /// Screen `n` hears no key from `at` on, until there was a pause. Whether it still
    /// heard them.
    pub fn begin(&mut self, n: u8, at: u64) -> bool {
        let last = self.0.insert(n, at);
        if let Some(last) = last {
            self.0.insert(n, last.max(at));
        }
        last.is_none()
    }
    pub fn holds(&self, n: u8) -> bool {
        self.0.contains_key(&n)
    }
    /// A key could have been pressed at `at`, or the person could look at a screen again.
    pub fn renew(&mut self, at: u64) {
        for last in self.0.values_mut() {
            *last = at.max(*last);
        }
    }
    /// A key was pressed or repeated at `at`. It may be the first one after a pause on
    /// screen `seen`, which the person can look at. The pauses of all others go on.
    pub fn key(&mut self, seen: Option<u8>, at: u64) {
        if let Some(n) = seen
            && let Some(&last) = self.0.get(&n)
            && at.saturating_sub(last) >= PAUSE_NS
        {
            self.0.remove(&n);
        }
        self.renew(at);
    }
    pub fn forget(&mut self, n: u8) {
        self.0.remove(&n);
    }
}

/// What the keyboard did last, whoever it was for: the rest of a line must not answer a box
/// that came in its middle.
#[derive(Debug, Default)]
pub struct Typing {
    last: u64,
    /// The keys that are down, each with the time of its press.
    down: BTreeMap<u16, u64>,
}

impl Typing {
    /// Notes the key event `e`. Whether the keyboard was quiet for a while before it, with no
    /// other key down but one that hangs.
    pub fn key(&mut self, e: &InputEvent) -> bool {
        let at = e.time_ns;
        // If its own release was lost, a press tells that it was up.
        let mut others = self.down.keys().filter(|code| **code != e.code);
        let quiet = at.saturating_sub(self.last) >= PAUSE_NS && others.all(|&c| self.hangs(c, at));
        if e.value == 2 && self.hangs(e.code, at) {
            return quiet;
        }
        match e.value {
            0 => {
                self.down.remove(&e.code);
            }
            1 => {
                self.down.insert(e.code, at);
            }
            _ => {
                self.down.entry(e.code).or_insert(at);
            }
        }
        self.last = at.max(self.last);
        quiet
    }
    /// Whether the key `code` has been down for so long at `at` that nobody holds it.
    pub fn hangs(&self, code: u16, at: u64) -> bool {
        self.down
            .get(&code)
            .is_some_and(|&since| at.saturating_sub(since) >= HANGS_NS)
    }
    /// The keyboard lost events up to `at`, so nobody knows which keys are down.
    pub fn lost(&mut self, at: u64) {
        self.down.clear();
        self.last = at.max(self.last);
    }
}

fn is_move(e: &ScreenInput) -> bool {
    e.kind == input::REL && e.code <= 1
}

/// Adds the movement `e`, joined with those it follows with no button, key or turn of
/// the wheel in between. The reader stops the pointer at the edges of the screen after
/// each movement. So only what leaves its last place the same is joined: two movements
/// the same way, and a way back that is no longer than the ones before and after it.
fn join(waiting: &mut VecDeque<ScreenInput>, mut e: ScreenInput) {
    loop {
        let mut before = (0..waiting.len())
            .rev()
            .take_while(|&i| is_move(&waiting[i]) && waiting[i].mods == e.mods)
            .filter(|&i| waiting[i].code == e.code);
        let Some(last) = before.next() else { break };
        let first = before.next();
        let back = waiting[last].value;
        if back.signum() * e.value.signum() >= 0 {
            let Some(sum) = back.checked_add(e.value) else {
                break;
            };
            e.value = sum;
            waiting.remove(last);
            continue;
        }
        let Some(first) = first else { break };
        let there = waiting[first].value;
        let shorter = |than: i32| back.unsigned_abs() <= than.unsigned_abs();
        if there.signum() != e.value.signum() || !shorter(there) || !shorter(e.value) {
            break;
        }
        // The way back is the shorter one, so the first sum is no longer than `there`.
        let Some(sum) = (there + back).checked_add(e.value) else {
            break;
        };
        e.value = sum;
        waiting.remove(last);
        waiting.remove(first);
    }
    waiting.push_back(e);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Events can be older than what was heard of already.
    #[test]
    fn a_wait_never_gets_shorter() {
        let mut pauses = Pauses::default();
        assert!(pauses.begin(1, PAUSE_NS));
        assert!(!pauses.begin(1, 0));
        pauses.renew(0);
        pauses.key(Some(1), 0);
        pauses.key(Some(1), 2 * PAUSE_NS - 1);
        assert!(pauses.holds(1));
        pauses.key(Some(1), 3 * PAUSE_NS - 1);
        assert!(!pauses.holds(1));
    }
}
