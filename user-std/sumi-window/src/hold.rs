//! Input that waits for the answer to a request, such as a paste. What a
//! person types after Super+V belongs after the text, and the desktop answers
//! only a moment later. So a program puts all of its input through here, in
//! the order in which the window gets it, and calls `wait` once it has asked.
//! It calls `take` after each input, after each answer and at `deadline`.
//!
//! Nothing is dropped here: when a bound is reached the input goes on without
//! an answer. It was typed to this window.
use alloc::collections::VecDeque;
use sumi_proto::window::{BUTTON, Gesture, KEY, LocalInput, OrderedInput};

/// The same as for keys that wait for another window (windowd's kept.rs).
pub const MAX_KEYS: usize = 64;
pub const LIMIT_NS: u64 = 2_000_000_000;
/// How long a person has to see that a paste gave no text. A Return that comes
/// sooner was pressed blind. If it is left out, they press it again. If it goes
/// on, a form is sent or half a command runs. The harm is all on one side.
pub const LOOK_NS: u64 = 500_000_000;
/// Motion and releases count here, so that a wait has a bound in memory too.
const MAX_EVENTS: usize = 1024;

/// What can wait. A program that has to remember more with its input, such as
/// what a person saw at a click, has a type of its own for it.
pub trait Held {
    /// How much this counts, see [`count`].
    fn size(&self) -> (usize, usize);
    /// Something can be asked of the desktop with it.
    fn is_proof(&self) -> bool;
}
/// Presses with repeats, and all events.
pub fn count(events: &[LocalInput]) -> (usize, usize) {
    let presses = events.iter().filter(|e| {
        (e.kind == KEY && matches!(e.value, 1 | 2)) || (e.kind == BUTTON && e.value == 1)
    });
    (presses.count(), events.len())
}

