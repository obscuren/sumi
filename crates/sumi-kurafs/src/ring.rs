//! The ring of commit slots (spec §5.3 and §5.2 item 3; Global Constraints "The ring").
//!
//! There are two copies of the ring: ring A at pool blocks `1..=74`, ring B at
//! `n - 75 ..= n - 2` (`n` the pool's blocks, from the label). Each copy has 74 positions:
//! - 0–63 hold the 64 most recent commits, commit `c` at position `c % 64`;
//! - 64–73 hold up to 10 timed commits. A commit also goes to a timed position, the first after
//!   the newest counted timed slot's that this session has not found refusing writes in both
//!   copies (64 when there is none, none when all ten refuse; ruling R6), when its time is at
//!   least [`TIMED_EVERY_NS`] past the newest timed slot's and either fewer than 10 timed roots
//!   exist or the second oldest of them is at least [`KEEP_MIN_NS`] older than the commit
//!   (ruling R11).
//!   In the round order the position it takes holds the oldest timed root, and the one left
//!   oldest is five minutes old: once the pool is five minutes old, so is its oldest kept root. A block freed in commit
//!   N goes when no kept root is below N, so it waits at least 300 s after N, and with the 64
//!   recent positions the last root that has it (N - 1) stays kept for 64 commits. Only a
//!   shortened keep (allocation pressure) goes below that. Timed slots end up about 33 s apart on
//!   average.
//!
//! A slot is **valid** when it decodes (magic, checksum, counts, pointers) and, at a recent
//! position, its commit belongs there. A valid slot **counts** unless a later write has passed it
//! by, and the commits of the slots that count are the **kept roots** (ruling R29):
//! - **Rule K.** A slot at a recent position counts while its commit is within 64 of the newest
//!   valid slot's (`commit + 64 > newest`, newest taken over both copies and every position). An
//!   older one sits at a position a later commit wrote, so that copy refused the write.
//! - **Rule X.** A slot at a timed position counts unless the other copy holds a valid slot with
//!   a higher commit at that position.
//!
//! The newest valid slot always counts. The two copies of a position can differ after a power
//! cut in the middle of a slot write; both count while the rules let them. A copy the disk
//! refused to write keeps its old slot, which then no longer counts. A timed position that
//! refused in both copies is **deaf** for the rest of the session: the timed cursor skips it,
//! and its old root still counts (R30). A shortening never zeroes the twin that keeps a stale
//! timed copy out: it writes the newest root's slot there (R37), and a read-write rewind to `r`
//! writes `r`'s slot over such a twin above `r` (R40); the rotation goes on after that
//! position. The one exception is accepted (R39): a failed flush after that write leaves the
//! twin blind, and the stale root counts until the next timed write at its position. A stale
//! copy whose twin is lost (torn by a power cut, or reading `Io` at open) counts again until the
//! next timed write at its position (R38).
//!
//! A position whose block reads fail with a disk error (not a bad slot) in **both** copies at
//! open is **blind**: it may hold a root nobody could read, so it counts as a kept root of commit
//! 0 and holds back every release (ruling R12). A recent position stops being blind once a
//! commit whose number falls on it is durable: whatever it hides is then more than 64 commits
//! old, or a root newer than the one the pool opened at, which that open abandoned. A timed
//! position stops being blind once a commit has written it in both copies. A shortened keep or a
//! rewind zeroes blind positions too (R14; a copy that does not take the write stays blind). A
//! position that reads in one copy is judged by that copy.
//!
//! [`Ring`] mirrors what each position of each copy holds on disk. The pool changes it only
//! after the writes it describes are flushed, so a root it no longer lists is gone from the disk
//! for good.

