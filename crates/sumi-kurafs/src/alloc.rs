//! Allocation (mounted as `allocator`): which logical blocks are in use, which wait to be
//! released, and the margin that keeps freeing possible on a full pool.
//!
//! Per chunk an in-memory bit vector, one bit per block, bit `b` of byte `b / 8` (least
//! significant first) for block `b` of the chunk: 1 = allocated. A chunk's vector is
//! `chunk_blocks / 8` bytes, so a 4096-byte bitmap page covers 32 768 blocks. Blocks pending
//! release (replaced in commit `freed_in`, still reachable from kept roots) stay 1 in the
//! vector and are listed in the pending set until [`Alloc::make_free`] clears them.
//!
//! Free space (spec §6.3, Global Constraints "Space"): `free` = the unallocated blocks inside
//! chunks (pending ones count as allocated) + the data region's blocks no chunk uses. A
//! [`Purpose::Normal`] allocation fails with `NoSpace` if it would leave `free` below
//! [`margin_for`] the data region; making a DUP chunk for it costs its second copy too. A
//! [`Purpose::Freeing`] allocation may go below the margin. A commit allocates with `Freeing`
//! only: what it writes was reserved (below).
//!
//! # Reservations (Task 8, K7)
//!
//! Every mutating call reserves, before its first change, what the next commit may allocate
//! for it ([`Alloc::reserve`], the rules per call in pool.rs "Space"); [`COMMIT_RESERVE`]
//! metadata blocks are reserved at all times, for the commit's own writes. Reservations are
//! kept as a [`Need`] with separate logical counts for DUP metadata, SINGLE file data
//! and DUP file data. A commit draws on them: `drawn` counts what it allocated
//! (less what it freed at once), and once its root is durable everything is given back but the
//! next commit's reserve ([`Alloc::reset_reserved`]). Every allocation is a commit's.
//!
//! Whether a reservation `r` (what is reserved, less what the commit being written has drawn)
//! fits, in logical blocks, with `cb` the chunk size ([`Alloc::left`]):
//! - `places` = the whole chunk places of the device room (free extents are on the chunk
//!   grid); two fewer when the SYSTEM chunks have less than [`COMMIT_RESERVE`] free (the chunk
//!   tree may need a new one);
//! - each class needs ceil((reserved − free in matching chunks)⁺ / cb) new chunks;
//! - SYSTEM and META and DUP data each cost two places per chunk, SINGLE data one.
//!   The room of one class counts the places left after satisfying both other classes.
//!   Data goes first and leaves at least two places for metadata when placing a chunk.
//! - `r` fits when each kind's room holds it. Free DATA blocks never count for metadata, nor
//!   free META or SYSTEM blocks for data, and SYSTEM blocks not for metadata either (the chunk
//!   tree's writes are counted as metadata all the same: the count errs on the safe side).
//!
//! A `Normal` reservation is refused if what is left of the room of a kind it needs would be
//! under the margin; a `Freeing` one (an unlink, a cut, a rename over a name, a volume's
//! removal) only if it does not fit at all. Refused: `NoSpace`, nothing changed.
//!
//! A refusal also raises the **pressure** of each kind that is short of room even with nothing
//! reserved but the next commit's reserve (what the calls since the last commit hold comes back at
//! that commit by itself) and that has blocks pending release ([`Alloc::take_pressure`]): the next
//! commit shortens the keep (pool.rs "Pressure", R18). That is all on an ordinary pool.
//!
//! A pool that **gives history for room** ([`Alloc::give_history_for_room`]; only a Kura export
//! destination opts in, KuraFS 6K-4b) is pressed in two more cases. When no short kind has blocks
//! pending but the call (`Normal` or `Freeing`) would fit with what a keep shortened to the four
//! newest roots frees ([`Alloc::freed`] up to `keep_floor`: a chunk whose every block is pending
//! comes back as places, the rest add to their chunk's kind), the kinds holding those blocks are
//! pressed instead: the kinds share the unplaced chunk places, so metadata pending release can
//! hold the room of file data, and a deleted SINGLE file's chunks the room of DUP data. And its
//! writer can press at will (`Pool::press_keep`, through [`Alloc::press`]).
//!
//! # Room
//!
//! [`Alloc::room_for`] answers, for a caller that plans (the export destination), the most one
//! `Normal` call could take of one kind of file data, and of metadata, in logical blocks. It
//! asks the reservation rule itself ([`Alloc::short`], binary search): with what the last
//! commit holds ([`Alloc::settle`]) and the file data the calls since then reserved set aside
//! (their metadata reservations come back at the next commit by themselves), the margin and
//! every kind's floor kept, and as it would be with the blocks pending release at or below the
//! floor commit `floor` free ([`Alloc::freed`]: what a keep shortened under pressure frees,
//! pool.rs "Pressure"). A data call carries the metadata its pages need (pool.rs "Space") and
//! `keep_meta` metadata blocks besides: the kinds share the unplaced chunk places, and a
//! caller that will need metadata after the data (the next calls, a record) gets a data room
//! that leaves it. The room moves as the pool's metadata grows; it is an answer for now.
//!
//! A whole window of file data is written as one BIG extent only if [`Alloc::big_fits_for`]: a
//! DATA chunk has the run, or a new DATA chunk leaves room for what is still reserved. Else its
//! pages go one block each (data.rs): fragmented DATA chunks never take a place the reserved
//! metadata counts on.
//!
//! [`Alloc`] owns the [`ChunkMap`], so a chunk has a bit vector exactly while the map holds it.
//!
//! For the pool's commit (Task 5, pool.rs "Free space on disk"): while logging is on, every
//! allocation is logged; [`Alloc::masked_bitmap`] is a chunk's vector without the logged
//! extents, [`Alloc::free_now`] frees a logged extent replaced before any root saw it, and
//! [`Alloc::mark_used`] marks what an open finds reachable.
//!
//! A pending extent released with [`Alloc::release_wipe`] (a service volume's block, Task 6) is
//! marked to be wiped: the pool zeroes every copy, and flushes, before it calls `make_free`.
//!
//! A chunk **held** ([`Alloc::hold`], R25: its bitmap did not read at open and the trees could
//! not all be read to rebuild it) has every bit set: nothing is allocated from it, nothing is
//! made free in it (its pending extents stay pending), and it is never a change, so no commit
//! writes its bitmap (the page on disk stays the one that did not read, for a later open to
//! read or rebuild). [`Alloc::replace_bits`] lets it go.

use crate::chunks::{Chunk, ChunkKind, ChunkMap};
use crate::format::{PROFILE_DUP, PTR_BLOCKS_MAX, STAGE6};
use crate::{DamageKind, Error};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

/// Why blocks are reserved or allocated: `Freeing` may use the margin, `Normal` may not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Normal,
    Freeing,
}

/// Two fully split paths with a new root and descriptor each. For
/// deeper directory edits volume_need additionally budgets four paths.
pub const RESERVE_PER_OP: u64 = 2 * (2 * crate::format::MAX_HEIGHT as u64 + 2);
/// Four pairs of paths for pool, chunk, pending and background metadata.
/// Reserve changed bitmap pages and range batches separately.
pub(crate) const COMMIT_RESERVE: u64 = 8 * crate::format::MAX_HEIGHT as u64;
/// Extents let go per metadata block a call reserves for its pending lists (decision 6): a
/// `TY_PENDING` value holds 85, and tree growth makes 100 a safe divisor.
pub(crate) const EXTENTS_PER_META: u64 = 100;
/// Newly dirty pages per metadata block a call reserves for them: each becomes at most one
/// `TY_EXTENT` item (117 bytes with its head) and lets go of at most one extent (12 bytes of a
/// pending list); leaves split about half full (2 032 bytes) hold 15 such pages.
pub(crate) const PAGES_PER_META: u64 = 15;

