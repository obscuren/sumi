//! How much `modeld` does at a time: answers under way ([`Slots`]) and bytes of questions that are
//! still being sent ([`Waiting`]). Past a limit it is `BUSY`, which clears by waiting.
//!
//! The uid only shares the service out, so that one user cannot take all of it. It gives nobody a
//! right.

use std::collections::HashMap;

use sumi_proto::{BUSY, Status};

/// The most answers under way for one user.
pub const ANSWERS_PER_USER: usize = 1;
/// The most answers under way in all.
pub const ANSWERS_TOTAL: usize = 4;
/// The most bytes of questions one user may have waiting: two of the longest.
pub const WAITING_PER_USER: usize = 512 * 1024;
/// The most bytes of questions waiting in all.
pub const WAITING_TOTAL: usize = 2 * 1024 * 1024;

/// An answer under way; never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SlotId(u64);

/// The answers under way.
#[derive(Debug, Default)]
pub struct Slots {
    next: u64,
    /// Each with its user; at most [`ANSWERS_TOTAL`].
    taken: Vec<(SlotId, u32)>,
}

impl Slots {
    /// Takes a slot for an answer to `uid`. It is free again after [`Slots::end`], which is for
    /// when the thread that reads the answer has ended, not before.
    ///
    /// # Errors
    ///
    /// `BUSY` past the user's share or the total.
    pub fn start(&mut self, uid: u32) -> Result<SlotId, Status> {
        let mine = self.taken.iter().filter(|(_, user)| *user == uid).count();
        if mine >= ANSWERS_PER_USER || self.taken.len() >= ANSWERS_TOTAL {
            return Err(BUSY);
        }
        self.next += 1;
        let id = SlotId(self.next);
        self.taken.push((id, uid));
        Ok(id)
    }

    /// Frees a slot. One that is free already is ignored.
    pub fn end(&mut self, id: SlotId) {
        self.taken.retain(|(taken, _)| *taken != id);
    }
}

/// The bytes of questions that are still being sent.
#[derive(Debug, Default)]
pub struct Waiting {
    /// The bytes of each user who has any.
    users: HashMap<u32, usize>,
    total: usize,
}

impl Waiting {
    /// Counts `bytes` more of a question of `uid`'s.
    ///
    /// # Errors
    ///
    /// `BUSY` past the user's share or the total. Nothing is counted then.
    pub fn add(&mut self, uid: u32, bytes: usize) -> Result<(), Status> {
        let mine = self.users.get(&uid).copied().unwrap_or(0);
        // Neither count is ever past its limit.
        if bytes > WAITING_PER_USER - mine || bytes > WAITING_TOTAL - self.total {
            return Err(BUSY);
        }
        if bytes > 0 {
            self.users.insert(uid, mine + bytes);
            self.total += bytes;
        }
        Ok(())
    }

    /// Takes `bytes` off again: the question was asked, or dropped.
    pub fn remove(&mut self, uid: u32, bytes: usize) {
        let Some(mine) = self.users.get_mut(&uid) else {
            return;
        };
        let bytes = bytes.min(*mine);
        *mine -= bytes;
        self.total -= bytes;
        if *mine == 0 {
            self.users.remove(&uid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_answer_a_user_and_four_in_all() {
        let mut slots = Slots::default();
        let first = slots.start(1).unwrap();
        assert_eq!(slots.start(1), Err(BUSY));
        let others: Vec<_> = (2..=4).map(|uid| slots.start(uid).unwrap()).collect();
        assert_eq!(slots.start(5), Err(BUSY));

        slots.end(first);
        let fifth = slots.start(5).unwrap();
        assert!(fifth != first && !others.contains(&fifth));
        // Ended already: the slot is another's now.
        slots.end(first);
        assert_eq!(slots.start(1), Err(BUSY));
        slots.end(fifth);
        assert!(slots.start(1).is_ok());
        // The system's user has the same share as any other.
        slots.end(others[0]);
        assert!(slots.start(0).is_ok());
        assert_eq!(slots.start(0), Err(BUSY));
    }

    #[test]
    fn questions_being_sent_are_counted() {
        let mut waiting = Waiting::default();
        assert_eq!(waiting.add(1, WAITING_PER_USER), Ok(()));
        assert_eq!(waiting.add(1, 1), Err(BUSY));
        assert_eq!(waiting.add(1, usize::MAX), Err(BUSY));
        assert_eq!(waiting.add(1, 0), Ok(()));
        // A refusal counts nothing.
        waiting.remove(1, 10);
        assert_eq!(waiting.add(1, 11), Err(BUSY));
        assert_eq!(waiting.add(1, 10), Ok(()));

        for uid in 2..=4 {
            assert_eq!(waiting.add(uid, WAITING_PER_USER), Ok(()));
        }
        assert_eq!(waiting.add(5, 1), Err(BUSY));
        waiting.remove(3, 1);
        assert_eq!(waiting.add(5, 1), Ok(()));
        assert_eq!(waiting.add(5, 1), Err(BUSY));
    }

    #[test]
    fn a_user_is_forgotten_and_no_more_is_taken_off_than_was_counted() {
        let mut waiting = Waiting::default();
        waiting.add(1, 5).unwrap();
        waiting.add(2, 7).unwrap();
        waiting.add(3, 0).unwrap();
        waiting.remove(1, 6);
        waiting.remove(9, 6);
        assert_eq!(waiting.total, 7);
        waiting.remove(2, 7);
        assert_eq!((waiting.users.len(), waiting.total), (0, 0));
    }
}
