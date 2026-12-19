//! Live per-file integrity evidence (stage 6, row I07). Evidence stays
//! private to this mount: it is held in memory, bounded by [`ROWS`] files
//! of at most [`SPANS`] verified ranges and [`UNITS`] findings each. A
//! diagnostic view and a projected write never share the ordinary
//! reader's observations.
//!
//! Unresolved findings outlive the mount (6I-3): a bounded maintenance
//! checkpoint saves them as format item 38, at most [`LIMIT`] rows, with
//! an overflow marker for any identity it could not save, and the next
//! open restores them. Positive coverage is never saved, so an open
//! still answers every file unknown or damaged until it is observed
//! again. Findings clear only with matching evidence: a new data
//! generation or owner keeps an incomplete marker until a whole
//! verification. They retire with their object, a purge of the object
//! or the removal of the volume.
//!
//! Nothing here is world readable. Evidence is served only to the file's
//! owner (owner ruling 2026-12-18), and the service checks that and the
//! opener's current authority on every query. Recording evidence never
//! touches the scrub record or the repair queue, and never earns scrub
//! credit (K-M1).
mod cache;
mod checkpoint;
mod durable;
mod record;
mod repair;
mod retire;
mod unsaved;
mod verify;

pub(crate) use cache::Cache;
pub use cache::{MARK_BITS, ROWS};
pub use durable::LIMIT;
pub(crate) use durable::{Loss, Unsaved};
pub(crate) use record::TY_INTEGRITY;
pub use record::{Detail, IntegrityRecord, Issue, Repair, Replicas, SPANS, State, UNITS, Verified};
pub use verify::{FILE_CHECK_UNITS, FileCheck, FileProgress};

use crate::{Disk, Error, FileRange, ObjId, ObjKind, Pool, VolId, format::STAGE6};

impl<D: Disk> Pool<D> {
    /// Read private evidence for the live file only. Resolve its current
    /// identity through metadata with the store held read-only, so a bad
    /// metadata copy found here queues no repair. Never read file
    /// contents or walk history. The caller combines this with the
    /// volume's [`copy_policy`](Pool::copy_policy) for expected copies.
    pub fn integrity(&mut self, vol: VolId, obj: ObjId) -> Result<IntegrityRecord, Error> {
        let read_only = self.store.is_read_only();
        self.store.set_read_only(true);
        let stat = self.stat(vol, obj);
        self.store.set_read_only(read_only);
        let stat = stat?;
        match stat.kind {
            ObjKind::Dir => return Err(Error::IsDir),
            ObjKind::Symlink => return Err(Error::Invalid),
            ObjKind::File => {}
        }
        let volume = self.vol(vol)?;
        let file = FileRange {
            volume: volume.uuid,
            object: obj,
            owner: stat.uid,
            data_generation: stat.data_gen,
            length: stat.size,
            offset: 0,
            snapshot: None,
        };
        let dirty = !STAGE6
            || read_only
            || self.policy.preview
            || volume.tree.is_dirty()
            || volume.data.contains_key(&obj.0);
        self.store.integrity.lookup(vol, file, dirty)
    }
}

#[cfg(test)]
mod tests;