/// Blocks set aside for the next commit, by kind: metadata (META and SYSTEM chunks, DUP) and
/// SINGLE file data and DUP file data. All three are logical blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Need {
    pub(crate) meta: u64,
    pub(crate) data: u64,
    pub(crate) dup: u64,
}

impl Need {
    /// What a call reserves that newly dirties `pages` pages and lets go of `extents` extents in
    /// the commit: [`RESERVE_PER_OP`] metadata blocks, one more for every [`PAGES_PER_META`]
    /// pages and every [`EXTENTS_PER_META`] extents (rounded up), and a data block per page.
    pub(crate) fn call(pages: u64, extents: u64) -> Need {
        Need {
            meta: RESERVE_PER_OP
                .saturating_add(pages.div_ceil(PAGES_PER_META))
                .saturating_add(extents.div_ceil(EXTENTS_PER_META)),
            data: pages,
            dup: 0,
        }
    }

    fn plus(self, other: Need) -> Option<Need> {
        Some(Need {
            meta: self.meta.checked_add(other.meta)?,
            data: self.data.checked_add(other.data)?,
            dup: self.dup.checked_add(other.dup)?,
        })
    }
}

/// What the commit holds at all times (decision 4).
const HELD: Need = Need {
    meta: COMMIT_RESERVE,
    data: 0,
    dup: 0,
};

/// The margin, in blocks, for a data region of `data_region_blocks`:
/// `max(64, min(3 % of the region, 1 << 20))`.
pub(crate) fn margin_for(data_region_blocks: u64) -> u64 {
    (data_region_blocks.saturating_mul(3) / 100).clamp(64, 1 << 20)
}

/// One chunk's allocation state.
#[derive(Debug, Clone)]
struct Space {
    kind: ChunkKind,
    /// 1 bit per block, 1 = allocated (pending included).
    bits: Vec<u8>,
    /// Set bits.
    used: u64,
    /// Blocks of this chunk in the pending set.
    pending: u64,
    /// Where the next search starts (just after the last allocation).
    hint: u64,
}

impl Space {
    fn new(kind: ChunkKind, chunk_blocks: u64) -> Space {
        Space {
            kind,
            bits: vec![0; bitmap_bytes(chunk_blocks)],
            used: 0,
            pending: 0,
            hint: 0,
        }
    }

    fn get(&self, b: u64) -> bool {
        self.bits
            .get(byte(b))
            .is_some_and(|&x| x & (1 << (b % 8)) != 0)
    }

    fn put(&mut self, b: u64, on: bool) {
        if let Some(x) = self.bits.get_mut(byte(b)) {
            if on {
                *x |= 1 << (b % 8);
            } else {
                *x &= !(1 << (b % 8));
            }
        }
    }

    fn all(&self, off: u64, n: u64, on: bool) -> bool {
        (off..off + n).all(|b| self.get(b) == on)
    }

    /// The first offset of a run of `n` clear bits below `end`, searched from `from`.
    fn run_from(&self, from: u64, end: u64, n: u64) -> Option<u64> {
        let mut start = from;
        let mut b = from;
        while b < end {
            if b.is_multiple_of(8) && self.bits.get(byte(b)) == Some(&0xFF) {
                b += 8;
                start = b;
                continue;
            }
            if self.get(b) {
                start = b + 1;
            } else if b + 1 - start == n {
                return Some(start);
            }
            b += 1;
        }
        None
    }

    /// A run of `n` free blocks: from the hint on, else from the start.
    fn find(&self, n: u64, chunk_blocks: u64) -> Option<u64> {
        self.run_from(self.hint, chunk_blocks, n)
            .or_else(|| self.run_from(0, chunk_blocks, n))
    }
}

fn byte(b: u64) -> usize {
    usize::try_from(b / 8).unwrap_or(usize::MAX)
}

fn bitmap_bytes(chunk_blocks: u64) -> usize {
    usize::try_from(chunk_blocks / 8).unwrap_or(0)
}

/// The pool's chunks and the allocation state of each.
#[derive(Debug, Clone)]
pub(crate) struct Alloc {
    map: ChunkMap,
    /// Only true in an isolated replacement trial. Ordinary reservations,
    /// freeing and reopened pools must never spend the recovery budget.
    emergency: bool,
    meta_floor: u64,
    system: u64,
    guarantees: u64,
    spaces: BTreeMap<u64, Space>,
    /// The pending set: `(freed_in, addr) -> blocks`.
    pending: BTreeMap<(u64, u64), u16>,
    /// The same extents by address: `addr -> (blocks, freed_in)`.
    pending_at: BTreeMap<u64, (u16, u64)>,
    /// The pending extents (by address) whose every copy is overwritten with zeros before they
    /// are made free: a service volume's blocks (Task 6).
    /// One volatile flag per pending wipe records whether quarantine
    /// already queued a warning this mount. Release removes both together.
    wipe: BTreeMap<u64, bool>,
    /// Chunks whose bit vector changed, or that were made or given back, since the last
    /// [`Alloc::take_changed`].
    changed: BTreeSet<u64>,
    /// Chunks held fully used (module header, R25).
    held: BTreeSet<u64>,
    /// While on, every allocation is logged (the pool turns it on for a commit's metadata
    /// phase: its bitmaps, pool tree and chunk tree).
    logging: bool,
    /// The logged allocations still allocated, `addr -> blocks`: what the commit being written
    /// has allocated for its own metadata. [`Alloc::masked_bitmap`] leaves them out.
    log: BTreeMap<u64, u16>,
    /// Blocks set aside for the next commit (module header): [`COMMIT_RESERVE`] at all times,
    /// plus what each call since the last commit reserved.
    reserved: Need,
    /// The kinds a refused reservation found short of room while blocks of that kind were
    /// pending (R18): the next commit shortens the keep ([`Alloc::take_pressure`]).
    pressure: Kinds,
    refused: bool,
    /// What a commit itself holds once it is done: `reserved` after its own reservations (the
    /// bitmap pages the next commit rewrites, R32), `None` until a commit settles it
    /// ([`Alloc::settle`]); the room leaves it out (module header "Room").
    settled: Option<Need>,
    /// Whether the pool gives saved history for room ([`Alloc::give_history_for_room`]): only
    /// a Kura export destination opts in; every other pool keeps R18's pressure alone.
    room_first: bool,
    /// The newest commit a keep shortened to the four newest roots would release up to, as of
    /// the last commit or open (`None`: no shortening releases anything, or the ring is
    /// blind); fed by [`Alloc::settle`], used only when `room_first`.
    keep_floor: Option<u64>,
    /// Blocks allocated since the last commit (less those freed at once), by kind: what the
    /// commit being written has drawn on `reserved`. Every allocation is a commit's.
    drawn: Need,
    batch: bool,
    /// Tests: the most `drawn` came to in the commit being written, and the commits whose
    /// `drawn` went past what was reserved.
    #[cfg(test)]
    peak: Need,
    #[cfg(test)]
    overruns: u64,
    /// Tests: what restores reserved and drew.
    #[cfg(test)]
    pub(crate) restore: RestoreProbe,
}

/// Tests: how a restore made room for its metadata (recovery.rs "Room").
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RestoreProbe {
    /// Use the rule from before the ceiling counted bytes, to compare with.
    pub(crate) old_rule: bool,
    /// A ceiling to set in place of the job's own.
    pub(crate) ceiling: Option<u64>,
    /// Whether the last job ran under the bound, and not under an estimate or call by call.
    pub(crate) bound: bool,
    /// The most the last commit drew, and what was reserved for it.
    pub(crate) spent: (Need, Need),
}

