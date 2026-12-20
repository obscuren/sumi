//! The block store: writes blocks where the chunk map and the allocator put them, every copy,
//! and reads them back verified (spec §5.2 items 1 and 6, §8.1).
//!
//! - [`Store::write_new`] allocates 1..=32 contiguous blocks in one chunk of the kind asked for,
//!   writes each copy (two for SYSTEM and META, one or two for DATA) and returns the pointer with the
//!   BLAKE3 checksum of the bytes.
//! - [`Store::read`] verifies copy 0, falling back to copy 1 on a mismatch or disk error.
//!   Stage 6 never rewrites data on read. The legacy writer repairs a bad first copy from
//!   a verified second copy and records [`Event::Repaired`]. A pointer the map cannot
//!   place is `Damaged(Decode)`; no copy that checks is `Damaged(Checksum)`, unless no copy
//!   could be read at all, which is the disk's error.
//! - [`Store::write_block`] writes one block at a pool block, outside the chunks: the labels
//!   and the ring slots (Task 5).
//! - [`Store::zero`] writes zeros over every copy of an extent: the wipe of a service volume's
//!   released block (Task 6).
//! - A store set read-only ([`Store::set_read_only`], a pool opened `ReadOnly`) never writes:
//!   `write_new` and `write_block` are `ReadOnly`, and a read that finds a bad first copy
//!   returns the good second one without rewriting the first.
//!
//! The store's disk is the pool's own range (a [`crate::Partition`]): pool block `p` is at byte
//! `p × BLOCK`.

use crate::allocator::{Alloc, Purpose};
use crate::chunks::{ChunkKind, ChunkMap};
use crate::format::{BlockPtr, CSUM_BLAKE3, PTR_BLOCKS_MAX, STAGE6};
use crate::{BLOCK, Damage, DamageKind, Disk, DiskError, Error, Event};
use alloc::vec;
use alloc::vec::Vec;

mod rewrite;
mod salvage;
pub(crate) use rewrite::Rewrite;

/// The pool's disk, its chunks and their allocation state.
pub(crate) struct Store<D: Disk> {
    disk: D,
    alloc: Alloc,
    events: Vec<Event>,
    pub(crate) repairs: crate::repair::queue::Queue,
    pub(crate) integrity: crate::integrity::Cache,
    /// A read-only store never writes: [`Store::write_new`] and [`Store::write_block`] are
    /// `ReadOnly`, and a read that finds a bad first copy returns the good second one without
    /// rewriting the first (and records nothing, unless the mount keeps its findings in
    /// memory: `observing`).
    read_only: bool,
    /// A read-only mount that keeps health findings in memory (owner ruling
    /// 2026-12-19 (b), design Q10, [`Store::set_observing`]). Only the
    /// mounting service turns it on, through
    /// [`Pool::observe_read_only_mount`](crate::Pool::observe_read_only_mount):
    /// every other store starts without it, and no reader, view or fork
    /// copies it. It matters only while the store is read-only: reads then
    /// note bad copies, damaged units and coverage in the evidence table,
    /// and a fault no live file can carry in the known-fault flag, all in
    /// memory. Nothing is queued and nothing is written.
    observing: bool,
}

impl<D: Disk> Store<D> {
    /// A store over `disk` (the pool's range) with the chunks of `chunks`, nothing allocated
    /// in them yet (load the bitmaps with [`Alloc::load_bitmap`]). `Invalid` when the disk is
    /// smaller than the map's pool.
    pub(crate) fn new(disk: D, chunks: ChunkMap) -> Result<Self, Error> {
        let bytes = chunks
            .pool_blocks()
            .checked_mul(BLOCK as u64)
            .ok_or(Error::Invalid)?;
        if disk.size() < bytes {
            return Err(Error::Invalid);
        }
        Ok(Store {
            disk,
            alloc: Alloc::new(chunks),
            events: Vec::new(),
            repairs: Default::default(),
            integrity: Default::default(),
            read_only: false,
            observing: false,
        })
    }

    /// Turns the read-only switch on or off (see the field).
    pub(crate) fn set_read_only(&mut self, on: bool) {
        self.read_only = on;
    }

