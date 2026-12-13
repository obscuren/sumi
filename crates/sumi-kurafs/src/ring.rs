//! The ring of commit slots (spec §5.3 and §5.2 item 3; Global Constraints "The ring").
//!
//! There are two copies of the ring: ring A at pool blocks `1..=74`, ring B at
//! `n - 75 ..= n - 2` (`n` the pool's blocks, from the label). Each copy has 74 positions:
//! - 0–63 hold the 64 most recent commits, commit `c` at position `c % 64`;
//! - 64–73 hold up to 10 timed commits. A commit also goes to a timed position, the one after the
//!   newest timed slot's (64 when there is none; ruling R6), when its time is at least
//!   [`TIMED_EVERY_NS`] past the newest timed slot's and either fewer than 10 timed roots exist
//!   or the second oldest of them is at least [`KEEP_MIN_NS`] older than the commit (ruling R11).
//!   In the round order the position it takes holds the oldest timed root, and the one left
//!   oldest is five minutes old: once the pool is five minutes old, so is its oldest kept root. A block freed in commit
//!   N goes when no kept root is below N, so it waits at least 300 s after N, and with the 64
//!   recent positions the last root that has it (N - 1) stays kept for 64 commits. Only a
//!   shortened keep (allocation pressure) goes below that. Timed slots end up about 33 s apart on
//!   average.
//!
//! A slot is **valid** when it decodes (magic, checksum, counts, pointers) and, at a recent
//! position, its commit belongs there. Every valid slot of either copy is a **kept root**. The two
//! copies of a position can differ after a power cut in the middle of a slot write; both count.
//!
//! A position whose block reads fail with a disk error (not a bad slot) in **both** copies at
//! open is **blind**: it may hold a root nobody could read, so it counts as a kept root of commit
//! 0 and holds back every release, until commits have written that position in both copies
//! (ruling R12), or a shortened keep or a rewind has zeroed it in both (R14; a copy that does not
//! take the write stays blind). A position that reads in one copy is judged by that copy.
//!
//! [`Ring`] mirrors what each position of each copy holds on disk. The pool changes it only
//! after the writes it describes are flushed, so a root it no longer lists is gone from the disk
//! for good.

use crate::format::Slot;
use crate::{BLOCK, Disk, DiskError};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// Positions for the most recent commits.
pub(crate) const RECENT_SLOTS: usize = 64;
/// Positions for the timed commits.
pub(crate) const TIMED_SLOTS: usize = 10;
/// Positions in one copy of the ring.
pub(crate) const RING_SLOTS: usize = RECENT_SLOTS + TIMED_SLOTS;
/// The least time between two timed slots.
pub(crate) const TIMED_EVERY_NS: u64 = 30_000_000_000;
/// How far back the oldest kept root reaches at least, once the pool is that old (R11).
pub(crate) const KEEP_MIN_NS: u64 = 300_000_000_000;
/// Allocation pressure shortens the keep to this many newest roots, never fewer.
pub(crate) const KEEP_FLOOR: usize = 4;
/// The copies of the ring: A at the start of the pool, B at its end.
pub(crate) const COPIES: usize = 2;

/// The pool block of position `pos` of ring copy `copy` (0 = A, 1 = B) in a pool of
/// `pool_blocks` blocks.
pub(crate) fn slot_block(pool_blocks: u64, copy: usize, pos: usize) -> u64 {
    let pos = pos as u64;
    if copy == 0 {
        1 + pos
    } else {
        pool_blocks.saturating_sub(RING_SLOTS as u64 + 1) + pos
    }
}

/// The recent position of commit `commit`.
pub(crate) fn recent_pos(commit: u64) -> usize {
    (commit % RECENT_SLOTS as u64) as usize
}

/// What a valid slot holds that the ring needs: its commit and recorded time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) commit: u64,
    pub(crate) time_ns: u64,
}

/// What each position of each copy of the ring holds on disk: a valid slot or nothing.
#[derive(Debug, Clone)]
pub(crate) struct Ring {
    held: [[Option<Held>; RING_SLOTS]; COPIES],
    /// The copies of blind positions not written since the open that found them (R12).
    blind: [[bool; RING_SLOTS]; COPIES],
}

impl Ring {
    /// A ring with no valid slot.
    pub(crate) fn new() -> Ring {
        Ring {
            held: [[None; RING_SLOTS]; COPIES],
            blind: [[false; RING_SLOTS]; COPIES],
        }
    }

    pub(crate) fn get(&self, copy: usize, pos: usize) -> Option<Held> {
        self.held.get(copy)?.get(pos).copied().flatten()
    }

    /// Records what a copy of a position holds once it is written: whatever it held before,
    /// readable or not, is gone.
    pub(crate) fn put(&mut self, copy: usize, pos: usize, held: Option<Held>) {
        if let Some(at) = self.held.get_mut(copy).and_then(|c| c.get_mut(pos)) {
            *at = held;
        }
        if let Some(b) = self.blind.get_mut(copy).and_then(|c| c.get_mut(pos)) {
            *b = false;
        }
    }

    /// Records that copy `copy` of position `pos` may hold anything: a write to it went out but
    /// the flush after it failed. It is blind (R12) until written again.
    pub(crate) fn make_blind(&mut self, copy: usize, pos: usize) {
        if let Some(at) = self.held.get_mut(copy).and_then(|c| c.get_mut(pos)) {
            *at = None;
        }
        if let Some(b) = self.blind.get_mut(copy).and_then(|c| c.get_mut(pos)) {
            *b = true;
        }
    }

    /// Whether copy `copy` of position `pos` is blind and not written since (R12).
    pub(crate) fn is_blind(&self, copy: usize, pos: usize) -> bool {
        self.blind
            .get(copy)
            .and_then(|c| c.get(pos))
            .is_some_and(|&b| b)
    }

