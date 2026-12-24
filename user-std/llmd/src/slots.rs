//! How much `llmd` does at a time: answers under way ([`Slots`]) and bytes of questions that are
//! still being sent ([`Waiting`]). Past a limit it is `BUSY`, which clears by waiting.
//!
//! The uid only shares the service out, so that one user cannot take all of it. It gives nobody a
//! right.

use std::collections::HashMap;

use sumi_proto::{BUSY, Status};

/// The most answers under way for one user: `ask` in a terminal beside an assistant's window.
pub const ANSWERS_PER_USER: usize = 2;
/// The most threads for one user, those included whose answer was cancelled and that have not
/// ended: two or all three can be ending. So whoever stops an answer can ask again at once, unless
/// others have the rest, and whoever does that again and again still leaves a place for others.
pub const WORKERS_PER_USER: usize = 3;
const _: () = assert!(ANSWERS_PER_USER < WORKERS_PER_USER && WORKERS_PER_USER < ANSWERS_TOTAL);
/// The most answers under way in all, those included that were cancelled and whose thread has not
/// ended. The memory that `services-system.conf` gives `llmd` is for so many, whoever's they are.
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
    /// At most [`ANSWERS_TOTAL`].
    taken: Vec<Taken>,
}

#[derive(Debug)]
struct Taken {
    id: SlotId,
    uid: u32,
    /// Nobody waits for the answer any more, but its thread has not ended.
    cancelled: bool,
}

impl Slots {
    /// Takes a slot for an answer to `uid`. It is free again after [`Slots::end`], which is for
    /// when the thread that reads the answer has ended, not before.
    ///
    /// # Errors
    ///
    /// `BUSY` past one of the user's two shares or the total.
    pub fn start(&mut self, uid: u32) -> Result<SlotId, Status> {
        let mine = || self.taken.iter().filter(|slot| slot.uid == uid);
        if mine().filter(|slot| !slot.cancelled).count() >= ANSWERS_PER_USER
            || mine().count() >= WORKERS_PER_USER
            || self.taken.len() >= ANSWERS_TOTAL
        {
            return Err(BUSY);
        }
        self.next += 1;
        let id = SlotId(self.next);
        self.taken.push(Taken {
            id,
            uid,
            cancelled: false,
        });
        Ok(id)
    }

    /// The answer is for nobody any more. Its slot stays taken, and counts only as one of its user's
    /// threads: one that looks up a name or connects can take long to end, and whoever stopped an
    /// answer may ask the next question at once.
    pub fn cancel(&mut self, id: SlotId) {
        if let Some(slot) = self.taken.iter_mut().find(|slot| slot.id == id) {
            slot.cancelled = true;
        }
    }

    /// Frees a slot. One that is free already is ignored.
    pub fn end(&mut self, id: SlotId) {
        self.taken.retain(|slot| slot.id != id);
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
    fn two_answers_a_user_and_four_in_all() {
        let mut slots = Slots::default();
        // The system's user has the same share as any other.
        let first = slots.start(0).unwrap();
        slots.start(0).unwrap();
        assert_eq!(slots.start(0), Err(BUSY));
        let others = [slots.start(1).unwrap(), slots.start(2).unwrap()];
        assert_eq!(slots.start(3), Err(BUSY));

        slots.end(first);
        let next = slots.start(3).unwrap();
        assert!(next != first && !others.contains(&next));
        // Ended already: the slot is another's now.
        slots.end(first);
        assert_eq!(slots.start(0), Err(BUSY));
        slots.end(next);
        assert!(slots.start(0).is_ok());
    }

    #[test]
    fn a_cancelled_answer_leaves_room_for_one_more() {
        let mut slots = Slots::default();
        let first = slots.start(1).unwrap();
        slots.start(1).unwrap();
        slots.cancel(first);
        // Once is all.
        slots.cancel(first);
        slots.start(1).unwrap();
        // Two that somebody waits for, and with the cancelled one all that a user may have.
        assert_eq!(slots.start(1), Err(BUSY));
        assert!(slots.start(2).is_ok());
        assert_eq!(slots.start(2), Err(BUSY));
        // One that has ended is nobody's.
        slots.end(first);
        slots.cancel(first);
        assert_eq!(slots.start(1), Err(BUSY));
        assert!(slots.start(2).is_ok());
    }

    #[test]
    fn one_place_stays_for_others() {
        let mut slots = Slots::default();
        let stopped = [1; WORKERS_PER_USER].map(|uid| {
            let id = slots.start(uid).unwrap();
            slots.cancel(id);
            id
        });
        assert_eq!(slots.start(1), Err(BUSY));
        let other = slots.start(2).unwrap();
        assert_eq!(slots.start(2), Err(BUSY));
        slots.end(other);
        assert_eq!(slots.start(1), Err(BUSY));
        slots.end(stopped[0]);
        assert!(slots.start(1).is_ok());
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