    /// Turns the in-memory evidence of a read-only mount on or off (see the
    /// field).
    pub(crate) fn set_observing(&mut self, on: bool) {
        self.observing = on;
    }

    /// Whether this store keeps in-memory evidence as a read-only mount (see
    /// the field).
    pub(crate) fn observing(&self) -> bool {
        self.observing
    }

    /// Writes `bytes` (whole blocks) at pool block `block`, outside any chunk: the labels and
    /// the ring of commit slots. `ReadOnly` on a read-only store.
    pub(crate) fn write_block(&mut self, block: u64, bytes: &[u8]) -> Result<(), Error> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        let off = byte_offset(block).ok_or(Error::Invalid)?;
        self.disk.write(off, bytes).map_err(Error::Disk)
    }

    pub(crate) fn chunks(&self) -> &ChunkMap {
        self.alloc.chunks()
    }

    /// The allocation state: bitmaps, the pending set, free blocks.
    pub(crate) fn space(&self) -> &Alloc {
        &self.alloc
    }

    pub(crate) fn reader(&mut self) -> Self
    where
        D: Clone,
    {
        self.map_reader(|disk| disk)
    }
    pub(crate) fn map_reader<T: Disk>(&self, wrap: impl FnOnce(D) -> T) -> Store<T>
    where
        D: Clone,
    {
        Store {
            disk: wrap(self.disk.clone()),
            alloc: self.alloc.clone(),
            events: Vec::new(),
            repairs: Default::default(),
            integrity: Default::default(),
            read_only: true,
            // A reader never inherits the mount's opt-in.
            observing: false,
        }
    }
    pub(crate) fn fork(&mut self) -> Store<crate::quota::Trial<'_>> {
        Store {
            disk: crate::quota::Trial::new(&mut self.disk),
            alloc: self.alloc.clone(),
            events: Vec::new(),
            repairs: Default::default(),
            integrity: Default::default(),
            read_only: false,
            observing: false,
        }
    }

    /// The allocation state, to load it from disk or change it.
    pub(crate) fn space_mut(&mut self) -> &mut Alloc {
        &mut self.alloc
    }

    pub(crate) fn detach(self) -> (Alloc, Vec<Event>, bool, crate::repair::queue::Queue) {
        (self.alloc, self.events, self.read_only, self.repairs)
    }
    pub(crate) fn attach(&mut self, state: (Alloc, Vec<Event>, bool, crate::repair::queue::Queue)) {
        (self.alloc, self.events, self.read_only, self.repairs) = state;
        // The reopened state is another mount's: it never keeps the opt-in.
        self.observing = false;
        self.integrity.reopen();
    }
    #[cfg(test)]
    pub(crate) fn disk(&self) -> &D {
        &self.disk
    }

    // For the tests, and Task 9's check (it reads the ring of kept roots again).
    pub(crate) fn disk_mut(&mut self) -> &mut D {
        &mut self.disk
    }

    pub(crate) fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub(crate) fn into_disk(self) -> D {
        self.disk
    }

    /// See [`Alloc::new_chunk`].
    // For the tests (file data is allocated through `write_new`).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new_chunk(&mut self, kind: ChunkKind) -> Result<u64, Error> {
        self.alloc.new_chunk(kind)
    }

    /// See [`Alloc::alloc`].
    // For the tests (file data is allocated through `write_new`).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn alloc(
        &mut self,
        kind: ChunkKind,
        blocks: u16,
        purpose: Purpose,
    ) -> Result<u64, Error> {
        self.alloc.alloc(kind, blocks, purpose)
    }

    /// See [`Alloc::release`].
    pub(crate) fn release(&mut self, addr: u64, blocks: u16, freed_in: u64) -> Result<(), Error> {
        self.alloc.release(addr, blocks, freed_in)
    }

    /// See [`Alloc::release_wipe`].
    pub(crate) fn release_wipe(
        &mut self,
        addr: u64,
        blocks: u16,
        freed_in: u64,
    ) -> Result<(), Error> {
        self.alloc.release_wipe(addr, blocks, freed_in)
    }

    /// Writes zeros over every copy of `addr..addr + blocks` (no flush): the wipe of a service
    /// volume's block before it becomes free. `ReadOnly` on a read-only store.
    pub(crate) fn zero(&mut self, addr: u64, blocks: u16) -> Result<(), Error> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        let zeros = vec![0u8; usize::from(blocks) * BLOCK];
        self.write_copies(addr, blocks, &zeros)
    }

    /// Read each physical target after the zero flush. No fallback or
    /// cached copy can attest that a different stripe was overwritten.
    pub(crate) fn verify_zero(&mut self, addr: u64, blocks: u16) -> Result<(), Error> {
        let stripes = self
            .alloc
            .chunks()
            .locate(addr, blocks)
            .map_err(|_| Error::Invalid)?;
        let mut bytes = vec![0u8; usize::from(blocks) * BLOCK];
        for at in stripes.into_iter().flatten() {
            self.disk
                .read(byte_offset(at).ok_or(Error::Invalid)?, &mut bytes)
                .map_err(Error::Disk)?;
            if bytes.iter().any(|&b| b != 0) {
                return Err(Error::Disk(DiskError::Io));
            }
        }
        Ok(())
    }

    /// See [`Alloc::make_free`].
    pub(crate) fn make_free(&mut self, addr: u64, blocks: u16) -> Result<(), Error> {
        self.alloc.make_free(addr, blocks)
    }

    /// See [`Alloc::free_blocks`].
    pub(crate) fn free_blocks(&self) -> u64 {
        self.alloc.free_blocks()
    }

    /// See [`Alloc::margin`].
    pub(crate) fn margin(&self) -> u64 {
        self.alloc.margin()
    }

    /// See [`Alloc::return_empty_chunks`].
    pub(crate) fn return_empty_chunks(&mut self) -> Vec<u64> {
        self.alloc.return_empty_chunks()
    }

    /// Writes `bytes` (a non-zero multiple of `BLOCK`, at most 32 blocks, else `Invalid`) to
    /// newly allocated blocks of a `kind` chunk, every copy, and returns the pointer to them:
    /// `birth`, `level`, `block_kind` as given, the BLAKE3 checksum of `bytes`. On a disk error
    /// the blocks are given back.
    pub(crate) fn write_new(
        &mut self,
        kind: ChunkKind,
        bytes: &[u8],
        birth: u64,
        level: u8,
        block_kind: u8,
        purpose: Purpose,
    ) -> Result<BlockPtr, Error> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        if bytes.is_empty() || !bytes.len().is_multiple_of(BLOCK) {
            return Err(Error::Invalid);
        }
        let blocks = u16::try_from(bytes.len() / BLOCK)
            .ok()
            .filter(|&b| b <= PTR_BLOCKS_MAX)
            .ok_or(Error::Invalid)?;
        let addr = self.alloc.alloc(kind, blocks, purpose)?;
        if let Err(e) = self.write_copies(addr, blocks, bytes) {
            self.alloc.undo_alloc(addr, blocks);
            return Err(e);
        }
        Ok(BlockPtr {
            addr,
            blocks,
            kind: block_kind,
            level,
            birth,
            csum_alg: CSUM_BLAKE3,
            checksum: *blake3::hash(bytes).as_bytes(),
        })
    }

    /// Preflight every replica before touching even the first one.
    pub(crate) fn writable_copies(
        &self,
        addr: u64,
        blocks: u16,
    ) -> Result<[Option<u64>; 2], Error> {
        let copies = self
            .alloc
            .chunks()
            .locate(addr, blocks)
            .map_err(|_| Error::Invalid)?;
        if copies
            .iter()
            .flatten()
            .any(|&at| self.chunks().excluded(at, u64::from(blocks)))
        {
            return Err(Error::ReadOnly);
        }
        Ok(copies)
    }

    fn write_copies(&mut self, addr: u64, blocks: u16, bytes: &[u8]) -> Result<(), Error> {
        for phys in self.writable_copies(addr, blocks)?.into_iter().flatten() {
            let off = byte_offset(phys).ok_or(Error::Invalid)?;
            self.disk.write(off, bytes).map_err(Error::Disk)?;
        }
        Ok(())
    }

    /// Return the first copy that verifies against the parent checksum.
    pub(crate) fn read(&mut self, ptr: &BlockPtr) -> Result<Vec<u8>, Error> {
        self.read_for(ptr, None, None)
    }

    pub(crate) fn read_for(
        &mut self,
        ptr: &BlockPtr,
        file: Option<crate::FileRange>,
        live: Option<crate::VolId>,
    ) -> Result<Vec<u8>, Error> {
        let damaged = |what| {
            Error::Damaged(Damage {
                addr: ptr.addr,
                what,
                vol: None,
                obj: None,
            })
        };
        if ptr.csum_alg != CSUM_BLAKE3 {
            return Err(damaged(DamageKind::Decode));
        }
        let [first, second] = self
            .alloc
            .chunks()
            .locate(ptr.addr, ptr.blocks)
            .map_err(damaged)?;
        let offsets = [first.map(byte_offset), second.map(byte_offset)];
        let mut buf = vec![0u8; usize::from(ptr.blocks) * BLOCK];
        let mut disk_error: Option<DiskError> = None;
        let mut bad_sum = false;
        // A failed copy alone cannot distinguish degraded from unreadable.
        // Wait for the result of the entire read before updating evidence.
        let mut faults = 0u8;
        // A writable store notes evidence and queues repairs; a read-only
        // mount that opted in (`observing`) notes the same evidence in
        // memory and queues nothing; any other read-only store notes none.
        let noting = STAGE6 && (!self.read_only || self.observing);
        let observe = |store: &mut Self, mask: u8, damaged: bool| {
            if let Some((vol, file)) = live.zip(file) {
                for replica in 0..2 {
                    if mask & (1 << replica) != 0 {
                        store
                            .integrity
                            .note_fault(vol, file, *ptr, replica, damaged);
                    }
                }
            } else if mask != 0 && store.read_only && store.observing {
                // No live file can carry it (metadata, a snapshot read): a
                // known fault, as an unattributed request is on a writable
                // mount, kept in memory only.
                store.integrity.set_fault();
            }
        };
        for (copy, off) in offsets.into_iter().enumerate() {
            let Some(off) = off else { continue };
            let off = off.ok_or_else(|| damaged(DamageKind::Decode))?;
            let what = match self.disk.read(off, &mut buf) {
                Ok(()) if blake3::hash(&buf).as_bytes() == &ptr.checksum => {
                    if !STAGE6 && copy > 0 {
                        self.repair(offsets[0], &buf, ptr.addr);
                    }
                    if faults != 0 {
                        observe(self, faults, false);
                    }
                    return Ok(buf);
                }
                Ok(()) => {
                    bad_sum = true;
                    DamageKind::Checksum
                }
                Err(e) => {
                    disk_error.get_or_insert(e);
                    DamageKind::Unreadable
                }
            };
            if noting {
                faults |= 1 << copy;
            }
            if STAGE6 && !self.read_only {
                self.repairs.observe(
                    *ptr,
                    ReplicaFault {
                        replica: copy as u8,
                        physical: off / BLOCK as u64,
                        what,
                    },
                    file,
                );
            }
        }
        observe(self, faults, true);
        match disk_error {
            Some(e) if !bad_sum => Err(Error::Disk(e)),
            _ => Err(damaged(DamageKind::Checksum)),
        }
    }

    /// Inspect every replica directly, even when copy zero is good. A lost
    /// device stops the check. Individual read failures remain distinct from
    /// bad checksums, including when a verified twin makes the unit readable.
    pub(crate) fn inspect_replicas(
        &mut self,
        ptr: &BlockPtr,
        layout: Option<&ChunkMap>,
    ) -> Result<Copies, Error> {
        let invalid = |what| Copies {
            bytes: Err(what),
            repaired: false,
            faults: [None; 2],
        };
        if ptr.csum_alg != CSUM_BLAKE3 {
            return Ok(invalid(DamageKind::Decode));
        }
        let map = layout.unwrap_or_else(|| self.alloc.chunks());
        let placed = match map.locate(ptr.addr, ptr.blocks) {
            Ok(p) => p,
            Err(what) => return Ok(invalid(what)),
        };
        let mut good = None;
        let mut faults = [None; 2];
        let mut buf = vec![0u8; usize::from(ptr.blocks) * BLOCK];
        for (i, (start, target)) in placed.into_iter().zip(&mut faults).enumerate() {
            let Some(physical) = start else { continue };
            let Some(off) = byte_offset(physical) else {
                return Ok(invalid(DamageKind::Decode));
            };
            let what = match self.disk.read(off, &mut buf) {
                Ok(()) if blake3::hash(&buf).as_bytes() == &ptr.checksum => {
                    if good.is_none() {
                        good = Some(buf.clone());
                    }
                    continue;
                }
                Err(DiskError::Gone) => return Err(Error::Disk(DiskError::Gone)),
                Ok(()) => DamageKind::Checksum,
                Err(_) => DamageKind::Unreadable,
            };
            *target = Some(ReplicaFault {
                replica: i as u8,
                physical,
                what,
            });
        }
        let bytes = good.ok_or_else(|| {
            // Every copy a disk error: not corruption (R9, R21).
            if faults
                .iter()
                .flatten()
                .any(|f| f.what == DamageKind::Checksum)
            {
                DamageKind::Checksum
            } else {
                DamageKind::Unreadable
            }
        });
        Ok(Copies {
            bytes,
            repaired: false,
            faults,
        })
    }

    /// Only the legacy writer repairs during a check. Stage 6 always
    /// returns the original evidence, even on a writable store.
    pub(crate) fn read_all(&mut self, ptr: &BlockPtr) -> Result<Copies, Error> {
        let mut observed = self.inspect_replicas(ptr, None)?;
        if STAGE6 || observed.faults == [None; 2] {
            return Ok(observed);
        }
        let Ok(bytes) = &observed.bytes else {
            return Ok(observed);
        };
        if self.read_only {
            // Revision 5 lists a repairable address even in read-only mode.
            observed.repaired = true;
            return Ok(observed);
        }
        let mut all = true;
        for fault in observed.faults.iter().flatten() {
            let off = byte_offset(fault.physical).ok_or(Error::Invalid)?;
            match self.disk.write(off, bytes) {
                Ok(()) => {}
                Err(DiskError::Gone) => return Err(Error::Disk(DiskError::Gone)),
                Err(_) => all = false,
            }
        }
        if all {
            self.events.push(Event::Repaired { addr: ptr.addr });
        }
        observed.repaired = all;
        Ok(observed)
    }

    /// Rewrites copy 0 with `good`; records the repair if the write went through. A read-only
    /// store repairs nothing.
    fn repair(&mut self, first: Option<Option<u64>>, good: &[u8], addr: u64) {
        if self.read_only {
            return;
        }
        if let Some(Some(off)) = first
            && self.disk.write(off, good).is_ok()
        {
            self.events.push(Event::Repaired { addr });
        }
    }

    /// Makes every write so far durable.
    pub(crate) fn flush(&mut self) -> Result<(), Error> {
        self.disk.flush().map_err(Error::Disk)
    }

    /// What the store did by itself since the last call.
    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }
}

/// One failed read of the entire verification unit at a particular replica.
/// This observation by itself never authorizes a repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplicaFault {
    /// Index in the chunk's stripe array, zero or one.
    pub replica: u8,
    /// First physical block of this replica, relative to the pool.
    pub physical: u64,
    /// Checksum mismatch or failed device read.
    pub what: DamageKind,
}

/// What [`Store::read_all`] found.
pub(crate) struct Copies {
    /// The bytes if a copy checks; else how the block is bad: `Checksum` when a copy read with
    /// the wrong checksum and none with the right one, `Unreadable` when every copy was a disk
    /// error, `Decode` for a pointer the map cannot place or with an unknown checksum algorithm.
    pub(crate) bytes: Result<Vec<u8>, DamageKind>,
    /// Faults by replica before any legacy repair. Empty for an invalid pointer.
    pub(crate) faults: [Option<ReplicaFault>; 2],
    /// Legacy repairs and repairable addresses. Always false in Stage 6.
    pub(crate) repaired: bool,
}

/// The byte offset of pool block `phys`.
fn byte_offset(phys: u64) -> Option<u64> {
    phys.checked_mul(BLOCK as u64)
}