/// A flag for each kind: metadata, data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Kinds {
    pub(crate) meta: bool,
    pub(crate) data: bool,
}

/// What a shortened keep would free ([`Alloc::freed`]).
#[derive(Default)]
struct Freed {
    /// Blocks in chunks that stay, by kind.
    free: Need,
    /// Places of chunks that come back whole.
    places: u64,
    /// Whether any of it is metadata, and any file data.
    meta: bool,
    data: bool,
}

/// Keep the profile of a shortage until matching pending blocks have been
/// found. Only then combine both data flags for the retention policy.
struct Short {
    meta: bool,
    data: bool,
    dup: bool,
}

impl Short {
    fn any(&self) -> bool {
        self.meta || self.data || self.dup
    }
}

/// The free blocks inside each kind's chunks.
struct Free {
    meta: u64,
    data: u64,
    dup: u64,
    system: u64,
}

impl Alloc {
    /// Every chunk of `map` with nothing allocated, and the commit's reserve held.
    pub(crate) fn new(map: ChunkMap) -> Alloc {
        let cb = map.chunk_blocks();
        let spaces = map
            .iter()
            .map(|c| (c.index, Space::new(c.kind, cb)))
            .collect();
        Alloc {
            map,
            meta_floor: 0,
            system: 0,
            guarantees: 0,
            spaces,
            pending: BTreeMap::new(),
            pending_at: BTreeMap::new(),
            wipe: BTreeMap::new(),
            changed: BTreeSet::new(),
            held: BTreeSet::new(),
            emergency: false,
            logging: false,
            log: BTreeMap::new(),
            reserved: HELD,
            pressure: Kinds::default(),
            refused: false,
            settled: None,
            room_first: false,
            keep_floor: None,
            drawn: Need::default(),
            batch: false,
            #[cfg(test)]
            peak: Need::default(),
            #[cfg(test)]
            overruns: 0,
            #[cfg(test)]
            restore: RestoreProbe::default(),
        }
    }

    fn usable_for_placement(&self, index: u64) -> bool {
        if self.map.retired(index) {
            return false;
        }
        !STAGE6
            || self.map.get(index).is_some_and(|c| {
                c.kind == ChunkKind::System || self.map.is_claim(c) == self.emergency
            })
    }

    /// The caller discards the entire overlay on refusal. Reuse an existing
    /// claim only for the same kind and never once its stripes are retired.
    pub(crate) fn begin_emergency(&mut self, data: ChunkKind) -> Result<(), Error> {
        if self.emergency || !STAGE6 || self.map.ledger().exclusions.is_empty() || !data.is_data() {
            return Err(Error::ReadOnly);
        }
        for kind in [data, ChunkKind::Meta] {
            if let Some(old) = self
                .map
                .iter()
                .find(|c| c.kind == kind && self.map.is_claim(c))
                .copied()
            {
                if self.map.retired(old.index) {
                    return Err(Error::NoSpace);
                }
                continue;
            }
            let c = self.map.claim(kind)?;
            self.add_chunk(c).map_err(|_| Error::Invalid)?;
            self.changed.insert(c.index);
        }
        self.emergency = true;
        Ok(())
    }

    pub(crate) fn end_emergency(&mut self) {
        self.emergency = false;
    }

    pub(crate) fn using_emergency(&self) -> bool {
        self.emergency
    }

    pub(crate) fn chunks(&self) -> &ChunkMap {
        &self.map
    }

    /// Adds a chunk read from disk (the chunk tree), with nothing allocated; `Decode` when the
    /// map refuses it ([`ChunkMap::insert`]). Not a change: the chunk is already on disk.
    pub(crate) fn add_chunk(&mut self, chunk: Chunk) -> Result<(), DamageKind> {
        self.map.insert(chunk)?;
        self.spaces
            .insert(chunk.index, Space::new(chunk.kind, self.map.chunk_blocks()));
        Ok(())
    }

    /// Makes a chunk of `kind` where [`ChunkMap::place`] puts it; returns its index. The
    /// margin is the caller's ([`Alloc::alloc`] checks it).
    pub(crate) fn new_chunk(&mut self, kind: ChunkKind) -> Result<u64, Error> {
        if self.emergency {
            return Err(Error::NoSpace);
        }
        let chunk = self.map.place(kind)?;
        self.map.insert(chunk).map_err(|_| Error::NoSpace)?;
        self.spaces
            .insert(chunk.index, Space::new(kind, self.map.chunk_blocks()));
        self.changed.insert(chunk.index);
        Ok(chunk.index)
    }

    /// Allocates `blocks` (1..=32, else `Invalid`) contiguous blocks in a chunk of `kind`: the
    /// first chunk with room, else a new one. `NoSpace` when there is no room, or when a
    /// `Normal` allocation would leave less than the margin free.
    pub(crate) fn alloc(
        &mut self,
        kind: ChunkKind,
        blocks: u16,
        purpose: Purpose,
    ) -> Result<u64, Error> {
        if blocks == 0 || blocks > PTR_BLOCKS_MAX {
            return Err(Error::Invalid);
        }
        let n = u64::from(blocks);
        // A recovery claim must leave the *next* SYSTEM publication in
        // existing chunks. Otherwise its successor could consume the two
        // ordinary places needed for a freeing reservation.
        if self.emergency
            && kind == ChunkKind::System
            && self.free_by_kind().system < COMMIT_RESERVE + n
        {
            return Err(Error::NoSpace);
        }
        // Enforce the batch ceiling before changing any allocation bitmap.
        if self.batch {
            let (drawn, reserved) = match kind {
                ChunkKind::Data => (self.drawn.data, self.reserved.data),
                ChunkKind::DataDup => (self.drawn.dup, self.reserved.dup),
                _ => (self.drawn.meta, self.reserved.meta),
            };
            if drawn.saturating_add(n) > reserved {
                return Err(Error::NoSpace);
            }
        }
        let cb = self.map.chunk_blocks();
        let floor = match purpose {
            Purpose::Normal => self.margin(),
            Purpose::Freeing => 0,
        };
        let free = self.free_blocks();
        let found = self
            .spaces
            .iter()
            .filter(|(index, s)| {
                s.kind == kind && s.used + n <= cb && self.usable_for_placement(**index)
            })
            .find_map(|(&index, s)| s.find(n, cb).map(|off| (index, off)));
        let (index, off) = match found {
            Some(at) => {
                if free.checked_sub(n).is_none_or(|left| left < floor) {
                    return Err(Error::NoSpace);
                }
                at
            }
            None => {
                // A DUP chunk takes its blocks twice from the device.
                let extra = if kind.profile() == PROFILE_DUP { cb } else { 0 };
                if free.checked_sub(n + extra).is_none_or(|left| left < floor) {
                    return Err(Error::NoSpace);
                }
                (self.new_chunk(kind)?, 0)
            }
        };
        let space = self.spaces.get_mut(&index).ok_or(Error::Invalid)?;
        for b in off..off + n {
            space.put(b, true);
        }
        space.used += n;
        space.hint = (off + n) % cb;
        self.changed.insert(index);
        let addr = index * cb + off;
        if self.logging {
            self.log.insert(addr, blocks);
        }
        self.draw(kind, n, true);
        Ok(addr)
    }

    /// Counts `n` blocks of a `kind` chunk allocated (`taken`) or freed at once.
    fn draw(&mut self, kind: ChunkKind, n: u64, taken: bool) {
        let count = match kind {
            ChunkKind::Data => &mut self.drawn.data,
            ChunkKind::DataDup => &mut self.drawn.dup,
            ChunkKind::Meta | ChunkKind::System => &mut self.drawn.meta,
        };
        *count = if taken {
            count.saturating_add(n)
        } else {
            count.saturating_sub(n)
        };
        #[cfg(test)]
        {
            self.peak.meta = self.peak.meta.max(self.drawn.meta);
            self.peak.data = self.peak.data.max(self.drawn.data);
            self.peak.dup = self.peak.dup.max(self.drawn.dup);
        }
    }

