//! The ring of commit slots (spec §5.3 and §5.2 item 3; Global Constraints "The ring").
//!
//! There are two copies of the ring: ring A at pool blocks `1..=74`, ring B at
//! `n - 75 ..= n - 2` (`n` the pool's blocks, from the label). Each copy has 74 positions:
//! - 0–63 hold the 64 most recent commits, commit `c` at position `c % 64`;
//! - 64–73 hold up to 10 timed commits. A commit also goes to a timed position when its time is
//!   at least [`TIMED_EVERY_NS`] past the newest timed slot's (or there is none), at the position
//!   after that slot's (64 when there is none; ruling R6). Ten of them, each at least 30 s after
//!   the one before, reach back at least five minutes.
//!
//! A slot is **valid** when it decodes (magic, checksum, counts, pointers) and, at a recent
//! position, its commit belongs there. Every valid slot of either copy is a **kept root**. The two
//! copies of a position can differ after a power cut in the middle of a slot write; both count.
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
}

impl Ring {
    /// A ring with no valid slot.
    pub(crate) fn new() -> Ring {
        Ring {
            held: [[None; RING_SLOTS]; COPIES],
        }
    }

    pub(crate) fn get(&self, copy: usize, pos: usize) -> Option<Held> {
        self.held.get(copy)?.get(pos).copied().flatten()
    }

    pub(crate) fn put(&mut self, copy: usize, pos: usize, held: Option<Held>) {
        if let Some(at) = self.held.get_mut(copy).and_then(|c| c.get_mut(pos)) {
            *at = held;
        }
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

    /// The oldest kept root's commit.
    pub(crate) fn oldest(&self) -> Option<u64> {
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

    /// Where a commit recorded at `time_ns` also goes as a timed slot, or `None` when the newest
    /// timed slot is less than [`TIMED_EVERY_NS`] older.
    pub(crate) fn timed_target(&self, time_ns: u64) -> Option<usize> {
        match self.newest_timed() {
            None => Some(RECENT_SLOTS),
            Some((pos, h)) => (time_ns >= h.time_ns.saturating_add(TIMED_EVERY_NS))
                .then(|| RECENT_SLOTS + (pos - RECENT_SLOTS + 1) % TIMED_SLOTS),
        }
    }
}

/// Both copies of the ring as read from a disk: what each position holds, and the decoded slot
/// of every kept commit (the first valid copy found).
pub(crate) struct Found {
    pub(crate) ring: Ring,
    pub(crate) slots: BTreeMap<u64, Slot>,
}

/// Reads both copies of the ring of a pool of `pool_blocks` blocks. A slot that does not read
/// (`Io`) or is not valid is no slot; any other disk error ends the read.
pub(crate) fn read_ring<D: Disk>(disk: &mut D, pool_blocks: u64) -> Result<Found, DiskError> {
    let mut ring = Ring::new();
    let mut slots = BTreeMap::new();
    let mut buf = [0u8; BLOCK];
    for copy in 0..COPIES {
        for pos in 0..RING_SLOTS {
            let off = slot_block(pool_blocks, copy, pos)
                .checked_mul(BLOCK as u64)
                .ok_or(DiskError::OutOfRange)?;
            match disk.read(off, &mut buf) {
                Ok(()) => {}
                Err(DiskError::Io) => continue,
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
    Ok(Found { ring, slots })
}
