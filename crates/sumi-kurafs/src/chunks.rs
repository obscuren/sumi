//! The chunk map (spec §5.2 item 1): a pointer names a logical block; the map places it.
//!
//! The logical block space is cut into chunks of `chunk_blocks` blocks: logical block
//! `index × chunk_blocks + offset` is block `offset` of chunk `index`. Chunk index 0 is never
//! used, so logical block 0 is never a real block and stays the null address.
//!
//! Each chunk has a kind and a profile: SYSTEM (the chunk tree) and META (the other trees) are
//! DUP, two copies on the one device, far apart. DATA may be SINGLE or, from revision 6,
//! DUP. Each copy occupies a disjoint stripe of `chunk_blocks` physical blocks.
//! Ordinary stripes run from `DATA_START` up to the reserve before `DATA_TAIL`.
//! Only recovery claims may use the reserve. Revision 5 has no reserve.
//!
//! Placement rules (pinned by Task 3):
//! - DUP puts stripe 0 in the first half of the data region and stripe 1 in the second half
//!   when both halves have room, else any two non-overlapping free extents. The halves meet at
//!   the middle rounded down to a whole chunk from the region's start.
//! - A DATA chunk is refused (`NoSpace`) if afterwards the free device room could not hold one
//!   more DUP META chunk (two non-overlapping free extents of `chunk_blocks`): btrfs's trap of
//!   handing every block to data is never entered.
//!
//! Free room is the complement of all stripes in the data region; a new stripe goes at the
//! start of the first free extent that fits (in its half), so chunks stay packed. A SINGLE chunk
//! goes in the half with more free room, so on a pool filled with data the room kept for META
//! lies in both halves and its copies stay far apart.

use crate::format::ledger::Ledger;
use crate::format::{
    CHUNK_DATA, CHUNK_META, CHUNK_SYSTEM, PROFILE_DUP, PROFILE_SINGLE, PTR_BLOCKS_MAX, STAGE6,
};
use crate::{BLOCK, DamageKind, Error};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

mod emergency_claim;
mod exclusions;

/// The first pool block of the data region (label A and ring A lie below it).
pub(crate) const DATA_START: u64 = 256;
/// The pool blocks after the data region (ring B, label B and room), counted from the end.
pub(crate) const DATA_TAIL: u64 = 256;
/// The smallest chunk, in blocks.
pub(crate) const CHUNK_MIN: u64 = 256;
/// The largest chunk, in blocks (1 GiB).
pub(crate) const CHUNK_MAX: u64 = 262_144;

/// Allocation classes. Both DATA classes share an on-disk kind number,
/// but take space from separate chunks and reservations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ChunkKind {
    /// The chunk tree (DUP).
    System = 1,
    /// Every other tree and the space bitmaps (DUP).
    Meta = 2,
    /// File data (SINGLE).
    Data = 3,
    /// File data (DUP). Never encode its discriminant as a disk kind.
    DataDup,
}

impl ChunkKind {
    /// The kind of an on-disk `CHUNK_*` number; `None` for anything else.
    pub(crate) fn from_u8(v: u8) -> Option<ChunkKind> {
        match v {
            CHUNK_SYSTEM => Some(ChunkKind::System),
            CHUNK_META => Some(ChunkKind::Meta),
            CHUNK_DATA => Some(ChunkKind::Data),
            _ => None,
        }
    }

    pub(crate) fn is_data(self) -> bool {
        matches!(self, Self::Data | Self::DataDup)
    }

    pub(crate) fn disk_kind(self) -> u8 {
        match self {
            Self::System => CHUNK_SYSTEM,
            Self::Meta => CHUNK_META,
            Self::Data | Self::DataDup => CHUNK_DATA,
        }
    }

    /// The profile is part of the allocation class.
    pub(crate) fn profile(self) -> u8 {
        match self {
            ChunkKind::System | ChunkKind::Meta | ChunkKind::DataDup => PROFILE_DUP,
            ChunkKind::Data => PROFILE_SINGLE,
        }
    }
}

/// One chunk: its logical index, kind, profile and the physical pool block where each copy
/// starts (`stripes[1]` is 0 for SINGLE).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chunk {
    pub index: u64,
    pub kind: ChunkKind,
    pub profile: u8,
    pub stripes: [u64; 2],
}

impl Chunk {
    /// The stripes the chunk uses: both for DUP, the first for SINGLE.
    pub(crate) fn used_stripes(&self) -> &[u64] {
        if self.profile == PROFILE_DUP {
            &self.stripes[..]
        } else {
            &self.stripes[..1]
        }
    }
}