    /// Takes back an allocation nothing points to yet (a write that failed).
    pub(crate) fn undo_alloc(&mut self, addr: u64, blocks: u16) {
        let Ok((index, off, n)) = self.split(addr, blocks) else {
            return;
        };
        if self.overlaps_pending(addr, n) {
            return;
        }
        if let Some(space) = self.spaces.get_mut(&index)
            && space.all(off, n, true)
        {
            for b in off..off + n {
                space.put(b, false);
            }
            space.used = space.used.saturating_sub(n);
            let kind = space.kind;
            self.changed.insert(index);
            self.unlog(addr, blocks);
            self.draw(kind, n, false);
        }
    }

    /// Chunk index, offset and block count of an extent inside one chunk of the map.
    fn split(&self, addr: u64, blocks: u16) -> Result<(u64, u64, u64), Error> {
        self.map.locate(addr, blocks).map_err(|_| Error::Invalid)?;
        let cb = self.map.chunk_blocks();
        Ok((addr / cb, addr % cb, u64::from(blocks)))
    }

    /// Whether any of `addr..addr + n` is pending. Pending extents never overlap, so only the
    /// last one starting before `addr + n` can.
    fn overlaps_pending(&self, addr: u64, n: u64) -> bool {
        let end = addr.saturating_add(n);
        self.pending_at
            .range(..end)
            .next_back()
            .is_some_and(|(&a, &(b, _))| a.saturating_add(u64::from(b)) > addr)
    }

    /// Marks an allocated extent pending: replaced in commit `freed_in`, still allocated until
    /// [`Alloc::make_free`]. `Invalid` (a caller's bug) unless every block is allocated and
    /// none is pending already.
    pub(crate) fn release(&mut self, addr: u64, blocks: u16, freed_in: u64) -> Result<(), Error> {
        let (index, ..) = self.split(addr, blocks)?;
        self.release_kind(addr, blocks).ok_or(Error::Invalid)?;
        let (_, _, n) = self.split(addr, blocks)?;
        self.pending.insert((freed_in, addr), blocks);
        self.pending_at.insert(addr, (blocks, freed_in));
        if let Some(space) = self.spaces.get_mut(&index) {
            space.pending += n;
        }
        Ok(())
    }

    /// The one predicate of [`Alloc::release`]: the kind of the chunk that holds
    /// `addr..addr + blocks` if it is one extent of one chunk, every block allocated and none
    /// pending; `None` if `release` would refuse it.
    pub(crate) fn release_kind(&self, addr: u64, blocks: u16) -> Option<ChunkKind> {
        let (index, off, n) = self.split(addr, blocks).ok()?;
        let s = self.spaces.get(&index)?;
        (s.all(off, n, true) && !self.overlaps_pending(addr, n)).then_some(s.kind)
    }

    /// Whether [`Alloc::release`] would take `addr..addr + blocks` out of a `kind` chunk
    /// ([`Alloc::release_kind`]). File data is released without being read; a pointer that
    /// fails this is not released.
    pub(crate) fn releasable(&self, kind: ChunkKind, addr: u64, blocks: u16) -> bool {
        self.release_kind(addr, blocks).is_some_and(|actual| {
            actual == kind || (kind == ChunkKind::Data && actual == ChunkKind::DataDup)
        })
    }

    /// [`Alloc::release`], and the extent is to be wiped (every copy zeroed) before it is made
    /// free.
    pub(crate) fn release_wipe(
        &mut self,
        addr: u64,
        blocks: u16,
        freed_in: u64,
    ) -> Result<(), Error> {
        self.release(addr, blocks, freed_in)?;
        self.wipe.insert(addr, false);
        Ok(())
    }

    /// Whether the pending extent at `addr` is to be wiped before it is made free.
    pub(crate) fn wipes(&self, addr: u64) -> bool {
        self.wipe.contains_key(&addr)
    }

    /// Only call after a ledger exclusion blocked this pending wipe.
    /// The caller still reports an unexpected missing entry.
    pub(crate) fn mark_blocked_wipe_warned(&mut self, addr: u64) -> bool {
        self.wipe
            .get_mut(&addr)
            .is_none_or(|warned| !core::mem::replace(warned, true))
    }

    pub(crate) fn blocked_wipe_warned(&self, addr: u64) -> bool {
        self.wipe.get(&addr) == Some(&true)
    }

    /// Frees a pending extent for reuse. `Invalid` (a caller's bug) unless `addr..addr +
    /// blocks` is exactly one pending extent, of a chunk not held (R25).
    pub(crate) fn make_free(&mut self, addr: u64, blocks: u16) -> Result<(), Error> {
        let (index, off, n) = self.split(addr, blocks)?;
        if self.held.contains(&index) {
            return Err(Error::Invalid);
        }
        let freed_in = match self.pending_at.get(&addr) {
            Some(&(b, freed_in)) if b == blocks => freed_in,
            _ => return Err(Error::Invalid),
        };
        let space = self.spaces.get_mut(&index).ok_or(Error::Invalid)?;
        self.pending_at.remove(&addr);
        self.pending.remove(&(freed_in, addr));
        self.wipe.remove(&addr);
        for b in off..off + n {
            space.put(b, false);
        }
        space.used = space.used.saturating_sub(n);
        space.pending = space.pending.saturating_sub(n);
        self.changed.insert(index);
        Ok(())
    }

    /// Frees an allocated extent that no root has seen: one the commit being written allocated
    /// and has replaced already. `Invalid` (a caller's bug) unless every block is allocated and
    /// none is pending.
    pub(crate) fn free_now(&mut self, addr: u64, blocks: u16) -> Result<(), Error> {
        let (index, off, n) = self.split(addr, blocks)?;
        if self.overlaps_pending(addr, n) {
            return Err(Error::Invalid);
        }
        let space = self.spaces.get_mut(&index).ok_or(Error::Invalid)?;
        if !space.all(off, n, true) {
            return Err(Error::Invalid);
        }
        for b in off..off + n {
            space.put(b, false);
        }
        space.used = space.used.saturating_sub(n);
        let kind = space.kind;
        self.changed.insert(index);
        self.unlog(addr, blocks);
        self.draw(kind, n, false);
        Ok(())
    }

    /// Marks an extent allocated: a block the newest root reaches, found when a pool is opened.
    /// Blocks already allocated stay so; a chunk whose bit vector changes is a change. `Invalid`
    /// for an extent the map cannot place.
    pub(crate) fn mark_used(&mut self, addr: u64, blocks: u16) -> Result<(), Error> {
        let (index, off, n) = self.split(addr, blocks)?;
        let space = self.spaces.get_mut(&index).ok_or(Error::Invalid)?;
        let mut flipped = false;
        for b in off..off + n {
            if !space.get(b) {
                space.put(b, true);
                space.used += 1;
                flipped = true;
            }
        }
        if flipped {
            self.changed.insert(index);
        }
        Ok(())
    }

    /// Turns the log of allocations on or off; what it holds stays.
    pub(crate) fn set_logging(&mut self, on: bool) {
        self.logging = on;
    }

    /// Forgets the logged allocations (the commit that made them is durable).
    pub(crate) fn clear_log(&mut self) {
        self.log.clear();
    }

    /// Whether exactly `addr..addr + blocks` is a logged allocation.
    pub(crate) fn is_logged(&self, addr: u64, blocks: u16) -> bool {
        self.log.get(&addr) == Some(&blocks)
    }