    /// Whether some position may still hold a root nobody could read (R12).
    pub(crate) fn blind(&self) -> bool {
        self.blind.iter().flatten().any(|&b| b)
    }

    /// Whether either copy of position `pos` holds commit `commit`.
    pub(crate) fn holds(&self, pos: usize, commit: u64) -> bool {
        (0..COPIES).any(|c| self.get(c, pos).is_some_and(|h| h.commit == commit))
    }

    /// The kept roots: every commit a valid slot holds, once, oldest first.
    pub(crate) fn kept(&self) -> Vec<Held> {
        let mut by_commit: BTreeMap<u64, u64> = BTreeMap::new();
        for copy in 0..COPIES {
            for pos in 0..RING_SLOTS {
                if let Some(h) = self.get(copy, pos) {
                    by_commit.entry(h.commit).or_insert(h.time_ns);
                }
            }
        }
        by_commit
            .into_iter()
            .map(|(commit, time_ns)| Held { commit, time_ns })
            .collect()
    }

    /// The oldest kept root's commit, for release: 0 while a position is blind (R12).
    pub(crate) fn oldest(&self) -> Option<u64> {
        if self.blind() {
            return Some(0);
        }
        self.kept().first().map(|h| h.commit)
    }

    /// The newest kept root.
    pub(crate) fn newest(&self) -> Option<Held> {
        self.kept().last().copied()
    }

    /// The newest timed slot (by commit) and its position.
    fn newest_timed(&self) -> Option<(usize, Held)> {
        let mut best: Option<(usize, Held)> = None;
        for copy in 0..COPIES {
            for pos in RECENT_SLOTS..RING_SLOTS {
                if let Some(h) = self.get(copy, pos)
                    && best.is_none_or(|(_, b)| h.commit > b.commit)
                {
                    best = Some((pos, h));
                }
            }
        }
        best
    }

    /// The timed roots: every commit a valid timed slot holds, once, oldest first.
    fn timed(&self) -> Vec<Held> {
        let mut by_commit: BTreeMap<u64, u64> = BTreeMap::new();
        for copy in 0..COPIES {
            for pos in RECENT_SLOTS..RING_SLOTS {
                if let Some(h) = self.get(copy, pos) {
                    by_commit.entry(h.commit).or_insert(h.time_ns);
                }
            }
        }
        by_commit
            .into_iter()
            .map(|(commit, time_ns)| Held { commit, time_ns })
            .collect()
    }

    /// Where a commit recorded at `time_ns` also goes as a timed slot (R6, R11), or `None`: when
    /// the newest timed slot is less than [`TIMED_EVERY_NS`] older, or all ten timed roots are
    /// needed to reach back [`KEEP_MIN_NS`] (the second oldest is less than that older).
    pub(crate) fn timed_target(&self, time_ns: u64) -> Option<usize> {
        let Some((pos, newest)) = self.newest_timed() else {
            return Some(RECENT_SLOTS);
        };
        if time_ns < newest.time_ns.saturating_add(TIMED_EVERY_NS) {
            return None;
        }
        let timed = self.timed();
        if timed.len() >= TIMED_SLOTS
            && timed
                .get(1)
                .is_none_or(|h| h.time_ns.saturating_add(KEEP_MIN_NS) > time_ns)
        {
            return None;
        }
        Some(RECENT_SLOTS + (pos - RECENT_SLOTS + 1) % TIMED_SLOTS)
    }
}

/// Both copies of the ring as read from a disk: what each position holds, and the decoded slot
/// of every kept commit (the first valid copy found).
pub(crate) struct Found {
    pub(crate) ring: Ring,
    pub(crate) slots: BTreeMap<u64, Slot>,
    /// The copies of each position whose read failed with `Io` (`unread[copy][pos]`).
    pub(crate) unread: [[bool; RING_SLOTS]; COPIES],
}

/// Reads both copies of the ring of a pool of `pool_blocks` blocks. A slot that does not read
/// (`Io`) or is not valid is no slot; a position that reads in neither copy is blind (R12); any
/// other disk error ends the read.
pub(crate) fn read_ring<D: Disk>(disk: &mut D, pool_blocks: u64) -> Result<Found, DiskError> {
    let mut ring = Ring::new();
    let mut slots = BTreeMap::new();
    let mut buf = [0u8; BLOCK];
    let mut unread = [[false; RING_SLOTS]; COPIES];
    for copy in 0..COPIES {
        for pos in 0..RING_SLOTS {
            let off = slot_block(pool_blocks, copy, pos)
                .checked_mul(BLOCK as u64)
                .ok_or(DiskError::OutOfRange)?;
            match disk.read(off, &mut buf) {
                Ok(()) => {}
                Err(DiskError::Io) => {
                    if let Some(u) = unread.get_mut(copy).and_then(|c| c.get_mut(pos)) {
                        *u = true;
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
            let Ok(slot) = Slot::decode(&buf) else {
                continue;
            };
            if pos < RECENT_SLOTS && recent_pos(slot.commit) != pos {
                continue;
            }
            ring.put(
                copy,
                pos,
                Some(Held {
                    commit: slot.commit,
                    time_ns: slot.time_ns,
                }),
            );
            slots.entry(slot.commit).or_insert(slot);
        }
    }
    let [a, b] = &unread;
    for (pos, (&a, &b)) in a.iter().zip(b).enumerate() {
        if a && b {
            for copy in 0..COPIES {
                if let Some(x) = ring.blind.get_mut(copy).and_then(|c| c.get_mut(pos)) {
                    *x = true;
                }
            }
        }
    }
    Ok(Found {
        ring,
        slots,
        unread,
    })
}
