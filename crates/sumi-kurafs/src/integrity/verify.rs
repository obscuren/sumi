//! Whole-file verification: the recheck that clears an incomplete
//! marker. It rereads every placed copy of every verification unit of
//! one data generation, in bounded steps on one unchanged committed cut,
//! and only a pass with no failure calls `mark_known_good`. `kura check`
//! (6I-5) can drive it; the next checkpoint then retires the file's
//! stored marker. A loss-filter bit is shared by hash, so it is never
//! cleared for one file: the filter retires as a whole after a clean
//! scrub of a later cut.
//!
//! A bad copy found here is recorded and queued as an ordinary read
//! would record and queue it. A pass grants no scrub credit (K-M1).
use super::IntegrityRecord;
use crate::{
    BLOCK, DamageKind, Disk, Error, FileRange, MAX_FILE, ObjId, Pool, VolId,
    data::{decode_extent, extent_key, inline_key},
    format::STAGE6,
    pool::damaged,
};

/// Most units one step rereads, each on every placed copy.
pub const FILE_CHECK_UNITS: usize = 64;

/// A whole-file verification in progress. Opaque to the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileCheck {
    vol: VolId,
    file: FileRange,
    cut: u64,
    next: u64,
    clean: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileProgress {
    /// Call again with this state.
    Checking(FileCheck),
    /// The pass ended. The record is the file's answer afterwards:
    /// verified only if every copy of every unit read back clean.
    Finished(IntegrityRecord),
    /// A commit, a pending change or a new identity intervened. Start
    /// again; nothing was credited.
    Stale,
}

impl<D: Disk> Pool<D> {
    /// Begin a whole-file verification of the live file's current data
    /// generation at the last commit. Busy with uncommitted changes.
    pub fn start_file_check(&mut self, vol: VolId, obj: ObjId) -> Result<FileCheck, Error> {
        self.writable()?;
        if !STAGE6 || self.policy.preview || self.uncommitted() {
            return Err(Error::Busy);
        }
        let file = self.integrity(vol, obj)?.file();
        Ok(FileCheck {
            vol,
            file,
            cut: self.last_commit(),
            next: 0,
            clean: true,
        })
    }

    /// Reread at most `units` units on every placed copy. Pass validated
    /// wall time in nanoseconds, or zero when the clock is unknown.
    pub fn step_file_check(
        &mut self,
        mut check: FileCheck,
        units: usize,
        now: u64,
    ) -> Result<FileProgress, Error> {
        self.writable()?;
        if !(1..=FILE_CHECK_UNITS).contains(&units) {
            return Err(Error::Invalid);
        }
        let (vol, obj) = (check.vol, check.file.object);
        if self.uncommitted()
            || self.last_commit() != check.cut
            || self.integrity(vol, obj).map(|r| r.file()) != Ok(check.file)
        {
            return Ok(FileProgress::Stale);
        }
        if check.next == 0 {
            // Inline bytes live in the volume tree, under its checksums.
            self.vget(vol, &inline_key(obj))?;
        }
        let from = extent_key(obj, check.next);
        let items = self.vrange(vol, &from, &extent_key(obj, MAX_FILE), units)?;
        for (k, v) in &items {
            let ptr = decode_extent(k.off, v).map_err(|what| damaged(0, what))?;
            let file = FileRange {
                offset: k.off,
                ..check.file
            };
            let copies = self.store.inspect_replicas(&ptr, None)?;
            let unreadable = copies.bytes.is_err();
            let mut noted = false;
            for fault in copies.faults.into_iter().flatten() {
                self.store
                    .integrity
                    .note_fault(vol, file, ptr, fault.replica, unreadable);
                self.store.repairs.observe(ptr, fault, Some(file));
                noted = true;
            }
            if unreadable && !noted {
                // No placement to blame, as for an undecodable pointer.
                self.store.integrity.note_fault(vol, file, ptr, 0, true);
            }
            check.clean &= !unreadable && !noted;
            let end = u64::from(ptr.blocks) * BLOCK as u64;
            check.next = k
                .off
                .checked_add(end)
                .ok_or(damaged(ptr.addr, DamageKind::Decode))?;
        }
        if items.len() == units {
            return Ok(FileProgress::Checking(check));
        }
        if check.clean {
            self.store.integrity.whole(vol, check.file, now);
        }
        Ok(FileProgress::Finished(self.integrity(vol, obj)?))
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