use crate::format::{DeviceEntry, STAGE6, Slot};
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
/// The numbers one commit's slot may take: when no copy of an attempt takes its write, the same
/// trees are written again under the next number, and after this many the commit fails (R29).
pub(crate) const RING_ATTEMPTS: u64 = 4;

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
    /// Opening evidence for recovery authentication only. An unreadable
    /// copy or an invalid, nonempty slot could conceal a newer password
    /// record even if its twin is readable. This is deliberately stricter
    /// than the blind positions used by allocation and retention.
    pub(crate) uncertain_at_open: bool,
    held: [[Option<Held>; RING_SLOTS]; COPIES],
    /// The copies of blind positions not written since the open that found them (R12).
    blind: [[bool; RING_SLOTS]; COPIES],
    /// The timed positions (`pos - 64`) that refused writes in both copies this session (R6,
    /// R30). Not on disk: an open tries them again.
    deaf: [bool; TIMED_SLOTS],
    /// The timed position this session wrote a slot to last. When the newest timed root sits at
    /// several timed positions (a shortening wrote it over a stale copy's twin, R37), the
    /// rotation goes on after this one. Not on disk: after an open, ties go by scan order.
    cursor: Option<usize>,
}

impl Ring {
    /// A ring with no valid slot.
    pub(crate) fn new() -> Ring {
        Ring {
            uncertain_at_open: false,
            held: [[None; RING_SLOTS]; COPIES],
            blind: [[false; RING_SLOTS]; COPIES],
            deaf: [false; TIMED_SLOTS],
            cursor: None,
        }
    }

    pub(crate) fn get(&self, copy: usize, pos: usize) -> Option<Held> {
        self.held.get(copy)?.get(pos).copied().flatten()
    }

    /// What copy `copy` of position `pos` holds if it counts (rules K and X, module header).
    pub(crate) fn counted(&self, copy: usize, pos: usize) -> Option<Held> {
        self.counts(copy, pos, self.newest()?.commit)
    }

    /// [`Ring::counted`] with the newest valid slot's commit already known.
    fn counts(&self, copy: usize, pos: usize, newest: u64) -> Option<Held> {
        let h = self.get(copy, pos)?;
        let counts = if pos < RECENT_SLOTS {
            h.commit.saturating_add(RECENT_SLOTS as u64) > newest
        } else {
            self.get((copy + 1) % COPIES, pos)
                .is_none_or(|twin| twin.commit <= h.commit)
        };
        counts.then_some(h)
    }

    /// Every copy at positions `positions` that counts: `(copy, pos, what it holds)`.
    pub(crate) fn counted_copies(
        &self,
        positions: core::ops::Range<usize>,
    ) -> Vec<(usize, usize, Held)> {
        let Some(newest) = self.newest() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for copy in 0..COPIES {
            for pos in positions.clone() {
                if let Some(h) = self.counts(copy, pos, newest.commit) {
                    out.push((copy, pos, h));
                }
            }
        }
        out
    }

