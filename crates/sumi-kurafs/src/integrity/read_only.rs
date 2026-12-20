//! In-memory evidence on a read-only mount (6I-10; owner ruling 2026-12-19
//! (b), design Q10). The mounting service opts in once, after it opens the
//! pool `ReadOnly`. From then on ordinary reads of that pool note bad
//! copies, damaged units and dated coverage in the evidence table, and a
//! fault no live file can carry (metadata, a snapshot read) in the
//! known-fault flag, as a writable mount would. Nothing is queued: no
//! repair, no refusal. Nothing is written: no checkpoint, no known-fault
//! mark, no loss or unsaved filter, no ring entry or notice. The findings
//! are lost at unmount, so a later writable mount can look healthier
//! (this follows from ruling (b)).
//!
//! Only the mount's own store holds the opt-in: readers, scan, repair and
//! recovery views, trials and forks start without it, and resolving a
//! file's evidence (evidence.rs) and a salvage read (data/salvage.rs) hold
//! it off with [`Pool::hold_quiet`].
use crate::{Disk, Error, Mode, Pool, format::STAGE6};

/// The store held read-only and not observing while this lives
/// ([`Pool::hold_quiet`]); dropping it restores both switches, on every
/// return path.
pub(crate) struct Quiet<'a, D: Disk> {
    pub(crate) pool: &'a mut Pool<D>,
    read_only: bool,
    observing: bool,
}

impl<D: Disk> Quiet<'_, D> {
    /// Whether the store was read-only before the hold.
    pub(crate) fn was_read_only(&self) -> bool {
        self.read_only
    }
}

impl<D: Disk> Drop for Quiet<'_, D> {
    fn drop(&mut self) {
        self.pool.store.set_read_only(self.read_only);
        self.pool.store.set_observing(self.observing);
    }
}

impl<D: Disk> Pool<D> {
    /// Keep health findings of this read-only mount in memory (module
    /// docs). `Invalid` unless the pool was opened `ReadOnly`, its store
    /// never writes and it has not failed. A recovery view's pool passes
    /// the same check, so only the service that mounted the pool calls
    /// this, on its own mount (K-I1); asking again changes nothing.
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

    /// Holds the store read-only and not observing until the guard drops,
    /// then restores both as they were: reads through `guard.pool` meanwhile
    /// note no evidence, set no known fault and queue no repair, even on a
    /// read-only mount that opted in. A metadata node read meanwhile stays
    /// in the node cache, so a bad copy it met is queued only when a later
    /// read misses the cache or a scrub finds it.
    pub(crate) fn hold_quiet(&mut self) -> Quiet<'_, D> {
        let read_only = self.store.is_read_only();
        let observing = self.store.observing();
        self.store.set_read_only(true);
        self.store.set_observing(false);
        Quiet {
            pool: self,
            read_only,
            observing,
        }
    }
}