/// The pool's chunks by index, with the pool's geometry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChunkMap {
    pool_blocks: u64,
    chunk_blocks: u64,
    data_start: u64,
    data_end: u64,
    chunks: BTreeMap<u64, Chunk>,
    /// Every stripe of every chunk: its first pool block to its chunk's index. No two stripes
    /// overlap, so a new stripe need only be compared with its two neighbours.
    pub(crate) stripes: BTreeMap<u64, u64>,
    /// Independent of rewindable bitmaps and mappings. Only the allocator
    /// obeys these holds. Historical readers keep resolving both stripes.
    ledger: Ledger,
}

impl ChunkMap {
    /// The geometry every root of a formatted pool must respect.
    pub(crate) fn for_pool(pool_blocks: u64, chunk_blocks: u64) -> Result<ChunkMap, Error> {
        let mut map = Self::new(pool_blocks, chunk_blocks)?;
        // Exclude the whole reserve from ordinary placement and capacity.
        // Only canonical recovery mappings can use it in any root.
        map.data_end = map
            .data_end
            .checked_sub(crate::format::emergency_blocks(chunk_blocks)?)
            .filter(|&end| end > DATA_START)
            .ok_or(Error::Invalid)?;
        Ok(map)
    }

    /// Raw geometry before excluding emergency capacity. `Invalid` unless `chunk_blocks` is a
    /// power of two in `CHUNK_MIN..=CHUNK_MAX`, the data region is not empty and the pool's
    /// size in bytes fits a `u64`.
    pub(crate) fn new(pool_blocks: u64, chunk_blocks: u64) -> Result<ChunkMap, Error> {
        if !chunk_blocks.is_power_of_two() || !(CHUNK_MIN..=CHUNK_MAX).contains(&chunk_blocks) {
            return Err(Error::Invalid);
        }
        pool_blocks
            .checked_mul(BLOCK as u64)
            .ok_or(Error::Invalid)?;
        let data_end = pool_blocks.checked_sub(DATA_TAIL).ok_or(Error::Invalid)?;
        if data_end <= DATA_START {
            return Err(Error::Invalid);
        }
        Ok(ChunkMap {
            pool_blocks,
            chunk_blocks,
            data_start: DATA_START,
            data_end,
            chunks: BTreeMap::new(),
            stripes: BTreeMap::new(),
            ledger: Ledger {
                generation: 1,
                exclusions: Vec::new(),
            },
        })
    }

    /// Install only a validated pair for the selected device.
    pub(crate) fn set_ledger(&mut self, ledger: Ledger) {
        self.ledger = ledger;
    }

    pub(crate) fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    pub(crate) fn excluded(&self, start: u64, blocks: u64) -> bool {
        exclusions::overlaps(&self.ledger, start, blocks)
    }

    /// Keep a whole mapped chunk out of every allocation class if either
    /// stripe touches a quarantined range, including its unused positions.
    pub(crate) fn retired(&self, index: u64) -> bool {
        !self.ledger.exclusions.is_empty()
            && self.get(index).is_none_or(|c| {
                c.used_stripes()
                    .iter()
                    .any(|&a| self.excluded(a, self.chunk_blocks))
            })
    }

    pub(crate) fn pool_blocks(&self) -> u64 {
        self.pool_blocks
    }

    pub(crate) fn chunk_blocks(&self) -> u64 {
        self.chunk_blocks
    }

    /// The data region as pool blocks `start..end`.
    // For Task 9's check.
    #[allow(dead_code)]
    pub(crate) fn data_region(&self) -> (u64, u64) {
        (self.data_start, self.data_end)
    }

    pub(crate) fn data_region_blocks(&self) -> u64 {
        self.data_end - self.data_start
    }

    /// Size the freeing and delegated reserves independently of recovery capacity.
    pub(crate) fn gross_region_blocks(&self) -> u64 {
        self.pool_blocks - DATA_TAIL - DATA_START
    }

    pub(crate) fn get(&self, index: u64) -> Option<&Chunk> {
        self.chunks.get(&index)
    }

