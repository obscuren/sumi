//! Deferred repair requests. No observation authorizes mutation or certifies
//! recovery. Only reads on a published writable view can enqueue work.

pub(crate) mod fallback;
pub(crate) mod queue;
mod worker;
pub use worker::{RepairProgress, RepairWorker};

use crate::{Disk, FileRange, Pool, format::STAGE6, health::Cut};

/// What the request at the front of the repair queue is about. The
/// storage service reads it before a step and reports that step's outcome
/// (design Q9–Q10): to the file's owner for user contents, to private
/// history for metadata. It names no path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairSubject {
    /// The finding names no file: a tree, inode or other metadata block.
    Metadata,
    /// The first verified file identity reaching the damaged allocation.
    File(FileRange),
}

/// In-memory queue state. An empty queue does not mean the pool is healthy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RepairStatus {
    pub pending: usize,
    /// Targets proved unrepairable on this mount: known faults that a
    /// drained queue must not hide. A finished scrub retries them.
    pub refused: usize,
    /// Some work might have been lost. Only a new scan can restore coverage.
    pub needs_rescan: bool,
}

impl<D: Disk> Pool<D> {
    /// Number of durable exclusions on the attached device at admission.
    /// Two or more warrant a persistent device warning. A failed pool must
    /// be reopened to learn about a possibly interrupted ledger update.
    pub fn quarantined_regions(&self) -> usize {
        self.store.chunks().ledger().exclusions.len()
    }

    /// Exclusions in a ledger generation that no successful scrub has
    /// confirmed. A restart loses the queue that found them, so these
    /// call for a prompt full pass. Older exclusions are permanent and
    /// must not bring every later pass forward.
    pub fn unscrubbed_exclusions(&self) -> bool {
        let ledger = self.store.chunks().ledger();
        !ledger.exclusions.is_empty()
            && self.scrub_status().map_or(0, |s| s.ledger) < ledger.generation
    }

    /// Mount-local sequence for scheduling. A new fault can arrive
    /// even while a previous rescan is pending or a request is coalesced.
    pub fn repair_epoch(&self) -> u64 {
        self.store.repairs.epoch()
    }

    /// Cheap status, including after failure. Never opens or reads the disk.
    pub fn repair_status(&self) -> RepairStatus {
        RepairStatus {
            pending: self.store.repairs.len(),
            refused: self.store.repairs.refused(),
            needs_rescan: self.store.repairs.needs_rescan() || self.is_failed(),
        }
    }

    /// The repair worker could act now: a request is pending and nothing
    /// only a commit settles blocks it (an uncommitted change or a
    /// background job). The service lets it run before a commit for a known
    /// fault drops the request (K-I2).
    pub fn repair_runnable(&self) -> bool {
        STAGE6
            && self.store.repairs.len() != 0
            && !self.failed
            && !self.store.is_read_only()
            && !self.uncommitted()
            && !self.has_background_work()
    }

    /// Which filling of the repair queue is pending: it changes each time the
    /// queue goes from empty to non-empty, so a wait that began for an
    /// earlier filling, since drained, is not this one's (K-I2).
    pub fn repair_fill(&self) -> u64 {
        self.store.repairs.fills()
    }

    /// The subject of the next [`RepairWorker`] step, or `None` with an
    /// empty queue. Reads memory only.
    pub fn repair_subject(&self) -> Option<RepairSubject> {
        let request = self.store.repairs.front()?;
        Some(match request.finding.file {
            Some(file) => RepairSubject::File(file),
            None => RepairSubject::Metadata,
        })
    }

    /// The caller has either finished writable admission or published a
    /// durable slot. No fallible work may invalidate a successful commit.
    pub(crate) fn bind_repairs(&mut self, reopened: bool) {
        if !STAGE6 || self.store.is_read_only() {
            return;
        }
        if reopened {
            self.store.repairs.require_rescan();
        }
        match Cut::of(self) {
            Ok(cut) => {
                self.store.repairs.bind(cut);
                // A standing mark already carries the requests the rebind
                // dropped (the commit hook counted them).
                self.fault_saved();
            }
            Err(_) => self.store.repairs.reset(),
        }
    }
}
