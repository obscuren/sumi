//! Deferred repair requests. No observation authorizes mutation or certifies
//! recovery. Only reads on a published writable view can enqueue work.

pub(crate) mod fallback;
pub(crate) mod queue;
mod worker;
pub use worker::{RepairProgress, RepairWorker};

use crate::{Disk, Pool, format::STAGE6, health::Cut};

/// In-memory queue state. An empty queue does not mean the pool is healthy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RepairStatus {
    pub pending: usize,
    /// Some work might have been lost. Only a new scan can restore coverage.
    pub needs_rescan: bool,
}

impl<D: Disk> Pool<D> {
    /// Cheap status, including after failure. Never opens or reads the disk.
    pub fn repair_status(&self) -> RepairStatus {
        RepairStatus {
            pending: self.store.repairs.len(),
            needs_rescan: self.store.repairs.needs_rescan() || self.is_failed(),
        }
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
            Ok(cut) => self.store.repairs.bind(cut),
            Err(_) => {
                self.store.repairs = queue::Queue::default();
                self.store.repairs.require_rescan();
            }
        }
    }
}