    /// Every chunk, by index.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Chunk> {
        self.chunks.values()
    }

    /// How many chunks of `kind` there are.
    pub(crate) fn count(&self, kind: ChunkKind) -> usize {
        self.chunks.values().filter(|c| c.kind == kind).count()
    }

    /// Adds a chunk (one read from disk, or one [`ChunkMap::place`] made). `Decode` if it
    /// could not be a chunk of this pool: index 0 or past the logical space, a duplicate index,
    /// a profile not its kind's, a stripe outside the data region, a SINGLE chunk with a
    /// second stripe, or a stripe overlapping another stripe.
    pub(crate) fn insert(&mut self, chunk: Chunk) -> Result<(), DamageKind> {
        let bad = DamageKind::Decode;
        let cb = self.chunk_blocks;
        if chunk.index == 0 || self.chunks.contains_key(&chunk.index) {
            return Err(bad);
        }
        // The chunk's last logical block must be addressable.
        chunk
            .index
            .checked_add(1)
            .and_then(|n| n.checked_mul(cb))
            .ok_or(bad)?;
        if chunk.profile != chunk.kind.profile() || (!STAGE6 && chunk.kind == ChunkKind::DataDup) {
            return Err(bad);
        }
        if chunk.profile == PROFILE_SINGLE && chunk.stripes[1] != 0 {
            return Err(bad);
        }
        // The entire canonical mapping is the durable recovery claim.
        // Never allow an ordinary mapping to straddle the reserve.
        let claim = self.is_claim(&chunk);
        let mut mine: Vec<(u64, u64)> = Vec::with_capacity(2);
        for &s in chunk.used_stripes() {
            let end = s.checked_add(cb).ok_or(bad)?;
            if s < self.data_start || (end > self.data_end && !claim) {
                return Err(bad);
            }
            mine.push((s, end));
        }
        // The chunk's own stripes must not overlap each other (all one length, so touching
        // end to start is fine) ...
        for (i, &(a, b)) in mine.iter().enumerate() {
            if mine.iter().take(i).any(|&(c, d)| a < d && c < b) {
                return Err(bad);
            }
        }
        // ... nor the index's: the last stripe starting at or before this one must end at or
        // before its start, the first one after must start at or after its end. Nothing is
        // added until every stripe has passed, so a refusal leaves the index as it was.
        for &(a, b) in &mine {
            if let Some((&c, _)) = self.stripes.range(..=a).next_back()
                && c.checked_add(cb).ok_or(bad)? > a
            {
                return Err(bad);
            }
            if let Some((&c, _)) = self.stripes.range(a..).next()
                && c < b
            {
                return Err(bad);
            }
        }
        for &(a, _) in &mine {
            self.stripes.insert(a, chunk.index);
        }
        self.chunks.insert(chunk.index, chunk);
        Ok(())
    }

    /// Takes chunk `index` out of the map; its device room becomes free.
    pub(crate) fn remove(&mut self, index: u64) -> Option<Chunk> {
        let chunk = self.chunks.remove(&index)?;
        for s in chunk.used_stripes() {
            self.stripes.remove(s);
        }
        Some(chunk)
    }

    /// The physical pool block of each copy of the `blocks` logical blocks at `addr`
    /// (`[Some, None]` for SINGLE). `Decode` for a block count outside `1..=PTR_BLOCKS_MAX`, a
    /// chunk the map does not hold, or an extent that runs past its chunk's end.
    pub(crate) fn locate(&self, addr: u64, blocks: u16) -> Result<[Option<u64>; 2], DamageKind> {
        let bad = DamageKind::Decode;
        if blocks == 0 || blocks > PTR_BLOCKS_MAX {
            return Err(bad);
        }
        let index = addr / self.chunk_blocks;
        let off = addr % self.chunk_blocks;
        let chunk = self.chunks.get(&index).ok_or(bad)?;
        let end = off.checked_add(u64::from(blocks)).ok_or(bad)?;
        if end > self.chunk_blocks {
            return Err(bad);
        }
        let first = chunk.stripes[0].checked_add(off).ok_or(bad)?;
        let second = if chunk.profile == PROFILE_DUP {
            Some(chunk.stripes[1].checked_add(off).ok_or(bad)?)
        } else {
            None
        };
        Ok([Some(first), second])
    }

    /// The free extents of the data region (`start..end` pool blocks), in order: the
    /// complement of every chunk's stripes.
    fn raw_free_extents(&self) -> Vec<(u64, u64)> {
        let cb = self.chunk_blocks;
        let mut free = Vec::new();
        let mut at = self.data_start;
        // Claims in the emergency tail never contribute ordinary places.
        for (&s, _) in self.stripes.range(..self.data_end) {
            if s > at {
                free.push((at, s));
            }
            at = at.max(s.saturating_add(cb));
        }
        if at < self.data_end {
            free.push((at, self.data_end));
        }
        free
    }

    /// Free physical ranges before subtracting quarantine.
    pub(crate) fn raw_device_free(&self) -> u64 {
        self.raw_free_extents().iter().map(|&(a, b)| b - a).sum()
    }

    pub(crate) fn free_extents(&self) -> Vec<(u64, u64)> {
        exclusions::subtract(&self.ledger, self.raw_free_extents())
    }

    /// The data region's usable blocks that no chunk uses.
    pub(crate) fn device_free(&self) -> u64 {
        self.free_extents().iter().map(|&(a, b)| b - a).sum()
    }

    /// Where a new chunk of `kind` would go, by the placement rules in the module header; the
    /// map is not changed. Its index is one above the highest in use. `NoSpace` when the device
    /// has no room for it (or, for DATA, none left for a META chunk after it).
    pub(crate) fn place(&self, kind: ChunkKind) -> Result<Chunk, Error> {
        if !STAGE6 && kind == ChunkKind::DataDup {
            return Err(Error::Invalid);
        }
        let cb = self.chunk_blocks;
        let index = self.next_index()?;
        let (start, end) = (self.data_start, self.data_end);
        // The halves meet on a chunk boundary, so stripes stay on a grid of chunks.
        let mid = start + (end - start) / 2 / cb * cb;
        let free = self.free_extents();
        // Each stripe takes one whole place. A DUP data allocation must
        // also leave a pair for the next metadata allocation.
        if kind == ChunkKind::DataDup && room(&free, cb) < 4 {
            return Err(Error::NoSpace);
        }
        let stripes = if kind.profile() == PROFILE_DUP {
            match (
                first_fit(&free, start, mid, cb),
                first_fit(&free, mid, end, cb),
            ) {
                (Some(a), Some(b)) => [a, b],
                _ => {
                    let a = first_fit(&free, start, end, cb).ok_or(Error::NoSpace)?;
                    let rest = carve(&free, a, cb);
                    let b = first_fit(&rest, start, end, cb).ok_or(Error::NoSpace)?;
                    [a, b]
                }
            }
        } else {
            // The half with more free room first, so the room left for META stays in both.
            let halves = if free_in(&free, mid, end) > free_in(&free, start, mid) {
                [(mid, end), (start, mid)]
            } else {
                [(start, mid), (mid, end)]
            };
            let a = halves
                .iter()
                .find_map(|&(lo, hi)| first_fit(&free, lo, hi, cb))
                .or_else(|| first_fit(&free, start, end, cb))
                .ok_or(Error::NoSpace)?;
            if room(&carve(&free, a, cb), cb) < 2 {
                return Err(Error::NoSpace);
            }
            [a, 0]
        };
        Ok(Chunk {
            index,
            kind,
            profile: kind.profile(),
            stripes,
        })
    }
}