    /// Records what a copy of a position holds once it is written: whatever it held before,
    /// readable or not, is gone.
    pub(crate) fn put(&mut self, copy: usize, pos: usize, held: Option<Held>) {
        if let Some(at) = self.held.get_mut(copy).and_then(|c| c.get_mut(pos)) {
            *at = held;
            if held.is_some() && pos >= RECENT_SLOTS {
                self.cursor = Some(pos);
            }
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

    /// Recent position `pos` is no longer blind in either copy: a commit whose number falls on
    /// it is durable (R12, module header). Timed positions are left as they are.
    pub(crate) fn lapse_blind(&mut self, pos: usize) {
        if pos >= RECENT_SLOTS {
            return;
        }
        for copy in &mut self.blind {
            if let Some(b) = copy.get_mut(pos) {
                *b = false;
            }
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

    /// Records that timed position `pos` refused writes in both copies: the timed cursor skips
    /// it for the rest of the session (R6, R30).
    pub(crate) fn make_deaf(&mut self, pos: usize) {
        if let Some(d) = pos
            .checked_sub(RECENT_SLOTS)
            .and_then(|i| self.deaf.get_mut(i))
        {
            *d = true;
        }
    }

    fn is_deaf(&self, pos: usize) -> bool {
        pos.checked_sub(RECENT_SLOTS)
            .and_then(|i| self.deaf.get(i))
            .is_some_and(|&d| d)
    }

    /// Whether either copy of position `pos` holds commit `commit`.
    pub(crate) fn holds(&self, pos: usize, commit: u64) -> bool {
        (0..COPIES).any(|c| self.get(c, pos).is_some_and(|h| h.commit == commit))
    }

    /// The kept roots: every commit a slot that counts holds, once, oldest first.
    pub(crate) fn kept(&self) -> Vec<Held> {
        once_each(self.counted_copies(0..RING_SLOTS))
    }

    /// The oldest kept root's commit, for release: 0 while a position is blind (R12).
    pub(crate) fn oldest(&self) -> Option<u64> {
        if self.blind() {
            return Some(0);
        }
        self.kept().first().map(|h| h.commit)
    }

    /// The newest valid slot of either copy at any position. It always counts.
    pub(crate) fn newest(&self) -> Option<Held> {
        self.held
            .iter()
            .flatten()
            .flatten()
            .copied()
            .max_by_key(|h| h.commit)
    }

    /// The newest timed slot that counts (by commit) and its position: of several positions
    /// holding it, the one this session wrote last (R37), else the last in scan order.
    fn newest_timed(&self) -> Option<(usize, Held)> {
        let copies = self.counted_copies(RECENT_SLOTS..RING_SLOTS);
        let (_, _, newest) = copies.iter().copied().max_by_key(|&(_, _, h)| h.commit)?;
        let at_cursor = copies
            .iter()
            .find(|&&(_, pos, h)| Some(pos) == self.cursor && h.commit == newest.commit);
        if let Some(&(_, pos, h)) = at_cursor {
            return Some((pos, h));
        }
        copies
            .into_iter()
            .map(|(_, pos, h)| (pos, h))
            .max_by_key(|(_, h)| h.commit)
    }

    /// The timed roots: every commit a timed slot that counts holds, once, oldest first.
    fn timed(&self) -> Vec<Held> {
        once_each(self.counted_copies(RECENT_SLOTS..RING_SLOTS))
    }

    /// Where a commit recorded at `time_ns` also goes as a timed slot (R6, R11), or `None`: when
    /// the newest timed slot is less than [`TIMED_EVERY_NS`] older, or all ten timed roots are
    /// needed to reach back [`KEEP_MIN_NS`] (the second oldest is less than that older), or every
    /// timed position is deaf.
    pub(crate) fn timed_target(&self, time_ns: u64) -> Option<usize> {
        let first = match self.newest_timed() {
            None => RECENT_SLOTS,
            Some((pos, newest)) => {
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
                pos + 1
            }
        };
        (0..TIMED_SLOTS)
            .map(|i| RECENT_SLOTS + (first - RECENT_SLOTS + i) % TIMED_SLOTS)
            .find(|&pos| !self.is_deaf(pos))
    }
}

/// The commits of `copies`, once each, oldest first.
fn once_each(copies: Vec<(usize, usize, Held)>) -> Vec<Held> {
    let mut by_commit: BTreeMap<u64, u64> = BTreeMap::new();
    for (_, _, h) in copies {
        by_commit.entry(h.commit).or_insert(h.time_ns);
    }
    by_commit
        .into_iter()
        .map(|(commit, time_ns)| Held { commit, time_ns })
        .collect()
}

/// Both copies of the ring as read from a disk: what each position holds, and the decoded slot
/// of every kept root, from the first copy that counts (ring A first).
pub(crate) struct Found {
    pub(crate) ring: Ring,
    /// Two counting slots disagree about the trees of the same cut.
    pub(crate) conflicting_roots: bool,
    pub(crate) slots: BTreeMap<u64, Slot>,
    /// Requirements from all counting copies, including those omitted
    /// from `slots` when another copy of the same commit was seen first.
    pub(crate) incompat: u64,
    /// Intersection before deduplication. No counting slots prove no features.
    pub(crate) common_incompat: u64,
    /// Single device named identically by all counting copies, before deduplication.
    /// A noncanonical revision 6 copy cannot prove device identity.
    pub(crate) common_device: Option<DeviceEntry>,
    pub(crate) ro_compat: u64,
    /// The copies of each position whose read failed with `Io` (`unread[copy][pos]`).
    pub(crate) unread: [[bool; RING_SLOTS]; COPIES],
}

/// Reads both copies of the ring of a pool of `pool_blocks` blocks. A slot that does not read
/// (`Io`) or is not valid is no slot; a position that reads in neither copy is blind (R12); any
/// other disk error ends the read.
pub(crate) fn read_ring<D: Disk>(disk: &mut D, pool_blocks: u64) -> Result<Found, DiskError> {
    crate::check::finish(read_ring_steps(disk, pool_blocks))
}

pub(crate) async fn read_ring_steps<D: Disk>(
    disk: &mut D,
    pool_blocks: u64,
) -> Result<Found, DiskError> {
    let mut ring = Ring::new();
    let mut valid = Vec::new();
    let mut buf = [0u8; BLOCK];
    let mut unread = [[false; RING_SLOTS]; COPIES];
    for copy in 0..COPIES {
        for pos in 0..RING_SLOTS {
            crate::check::checkpoint().await;
            let off = slot_block(pool_blocks, copy, pos)
                .checked_mul(BLOCK as u64)
                .ok_or(DiskError::OutOfRange)?;
            match disk.read(off, &mut buf) {
                Ok(()) => {}
                Err(DiskError::Io) => {
                    ring.uncertain_at_open = true;
                    if let Some(u) = unread.get_mut(copy).and_then(|c| c.get_mut(pos)) {
                        *u = true;
                    }
                    continue;
                }
                Err(e) => return Err(e),
            }
            let Ok(slot) = Slot::decode(&buf) else {
                // Zero is the ordinary empty or discarded slot.
                ring.uncertain_at_open |= buf.iter().any(|&b| b != 0);
                continue;
            };
            if pos < RECENT_SLOTS && recent_pos(slot.commit) != pos {
                ring.uncertain_at_open = true;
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
            // Keep a sealed but noncanonical slot in the counting rules.
            // Dropping it here could silently expose an older root.
            let canonical = !STAGE6 || slot.encode().is_ok_and(|bytes| bytes == buf);
            valid.push((copy, pos, slot, canonical));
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
    // What this read put is no write of this session's.
    ring.cursor = None;
    let mut conflicting_roots = false;
    let mut slots = BTreeMap::<u64, Slot>::new();
    let mut incompat = 0;
    let mut common_incompat = u64::MAX;
    let mut common_device = None;
    let mut ro_compat = 0;
    if let Some(newest) = ring.newest() {
        for (copy, pos, slot, canonical) in valid {
            if ring.counts(copy, pos, newest.commit).is_some() {
                incompat |= slot.incompat;
                common_incompat &= slot.incompat;
                ro_compat |= slot.ro_compat;
                let device = match slot.devices.as_slice() {
                    [device] if canonical => Some(*device),
                    _ => None,
                };
                if slots.is_empty() {
                    common_device = device;
                } else if common_device != device {
                    common_device = None;
                }
                // A retained cut cannot have two different address spaces.
                // Keep checking feature unions even on disagreement.
                if STAGE6
                    && slots.get(&slot.commit).is_some_and(|prior| {
                        prior.chunk_root != slot.chunk_root
                            || prior.pool_root != slot.pool_root
                            || prior.bootstrap != slot.bootstrap
                            || prior.time_ns != slot.time_ns
                            || (prior.ro_compat ^ slot.ro_compat)
                                & crate::format::history::HISTORY_BITS
                                != 0
                    })
                {
                    conflicting_roots = true;
                }
                slots.entry(slot.commit).or_insert(slot);
            }
        }
    }
    Ok(Found {
        conflicting_roots,
        ring,
        common_device,
        common_incompat: if slots.is_empty() { 0 } else { common_incompat },
        slots,
        incompat,
        ro_compat,
        unread,
    })
}