/// `windowd` gives the proof of a batch for the last one of these. A modifier
/// is none, and motion or a scroll can have the value 1 as well.
pub fn is_press(e: &LocalInput) -> bool {
    e.value == 1 && (e.kind == BUTTON || e.kind == KEY && e.code < 0xe0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A batch from the window. Without text edits these are empty.
    Batch(OrderedInput),
    /// The proof of the last press of the batch before it.
    Gesture(Gesture),
}
impl Held for Input {
    fn size(&self) -> (usize, usize) {
        match self {
            Self::Batch(b) => count(&b.events),
            Self::Gesture(_) => (0, 1),
        }
    }
    fn is_proof(&self) -> bool {
        matches!(self, Self::Gesture(_))
    }
}

pub struct Hold<T = Input> {
    until: Option<u64>,
    queue: VecDeque<T>,
    /// Of what is in the queue.
    size: (usize, usize),
}
impl<T> Default for Hold<T> {
    fn default() -> Self {
        Self {
            until: None,
            queue: VecDeque::new(),
            size: (0, 0),
        }
    }
}
impl<T: Held> Hold<T> {
    pub fn push(&mut self, input: T) {
        let (presses, events) = input.size();
        self.size = (self.size.0 + presses, self.size.1 + events);
        self.queue.push_back(input);
    }
    /// The next input, unless it waits. A bound that is reached ends the wait
    /// here: then `waits` is false although no answer came.
    pub fn take(&mut self, now: u64) -> Option<T> {
        self.take_if(now, |_| true)
    }
    /// The same, but the next input stays where it is if `wanted` says no.
    pub fn take_if(&mut self, now: u64, wanted: impl FnOnce(&T) -> bool) -> Option<T> {
        let over = self.until.is_some_and(|until| now >= until)
            || self.size.0 > MAX_KEYS
            || self.size.1 > MAX_EVENTS;
        if over {
            self.until = None;
        }
        if self.waits() || !wanted(self.queue.front()?) {
            return None;
        }
        let input = self.queue.pop_front()?;
        let (presses, events) = input.size();
        self.size = (self.size.0 - presses, self.size.1 - events);
        Some(input)
    }
    /// What has not been taken yet waits for an answer, and what comes too.
    pub fn wait(&mut self, now: u64) {
        self.until = Some(now.saturating_add(LIMIT_NS));
    }
    /// The answer is there, whichever it is, or nobody wants it any more.
    pub fn go_on(&mut self) {
        self.until = None;
    }
    pub fn waits(&self) -> bool {
        self.until.is_some()
    }
    /// Nothing is left to take, now or later.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
    /// Leaves out the proofs, so that nothing more can be asked with them.
    pub fn drop_proofs(&mut self) {
        self.queue.retain(|i| !i.is_proof());
        self.size = self
            .queue
            .iter()
            .map(Held::size)
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    }
    /// Call `take` then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        self.until.unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    use sumi_proto::window::{LocalInput, MOTION};
    fn batch(kind: u16, code: u16, value: i32) -> Input {
        Input::Batch(OrderedInput {
            epoch: 1,
            events: vec![LocalInput {
                time_ns: 1,
                kind,
                code,
                value,
                mods: 0,
                position: (kind != KEY).then_some((1, 2)),
            }],
            edits: Vec::new(),
        })
    }
    fn rest(h: &mut Hold) -> Vec<Input> {
        core::iter::from_fn(|| h.take(0)).collect()
    }
    #[test]
    fn input_waits_for_the_answer_and_keeps_its_order() {
        let mut h = Hold::default();
        let proof = Input::Gesture(Gesture {
            epoch: 1,
            serial: 2,
            expires: 3,
        });
        let all = [
            batch(KEY, 4, 1),
            proof,
            batch(KEY, 4, 2),
            batch(KEY, 4, 0),
            batch(MOTION, 0, 0),
            batch(BUTTON, 1, 1),
        ];
        h.push(all[0].clone());
        assert_eq!(h.take(9).as_ref(), Some(&all[0]));
        assert_eq!((h.take(9), h.deadline()), (None, u64::MAX));
        h.push(all[1].clone());
        h.wait(10);
        all[2..].iter().for_each(|i| h.push(i.clone()));
        assert_eq!(h.take(10 + LIMIT_NS - 1), None);
        assert_eq!((h.waits(), h.deadline()), (true, 10 + LIMIT_NS));
        h.go_on();
        assert_eq!(h.take_if(11, |i| matches!(i, Input::Batch(_))), None);
        assert_eq!(rest(&mut h), all[1..]);
    }
    #[test]
    fn a_bound_ends_the_wait_and_drops_nothing() {
        // Time, also if there is nothing to take.
        let mut h = Hold::default();
        h.wait(10);
        assert_eq!(h.take(10 + LIMIT_NS), None);
        assert_eq!((h.waits(), h.deadline()), (false, u64::MAX));
        h.wait(10);
        h.push(batch(KEY, 4, 1));
        assert!(h.take(10 + LIMIT_NS).is_some());
        // Keys. Releases do not count, repeats and clicks do.
        for (kind, value, limit) in [
            (KEY, 1, MAX_KEYS),
            (KEY, 2, MAX_KEYS),
            (BUTTON, 1, MAX_KEYS),
            (KEY, 0, MAX_EVENTS),
            (MOTION, 1, MAX_EVENTS),
        ] {
            let mut h = Hold::default();
            h.wait(10);
            let all: Vec<_> = (0..=limit).map(|n| batch(kind, n as u16, value)).collect();
            for i in &all[..limit] {
                h.push(i.clone());
                assert_eq!(h.take(11), None, "{i:?}");
            }
            h.push(all[limit].clone());
            // One that is not wanted yet ends the wait too.
            assert_eq!(h.take_if(11, |_| false), None);
            assert!(!h.waits());
            assert_eq!(rest(&mut h), all, "and in the same order");
            // What went on does not count for the next wait.
            h.wait(12);
            h.push(batch(KEY, 4, 1));
            assert_eq!(h.take(13), None);
        }
    }
    #[test]
    fn dropped_proofs_leave_the_input_and_its_count() {
        let mut h = Hold::default();
        h.wait(10);
        for _ in 0..MAX_KEYS {
            h.push(batch(KEY, 4, 1));
            h.push(Input::Gesture(Gesture {
                epoch: 1,
                serial: 2,
                expires: 3,
            }));
        }
        h.drop_proofs();
        assert_eq!((h.take(11), h.size), (None, (MAX_KEYS, MAX_KEYS)));
        h.go_on();
        assert_eq!(rest(&mut h).len(), MAX_KEYS);
        assert_eq!(h.size, (0, 0));
    }
}