    fn unlog(&mut self, addr: u64, blocks: u16) {
        if self.is_logged(addr, blocks) {
            self.log.remove(&addr);
        }
    }

    /// Chunk `index`'s bit vector without the logged allocations: the chunk's allocation as it
    /// stood before the commit being written started on its own metadata.
    pub(crate) fn masked_bitmap(&self, index: u64) -> Option<Vec<u8>> {
        let space = self.spaces.get(&index)?;
        let mut bits = space.bits.clone();
        let cb = self.map.chunk_blocks();
        let lo = index.checked_mul(cb)?;
        let hi = lo.checked_add(cb)?;
        for (&addr, &blocks) in self.log.range(lo..hi) {
            let off = addr - lo;
            for b in off..off.saturating_add(u64::from(blocks)).min(cb) {
                if let Some(x) = bits.get_mut(byte(b)) {
                    *x &= !(1 << (b % 8));
                }
            }
        }
        Some(bits)
    }

    /// Unallocated blocks inside chunks plus the data region's blocks no chunk uses.
    pub(crate) fn free_blocks(&self) -> u64 {
        let cb = self.map.chunk_blocks();
        let in_chunks: u64 = self
            .spaces
            .iter()
            .filter(|(index, _)| self.usable_for_placement(**index))
            .map(|(_, s)| cb.saturating_sub(s.used))
            .sum();
        if self.emergency {
            in_chunks
        } else {
            in_chunks + self.map.device_free()
        }
    }

    /// Capacity reports physical bytes. A free DUP position occupies two
    /// blocks, even though it admits only one logical block of new data.
    pub(crate) fn physical_free(&self) -> u64 {
        self.physical_space(false)
    }

    pub(crate) fn raw_physical_free(&self) -> u64 {
        self.physical_space(true)
    }

    fn physical_space(&self, raw: bool) -> u64 {
        let cb = self.map.chunk_blocks();
        let device = if raw {
            self.map.raw_device_free()
        } else {
            self.map.device_free()
        };
        device
            + self
                .spaces
                .iter()
                .filter(|(index, _)| {
                    !self.map.claimed(**index) && (raw || !self.map.retired(**index))
                })
                .map(|(_, s)| {
                    let copies = if s.kind.profile() == PROFILE_DUP {
                        2
                    } else {
                        1
                    };
                    (cb - s.used) * copies
                })
                .sum::<u64>()
    }

    /// The free blocks only `Freeing` allocations may take.
    pub(crate) fn margin(&self) -> u64 {
        margin_for(self.map.gross_region_blocks())
    }

    /// What is reserved for the next commit: [`COMMIT_RESERVE`] metadata blocks and what the
    /// calls since the last commit reserved.
    // For the tests and Task 9's check (the calls go through `reserve`).
    pub(crate) fn reserved(&self) -> Need {
        self.reserved
    }

    /// Keep a full shared transfer possible even on a minimum-size pool.
    pub(crate) fn shared_floor(&mut self) {
        self.meta_floor = crate::snapshot::SHARED_STEP_META;
    }

    pub(crate) fn system_blocks(&self) -> u64 {
        self.system
    }
    pub(crate) fn meta_margin(&self) -> u64 {
        self.margin().max(self.meta_floor)
    }
    pub(crate) fn protect(&mut self, blocks: u64) {
        self.system = self.map.gross_region_blocks().div_ceil(50);
        self.guarantees = blocks;
    }
    pub(crate) fn can_protect(&self, pledged: u64, unspent: u64, need: Need) -> bool {
        let floor = self.meta_margin().saturating_mul(2) + self.system + COMMIT_RESERVE * 2;
        if pledged.saturating_add(floor) > self.map.data_region_blocks() {
            return false;
        }
        let Some(r) = self.reserved.plus(need) else {
            return false;
        };
        let Some(room) = self.left(self.outstanding(r), None) else {
            return false;
        };
        self.protects_room(room, unspent.saturating_add(self.system))
    }

    fn protects_room(&self, room: Need, other: u64) -> bool {
        room.meta >= self.meta_margin().saturating_add(other.div_ceil(2))
            && room.data >= self.margin().saturating_add(other)
            && (!STAGE6 || room.dup >= self.margin().saturating_add(other.div_ceil(2)))
    }
    pub(crate) fn reserve_for(
        &mut self,
        need: Need,
        purpose: Purpose,
        own: u64,
        system: bool,
    ) -> Result<(), Error> {
        let saved = (self.guarantees, self.system);
        self.guarantees = self.guarantees.saturating_sub(own);
        if system {
            self.system = 0;
        }
        let r = self.reserve(need, purpose);
        (self.guarantees, self.system) = saved;
        r
    }

    /// Check the commit reserve before opening a quarantined view for mutation.
    pub(crate) fn publication_room(&self) -> bool {
        self.map.ledger().exclusions.is_empty() || self.left(HELD, None).is_some()
    }

    pub(crate) fn fits_normal(&self, need: Need) -> bool {
        let Some(total) = self.reserved.plus(need) else {
            return false;
        };
        let short = self.short(self.outstanding(total), need, Purpose::Normal);
        !short.any()
    }

    /// Sets aside `need` for the next commit (module header "Reservations"): `NoSpace`, with
    /// nothing changed, when it does not fit next to what is reserved already, or when a
    /// `Normal` reservation would leave less than the margin of a kind it needs. A refusal that
    /// the next commit's fresh start would not cure (the room itself is short, not taken by
    /// this commit's other calls) raises the pressure of each short kind with pending blocks
    /// (module header "Pressure").
    pub(crate) fn take_refusal(&mut self) -> bool {
        core::mem::take(&mut self.refused)
    }

    pub(crate) fn reserve(&mut self, need: Need, purpose: Purpose) -> Result<(), Error> {
        self.reserve_as(need, purpose, true)
    }

    /// [`Alloc::reserve`] that never raises the pressure when refused: for the bitmaps the
    /// check and the rebuilds rewrite, a cache whose writes may wait (R24); a refusal there
    /// must not cost kept roots.
    pub(crate) fn reserve_quiet(&mut self, need: Need, purpose: Purpose) -> Result<(), Error> {
        self.reserve_as(need, purpose, false)
    }

    fn reserve_as(&mut self, need: Need, purpose: Purpose, press: bool) -> Result<(), Error> {
        let total = self.reserved.plus(need).ok_or(Error::NoSpace)?;
        let short = self.short(self.outstanding(total), need, purpose);
        if short.any() {
            if press {
                self.refused = true;
                let fresh = HELD.plus(need).map_or(
                    Short {
                        meta: true,
                        data: true,
                        dup: true,
                    },
                    |r| self.short(r, need, purpose),
                );
                self.pressure.meta |= fresh.meta && self.pending_in(ChunkKind::Meta) > 0;
                self.pressure.data |= (fresh.data && self.pending_in(ChunkKind::Data) > 0)
                    || (fresh.dup && self.pending_in(ChunkKind::DataDup) > 0);
                // On a pool that gives history for room (an export disk only): the kinds share
                // the unplaced chunk places, so blocks of one kind pending release can hold
                // another kind's room; when the call would fit with what a shortened keep
                // frees, the kinds holding those blocks are pressed (module header).
                if self.room_first && fresh.any() && !self.pressure.meta && !self.pressure.data {
                    let f = self
                        .keep_floor
                        .map_or(Freed::default(), |fl| self.freed(fl));
                    let fits = HELD
                        .plus(need)
                        .is_some_and(|r| !self.short_with(r, need, purpose, &f).any());
                    self.pressure.meta |= fits && f.meta;
                    self.pressure.data |= fits && f.data;
                }
            }
            return Err(Error::NoSpace);
        }
        self.reserved = total;
        Ok(())
    }

