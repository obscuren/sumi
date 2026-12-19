//! In-memory evidence on a read-only mount (6I-10; owner ruling 2026-12-19
//! (b), design Q10). The mounting service opts in once, after it opens the
//! pool `ReadOnly`. From then on ordinary reads of that pool note bad
//! copies, damaged units and dated coverage in the evidence table, and a
//! fault no live file can carry (metadata, a snapshot read) in the
//! known-fault flag, as a writable mount would. Nothing is queued: no
//! repair, no refusal. Nothing is written: no checkpoint, no known-fault
//! mark, no loss or unsaved filter, no ring entry or notice. The findings
//! are lost at unmount, so a later writable mount can look healthier (an
//! accepted Q3 limit).
//!
//! Only the mount's own store holds the opt-in: readers, scan, repair and
//! recovery views, trials and forks start without it, and resolving a
//! file's evidence holds it off (evidence.rs).
use crate::{Disk, Error, Mode, Pool, format::STAGE6};

impl<D: Disk> Pool<D> {
    /// Keep health findings of this read-only mount in memory (module
    /// docs). `Invalid` unless the pool was opened `ReadOnly`, its store
    /// never writes and it has not failed. Only the service that mounted
    /// the pool calls this; asking again changes nothing.
    pub fn observe_read_only_mount(&mut self) -> Result<(), Error> {
        if !STAGE6 || self.mode() != Mode::ReadOnly || !self.store.is_read_only() || self.failed {
            return Err(Error::Invalid);
        }
        self.store.set_observing(true);
        Ok(())
    }

    /// Whether this read-only mount keeps its findings in memory only
    /// ([`Pool::observe_read_only_mount`]): they are lost at unmount.
    pub fn observing_in_memory(&self) -> bool {
        self.store.observing() && self.store.is_read_only()
    }
}