/// The start of the first run of `len` free blocks inside `lo..hi`.
fn first_fit(free: &[(u64, u64)], lo: u64, hi: u64, len: u64) -> Option<u64> {
    free.iter().find_map(|&(start, end)| {
        let (a, b) = (start.max(lo), end.min(hi));
        if b <= a || b - a < len {
            return None;
        }
        // A pre-existing off-grid run straddling the midpoint can lose
        // *two* whole places if split there. In the upper half, taking
        // its far end consumes exactly one, as reservation assumes.
        if STAGE6 && !(a - start).is_multiple_of(len) {
            Some(b - len)
        } else {
            Some(a)
        }
    })
}

/// The free blocks inside `lo..hi`.
fn free_in(free: &[(u64, u64)], lo: u64, hi: u64) -> u64 {
    free.iter()
        .map(|&(a, b)| b.min(hi).saturating_sub(a.max(lo)))
        .sum()
}

/// `free` without the blocks `at..at + len`.
fn carve(free: &[(u64, u64)], at: u64, len: u64) -> Vec<(u64, u64)> {
    let cut_end = at.saturating_add(len);
    let mut out = Vec::with_capacity(free.len() + 1);
    for &(a, b) in free {
        if b <= at || a >= cut_end {
            out.push((a, b));
            continue;
        }
        if a < at {
            out.push((a, at));
        }
        if cut_end < b {
            out.push((cut_end, b));
        }
    }
    out
}

/// How many non-overlapping runs of `len` blocks the extents hold.
fn room(free: &[(u64, u64)], len: u64) -> u64 {
    free.iter().map(|&(a, b)| (b - a) / len).sum()
}

#[cfg(test)]
#[path = "tests/chunks.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/emergency.rs"]
mod emergency;