    /// The kinds whose room does not hold `r` (outstanding, the call's `need` included), or for
    /// a `Normal` call would hold it with less than the margin left of a kind it needs.
    fn short(&self, r: Need, need: Need, purpose: Purpose) -> Short {
        self.short_with(r, need, purpose, &Freed::default())
    }

    /// [`Alloc::short`] as it would be with the blocks `freed` free.
    fn short_with(&self, r: Need, need: Need, purpose: Purpose, freed: &Freed) -> Short {
        let Some(room) = self.rooms_with(r, None, freed) else {
            return Short {
                dup: true,
                meta: true,
                data: true,
            };
        };
        let hold = if purpose == Purpose::Normal {
            self.system.saturating_add(self.guarantees)
        } else {
            0
        };
        // A protected writer can need a DUP pair even when the current
        // request is SINGLE. Check all profiles before taking their places.
        // A release can temporarily leave a class below its normal
        // floor. Don't reject unrelated writes into existing fragments
        // if they cannot consume that class's remaining capacity.
        let prior = if STAGE6 && hold != 0 {
            self.left(self.outstanding(self.reserved), None)
                .unwrap_or_default()
        } else {
            Need::default()
        };
        let floor = |requested, margin: u64, copies, available| {
            let full = margin.saturating_add(hold.div_ceil(copies));
            if purpose != Purpose::Normal {
                0
            } else if requested {
                full
            } else {
                full.min(available)
            }
        };
        Short {
            meta: room.meta
                < r.meta
                    .saturating_add(floor(need.meta > 0, self.meta_margin(), 2, prior.meta)),
            data: room.data
                < r.data
                    .saturating_add(floor(need.data > 0, self.margin(), 1, prior.data)),
            dup: room.dup
                < r.dup
                    .saturating_add(floor(need.dup > 0, self.margin(), 2, prior.dup)),
        }
    }

