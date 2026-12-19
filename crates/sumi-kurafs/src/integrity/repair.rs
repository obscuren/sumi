//! Repair outcomes as evidence. The repair worker calls these after its
//! serialized write and readback. Evidence never feeds back into the
//! repair queue, its refusals or the scrub record.
use crate::{Disk, Pool, ReplicaFault, ReplicaFinding, VolId};

impl<D: Disk> Pool<D> {
    /// The local check found no readable copy, even if an earlier read
    /// observed a good twin. Record every placed copy as unavailable.
    /// Evidence only: the caller keeps the queue's rescan rule.
    pub(crate) fn note_no_source(&mut self, f: &ReplicaFinding, live: Option<VolId>) {
        let Some((vol, file)) = live.zip(f.file) else {
            return;
        };
        let Ok(copies) = self.store.chunks().locate(f.pointer.addr, f.pointer.blocks) else {
            return;
        };
        for (i, copy) in copies.into_iter().enumerate() {
            if copy.is_some() {
                self.store
                    .integrity
                    .note_fault(vol, file, f.pointer, i as u8, true);
            }
        }
        self.store
            .integrity
            .failed(vol, file, f.pointer, f.fault.replica);
    }

    /// An exact in-place rewrite, or a target found already good, was
    /// reread from storage. `other` is a bad twin the reread found.
    pub(crate) fn note_rewrite(
        &mut self,
        f: &ReplicaFinding,
        live: Option<VolId>,
        other: Option<ReplicaFault>,
        written: bool,
        utc_ns: u64,
    ) {
        let Some((vol, file)) = live.zip(f.file) else {
            return;
        };
        if let Some(bad) = other {
            self.store
                .integrity
                .note_fault(vol, file, f.pointer, bad.replica, false);
        }
        self.store
            .integrity
            .verified(vol, file, f.pointer, f.fault.replica, written, utc_ns);
    }

    /// A relocation's independent readback covered every new stripe.
    pub(crate) fn note_relocated(&mut self, f: &ReplicaFinding, live: Option<VolId>, utc_ns: u64) {
        let Some((vol, file)) = live.zip(f.file) else {
            return;
        };
        for replica in 0..2 {
            self.store
                .integrity
                .verified(vol, file, f.pointer, replica, true, utc_ns);
        }
    }

    /// The rewrite did not verify or its result is uncertain. The target
    /// was bad before the attempt even if no read of this mount saw it,
    /// as for a scrub finding, so record that first.
    pub(crate) fn note_repair_failed(&mut self, f: &ReplicaFinding, live: Option<VolId>) {
        if let Some((vol, file)) = live.zip(f.file) {
            let integrity = &mut self.store.integrity;
            integrity.note_fault(vol, file, f.pointer, f.fault.replica, false);
            integrity.failed(vol, file, f.pointer, f.fault.replica);
        }
    }
}