    /// Room for `Normal` calls (module header "Room"): `(metadata, file data of kind)`, in
    /// logical blocks. `kind` is `Data` or `DataDup` (anything else answers no data room);
    /// `floor` the commit at or below which a shortened keep frees what is pending; the data
    /// room is what is left with `keep_meta` metadata blocks kept besides.
    pub(crate) fn room_for(
        &self,
        kind: ChunkKind,
        floor: Option<u64>,
        keep_meta: u64,
    ) -> (u64, u64) {
        // The next commit's reserve and the dirty file data stay set aside; the calls' metadata
        // reservations come back at that commit.
        let base = Need {
            meta: self.settled.unwrap_or(HELD).meta.max(HELD.meta),
            data: self.reserved.data,
            dup: self.reserved.dup,
        };
        let freed = floor.map_or(Freed::default(), |f| self.freed(f));
        let fits = |need: Need| {
            base.plus(need).is_some_and(|r| {
                !self
                    .short_with(self.outstanding(r), need, Purpose::Normal, &freed)
                    .any()
            })
        };
        // The most `n` for which `need(n)` fits (it fits less as `n` grows).
        let most = |need: &dyn Fn(u64) -> Need| {
            let (mut lo, mut hi) = (0u64, self.map.gross_region_blocks().saturating_add(1));
            if !fits(need(0)) {
                return 0;
            }
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if fits(need(mid)) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        let meta = most(&|n| Need {
            meta: n,
            data: 0,
            dup: 0,
        });
        // One call writing `n` pages (pool.rs "Space": its metadata too), with `keep_meta`
        // metadata blocks kept for later calls.
        let call = |n: u64| {
            let c = Need::call(n, 0);
            Need {
                meta: c.meta.saturating_add(keep_meta),
                ..c
            }
        };
        let data = match kind {
            ChunkKind::Data => most(&call),
            ChunkKind::DataDup => most(&|n| Need {
                dup: n,
                data: 0,
                ..call(n)
            }),
            _ => 0,
        };
        (meta, data)
    }

    /// Reusable extents held by older rewind points alone. Already due
    /// releases and blocks requiring a wipe cannot support that diagnosis.
    pub(crate) fn rewind_blocks(&self, oldest: u64, floor: u64) -> Vec<(u64, u16)> {
        let cb = self.map.chunk_blocks();
        self.pending
            .range(..=(floor, u64::MAX))
            .filter(|&(&(commit, addr), _)| {
                commit > oldest
                    && !self.wipes(addr)
                    && !self.is_held(addr)
                    && self.usable_for_placement(addr / cb)
            })
            .map(|(&(_, addr), &blocks)| (addr, blocks))
            .collect()
    }

    /// What a keep shortened to `floor` would free: the blocks pending release in commits at
    /// or below it, in chunks usable for placement. A chunk whose every allocated block is
    /// among them comes back whole, as places (one for SINGLE data, two for the others), as
    /// [`Alloc::return_empty_chunks`] would return it: but for the last ordinary chunk of a
    /// metadata kind, which that keeps (its blocks add to the kind's free blocks instead), as
    /// do the blocks of every chunk not emptied.
    fn freed(&self, floor: u64) -> Freed {
        let cb = self.map.chunk_blocks();
        let mut by_chunk: BTreeMap<u64, u64> = BTreeMap::new();
        for (&(_, addr), &blocks) in self.pending.range(..=(floor, u64::MAX)) {
            let n = by_chunk.entry(addr / cb).or_default();
            *n = n.saturating_add(u64::from(blocks));
        }
        // The chunk return_empty_chunks would keep for each metadata kind: the highest-index
        // ordinary one emptied, when no ordinary chunk of the kind stays in use.
        let emptied = |index: &u64| {
            self.spaces
                .get(index)
                .is_some_and(|s| by_chunk.get(index).is_some_and(|&b| b >= s.used))
        };
        let kept = |kind: ChunkKind| {
            let ordinary = || {
                self.map
                    .iter()
                    .filter(move |c| c.kind == kind && !self.map.is_claim(c))
            };
            if ordinary().any(|c| !emptied(&c.index)) {
                None
            } else {
                ordinary().map(|c| c.index).max()
            }
        };
        let keep = [kept(ChunkKind::Meta), kept(ChunkKind::System)];
        let mut f = Freed::default();
        for (index, blocks) in by_chunk.iter().map(|(&i, &b)| (i, b)) {
            let Some(s) = self.spaces.get(&index) else {
                continue;
            };
            if !self.usable_for_placement(index) {
                continue;
            }
            if s.kind.is_data() {
                f.data = true;
            } else {
                f.meta = true;
            }
            if blocks >= s.used && !keep.contains(&Some(index)) {
                f.places += if s.kind == ChunkKind::Data { 1 } else { 2 };
                continue;
            }
            let count = match s.kind {
                ChunkKind::Data => &mut f.free.data,
                ChunkKind::DataDup => &mut f.free.dup,
                ChunkKind::Meta | ChunkKind::System => &mut f.free.meta,
            };
            *count = count.saturating_add(blocks);
        }
        f
    }

    /// Whether a refused reservation raised the pressure since the last call (R18); clears it.
    pub(crate) fn take_pressure(&mut self) -> bool {
        let p = core::mem::take(&mut self.pressure);
        p.meta || p.data
    }

    /// Pending releases get the first chance to satisfy this refusal.
    pub(crate) fn pressure(&self) -> Kinds {
        self.pressure
    }

    /// Raises the metadata pressure as a refused reservation would: the next commit shortens
    /// the keep. For tests, and for `Pool::press_keep` on a pool that gives history for room.
    pub(crate) fn press(&mut self) {
        self.pressure.meta = true;
    }

    /// Opts the pool in to giving saved history for room (`Pool::give_history_for_room`):
    /// the pressure across kinds and `Pool::press_keep` (module header "Reservations").
    pub(crate) fn give_history_for_room(&mut self) {
        self.room_first = true;
    }

    /// Whether the pool gives saved history for room.
    pub(crate) fn room_first(&self) -> bool {
        self.room_first
    }

    /// Tests: each kind's room left beside what is reserved and not yet drawn (`None` when
    /// that does not fit), and the margin.
    #[cfg(test)]
    pub(crate) fn room(&self) -> (Option<Need>, u64) {
        (
            self.left(self.outstanding(self.reserved), None),
            self.margin(),
        )
    }

    /// Tests: the blocks pending release, metadata (META and SYSTEM) and data.
    #[cfg(test)]
    pub(crate) fn pending_by_kind(&self) -> Need {
        Need {
            meta: self.pending_in(ChunkKind::Meta),
            data: self.pending_in(ChunkKind::Data),
            dup: self.pending_in(ChunkKind::DataDup),
        }
    }

    /// Count only pending space the allocator could use after shortening
    /// history. In particular a retired chunk with a blocked service wipe
    /// stays charged but cannot justify dropping a single root.
    fn pending_in(&self, kind: ChunkKind) -> u64 {
        self.spaces
            .iter()
            .filter(|(index, s)| {
                s.pending != 0
                    && self.usable_for_placement(**index)
                    && (s.kind == kind || (!s.kind.is_data() && !kind.is_data()))
            })
            .map(|(_, s)| s.pending)
            .sum()
    }

    /// After a commit: every reservation it did not use is given back, and the next commit's
    /// reserve is taken again.
    pub(crate) fn cancel_management(&mut self, meta: u64) {
        self.reserved.meta -= meta;
    }
    pub(crate) fn start_batch(&mut self) {
        self.batch = true;
    }
    pub(crate) fn batching(&self) -> bool {
        self.batch
    }
    /// Records what the commit just done (or the open) holds (`settled`), and the newest
    /// commit a keep shortened to four roots releases up to (`keep_floor`): called once a
    /// commit's own reservations are made. Neither decides a reservation on an ordinary pool:
    /// `settled` feeds only the room ([`Alloc::room_for`]), `keep_floor` only the pressure of
    /// a pool that gives history for room.
    pub(crate) fn settle(&mut self, keep_floor: Option<u64>) {
        self.settled = Some(self.reserved);
        self.keep_floor = keep_floor;
    }

    pub(crate) fn reset_reserved(&mut self) {
        self.batch = false;
        #[cfg(test)]
        {
            if self.peak.meta > self.reserved.meta
                || self.peak.data > self.reserved.data
                || self.peak.dup > self.reserved.dup
            {
                self.overruns = self.overruns.saturating_add(1);
            }
            self.restore.spent = (self.peak, self.reserved);
            self.peak = Need::default();
        }
        self.reserved = HELD;
        self.drawn = Need::default();
    }

    /// Tests: the commits that drew more blocks of a kind than was reserved for them.
    #[cfg(test)]
    pub(crate) fn overruns(&self) -> u64 {
        self.overruns
    }

    #[cfg(test)]
    pub(crate) fn big_fits(&self, blocks: u16) -> bool {
        self.big_fits_for(ChunkKind::Data, blocks)
    }

    /// A BIG extent may consume the next place even when one-block
    /// allocations could use fragmented space. Before placing a fresh
    /// chunk, check outstanding reservations and protected capacity.
    pub(crate) fn big_fits_for(&self, kind: ChunkKind, blocks: u16) -> bool {
        if !kind.is_data() {
            return false;
        }
        let n = u64::from(blocks);
        let cb = self.map.chunk_blocks();
        let in_chunk = self.spaces.iter().any(|(&index, s)| {
            s.kind == kind
                && s.used + n <= cb
                && self.usable_for_placement(index)
                && s.find(n, cb).is_some()
        });
        if in_chunk {
            return true;
        }
        let hold = self.system.saturating_add(self.guarantees);
        self.map.place(kind).is_ok()
            && self
                .left(self.outstanding(self.reserved), Some(kind))
                .is_some_and(|room| !STAGE6 || hold == 0 || self.protects_room(room, hold))
    }

    /// What of `r` the commit being written has not drawn yet.
    fn outstanding(&self, r: Need) -> Need {
        Need {
            meta: r.meta.saturating_sub(self.drawn.meta),
            data: r.data.saturating_sub(self.drawn.data),
            dup: r.dup.saturating_sub(self.drawn.dup),
        }
    }

    /// The free blocks inside the chunks of each kind.
    fn free_by_kind(&self) -> Free {
        let cb = self.map.chunk_blocks();
        let mut free = Free {
            meta: 0,
            data: 0,
            dup: 0,
            system: 0,
        };
        for (&index, s) in &self.spaces {
            if !self.usable_for_placement(index) {
                continue;
            }
            let f = cb.saturating_sub(s.used);
            let count = match s.kind {
                ChunkKind::Meta => &mut free.meta,
                ChunkKind::Data => &mut free.data,
                ChunkKind::DataDup => &mut free.dup,
                ChunkKind::System => &mut free.system,
            };
            *count = count.saturating_add(f);
        }
        free
    }

    /// What would be left of each kind's room with `r` set aside (module header
    /// "Reservations"), with `made` the proposed new DATA chunk, if any;
    /// `None` when `r` does not fit.
    fn left(&self, r: Need, made: Option<ChunkKind>) -> Option<Need> {
        let room = self.rooms(r, made)?;
        Some(Need {
            meta: room.meta.checked_sub(r.meta)?,
            data: room.data.checked_sub(r.data)?,
            dup: room.dup.checked_sub(r.dup)?,
        })
    }

    /// Room per class, optionally after placing one new chunk for a BIG extent.
    /// Two physical places for DUP buy just one chunk of logical room.
    fn rooms(&self, r: Need, made: Option<ChunkKind>) -> Option<Need> {
        self.rooms_with(r, made, &Freed::default())
    }

    /// [`Alloc::rooms`] as it would be with the blocks `freed` free.
    fn rooms_with(&self, r: Need, made: Option<ChunkKind>, freed: &Freed) -> Option<Need> {
        let cb = self.map.chunk_blocks();
        let mut free = self.free_by_kind();
        free.meta = free.meta.saturating_add(freed.free.meta);
        free.data = free.data.saturating_add(freed.free.data);
        free.dup = free.dup.saturating_add(freed.free.dup);
        if self.emergency {
            // Neither ordinary margins nor an unplaced promise can fund
            // this trial. SYSTEM nodes must fit their existing chunks.
            if free.system < COMMIT_RESERVE || made.is_some() {
                return None;
            }
            return Some(Need {
                data: free.data,
                dup: free.dup,
                meta: free.meta,
            });
        }
        let mut places: u64 = self
            .map
            .free_extents()
            .iter()
            .map(|&(a, b)| (b - a) / cb)
            .sum::<u64>()
            .saturating_add(freed.places);
        match made {
            Some(ChunkKind::Data) => {
                free.data = free.data.checked_add(cb)?;
                places = places.checked_sub(1)?;
            }
            Some(ChunkKind::DataDup) => {
                free.dup = free.dup.checked_add(cb)?;
                places = places.checked_sub(2)?;
            }
            None => (),
            _ => return None,
        }
        // A SYSTEM chunk without a commit's room in it may need a successor (two places).
        if free.system < COMMIT_RESERVE {
            if !self.map.ledger().exclusions.is_empty() {
                // A retired SYSTEM chunk cannot host the next chunk tree.
                // Neither a META hole nor a single stripe can replace it.
                if self.map.count(ChunkKind::System) >= crate::format::BOOTSTRAP_MAX {
                    return None;
                }
                places = places.checked_sub(2)?;
            } else {
                places = places.saturating_sub(2);
            }
        }
        let new_meta = r.meta.saturating_sub(free.meta).div_ceil(cb);
        let new_data = r.data.saturating_sub(free.data).div_ceil(cb);
        let new_dup = r.dup.saturating_sub(free.dup).div_ceil(cb);
        let dup_places = new_dup.saturating_mul(2);
        let meta_places = places.saturating_sub(new_data).saturating_sub(dup_places);
        let data_places = places.saturating_sub(new_meta.saturating_mul(2).max(2));
        Some(Need {
            meta: free
                .meta
                .saturating_add((meta_places / 2).saturating_mul(cb)),
            data: free
                .data
                .saturating_add(data_places.saturating_sub(dup_places).saturating_mul(cb)),
            dup: if STAGE6 {
                free.dup
                    .saturating_add((data_places.saturating_sub(new_data) / 2).saturating_mul(cb))
            } else {
                0
            },
        })
    }

    /// Blocks pending release.
    pub(crate) fn pending_blocks(&self) -> u64 {
        self.spaces.values().map(|s| s.pending).sum()
    }

    pub(crate) fn pending_physical(&self) -> u64 {
        self.spaces
            .values()
            .map(|s| s.pending * if s.kind == ChunkKind::Data { 1 } else { 2 })
            .sum()
    }

    /// The pending set, `(freed_in, addr) -> blocks`, ordered by commit.
    pub(crate) fn pending(&self) -> &BTreeMap<(u64, u64), u16> {
        &self.pending
    }

    /// Chunk `index`'s bit vector (`chunk_blocks / 8` bytes, layout in the module header).
    // For the tests, and Task 9's check.
    pub(crate) fn bitmap(&self, index: u64) -> Option<&[u8]> {
        self.spaces.get(&index).map(|s| &s.bits[..])
    }

    /// Replaces chunk `index`'s bit vector with one read from disk. `Invalid` for a chunk the
    /// map does not hold, a length other than `chunk_blocks / 8`, or a chunk with pending
    /// blocks (load bitmaps before the pending lists). Not a change.
    pub(crate) fn load_bitmap(&mut self, index: u64, bits: &[u8]) -> Result<(), Error> {
        let len = bitmap_bytes(self.map.chunk_blocks());
        let space = self.spaces.get_mut(&index).ok_or(Error::Invalid)?;
        if bits.len() != len || space.pending != 0 {
            return Err(Error::Invalid);
        }
        space.bits.copy_from_slice(bits);
        space.used = bits.iter().map(|x| u64::from(x.count_ones())).sum();
        space.hint = 0;
        Ok(())
    }

    /// Tests (R7): flips block `addr`'s bit and marks its chunk changed; returns the new bit.
    /// `Invalid` for a block of no chunk or a pending one.
    #[cfg(test)]
    pub(crate) fn flip(&mut self, addr: u64) -> Result<bool, Error> {
        let (index, off, _) = self.split(addr, 1)?;
        if self.overlaps_pending(addr, 1) {
            return Err(Error::Invalid);
        }
        let space = self.spaces.get_mut(&index).ok_or(Error::Invalid)?;
        let on = !space.get(off);
        space.put(off, on);
        space.used = if on {
            space.used + 1
        } else {
            space.used.saturating_sub(1)
        };
        self.changed.insert(index);
        Ok(on)
    }

    /// Replaces chunk `index`'s bit vector with `bits` (`chunk_blocks / 8` bytes) and every
    /// pending block of the chunk, which stays pending: free space rebuilt from the trees (Task
    /// 9). A change: the next commit writes the chunk's bitmap. `Invalid` for a chunk the map
    /// does not hold or a wrong length.
    pub(crate) fn replace_bits(&mut self, index: u64, bits: &[u8]) -> Result<(), Error> {
        let cb = self.map.chunk_blocks();
        let len = bitmap_bytes(cb);
        let lo = index.checked_mul(cb).ok_or(Error::Invalid)?;
        let hi = lo.checked_add(cb).ok_or(Error::Invalid)?;
        let space = self.spaces.get_mut(&index).ok_or(Error::Invalid)?;
        if bits.len() != len {
            return Err(Error::Invalid);
        }
        space.bits.copy_from_slice(bits);
        for (&addr, &(blocks, _)) in self.pending_at.range(lo..hi) {
            let off = addr - lo;
            for b in off..off.saturating_add(u64::from(blocks)).min(cb) {
                space.put(b, true);
            }
        }
        space.used = space.bits.iter().map(|x| u64::from(x.count_ones())).sum();
        space.hint = 0;
        self.held.remove(&index);
        self.changed.insert(index);
        Ok(())
    }

    /// Holds chunk `index` fully used (module header, R25): every bit set, its pending extents
    /// still pending, and not a change. Nothing for a chunk the map does not hold.
    pub(crate) fn hold(&mut self, index: u64) {
        let Some(space) = self.spaces.get_mut(&index) else {
            return;
        };
        space.bits.fill(0xFF);
        space.used = space.bits.len() as u64 * 8;
        space.hint = 0;
        self.held.insert(index);
        self.changed.remove(&index);
    }

    /// The chunks held fully used (R25).
    pub(crate) fn held(&self) -> &BTreeSet<u64> {
        &self.held
    }

    /// Whether block `addr` is in a chunk held fully used (R25).
    pub(crate) fn is_held(&self, addr: u64) -> bool {
        let cb = self.map.chunk_blocks();
        cb != 0 && self.held.contains(&(addr / cb))
    }

    /// Marks chunk `index` changed, so the next commit writes its bitmap again (check.rs: a
    /// page that no longer reads). Nothing for a chunk the map does not hold, or one held.
    pub(crate) fn touch(&mut self, index: u64) {
        if self.spaces.contains_key(&index) && !self.held.contains(&index) {
            self.changed.insert(index);
        }
    }

    /// The chunks changed since the last [`Alloc::take_changed`], as it will take them: those
    /// whose bitmap the next commit's metadata phase writes (or deletes).
    pub(crate) fn changed(&self) -> impl Iterator<Item = u64> + '_ {
        self.changed
            .iter()
            .copied()
            .filter(|i| !self.held.contains(i))
    }

    /// The chunks changed since the last call: bit vectors that changed, chunks made, and
    /// chunks given back (no longer in the map). A chunk held is never one.
    pub(crate) fn take_changed(&mut self) -> BTreeSet<u64> {
        let mut changed = core::mem::take(&mut self.changed);
        changed.retain(|i| !self.held.contains(i));
        changed
    }

    /// Gives back every chunk with no allocated and no pending blocks, except the only META
    /// chunk and the last SYSTEM chunk; their device room becomes free. Returns their indexes.
    pub(crate) fn return_empty_chunks(&mut self) -> Vec<u64> {
        let empty: Vec<(u64, ChunkKind)> = self
            .spaces
            .iter()
            .filter(|(_, s)| s.used == 0 && s.pending == 0)
            .map(|(&index, s)| (index, s.kind))
            .collect();
        let mut out = Vec::new();
        for (index, kind) in empty {
            // A recovery META claim cannot substitute for the ordinary
            // META chunk that keeps freeing operations possible.
            if !kind.is_data()
                && !self.map.claimed(index)
                && !self.map.iter().any(|other| {
                    other.index != index && other.kind == kind && !self.map.is_claim(other)
                })
            {
                continue;
            }
            self.map.remove(index);
            self.spaces.remove(&index);
            self.changed.insert(index);
            out.push(index);
        }
        out
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
#[path = "tests/alloc.rs"]
mod duplication;

#[cfg(all(test, feature = "stage6-fixtures"))]
#[path = "tests/quarantine_alloc.rs"]
mod quarantine_alloc;
