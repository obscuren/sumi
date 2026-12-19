//! What a health publication (snapshot/timing/health.rs, format "Revision
//! 6 health events") carries of the integrity state. A health event is a
//! maintenance publication like a checkpoint, and a restart after it must
//! not improve health (design Q3) or contradict the durable event it
//! published: a `FileDamaged` entry beside a healthy pool. So it carries
//! both pool-level integrity items as an ordinary commit would:
//!
//! - the known-fault mark at (0, 38, 2) (fault.rs): set at its commit when
//!   a fault is known and no mark stands, never moved and never retired
//!   (only a checkpoint retires a covered mark);
//! - the unsaved filter at (0, 38, 1) (unsaved.rs): grown by every
//!   identity with unsaved evidence, never shrunk (only a checkpoint sets
//!   it exactly).
//!
//! Both are computed from this pool's live table and repair queue before
//! the trial, whose forked store holds neither, and written in it. Unlike
//! an ordinary commit, a publication without room for them fails as a
//! whole (`NoSpace`, retried later), so a health event is never durable
//! without them. They reserve as the publication does: from the normal
//! allowance for an event, from the freeing allowance for an
//! acknowledgement alone, which only removes a notice. Nothing here reads or changes the repair queue beyond the
//! fault mark's own reads, its epoch or the scrub record (K-M1). Health
//! waits while repairs are pending, so no request is dropped either.
use super::Unsaved;
use crate::{Disk, Error, Pool, allocator::Purpose, format::STAGE6};

/// The changes to stage: (before, after) for the mark, and the grown filter.
pub(crate) struct Carry {
    fault: (Option<u64>, Option<u64>),
    unsaved: Option<Unsaved>,
    before: Option<Unsaved>,
}

impl<D: Disk> Pool<D> {
    /// What the next publication must carry, from memory only.
    pub(crate) fn integrity_carry(&self) -> Result<Carry, Error> {
        let before = self.history.records.integrity_unsaved.clone();
        if !STAGE6 || self.policy.preview || self.store.is_read_only() {
            let mark = self.history.records.integrity_fault;
            return Ok(Carry {
                fault: (mark, mark),
                unsaved: None,
                before,
            });
        }
        Ok(Carry {
            fault: self.fault_next(false, None, false)?,
            unsaved: self.unsaved_grown(),
            before,
        })
    }

    /// Stage `carry` in the publication's trial, after its other changes.
    pub(crate) fn stage_carry(&mut self, carry: &Carry, purpose: Purpose) -> Result<(), Error> {
        self.reserve_fault(carry.fault, purpose)?;
        self.write_fault(carry.fault)?;
        if let Some(next) = &carry.unsaved {
            self.reserve_unsaved(carry.before.as_ref(), Some(next), purpose)?;
            self.write_unsaved(carry.before.as_ref(), Some(next.clone()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
std::thread_local! {
    /// Tests only: the allowance of each reservation for a change of the
    /// known-fault mark or the unsaved filter, in order.
    pub(crate) static RESERVED: core::cell::RefCell<alloc::vec::Vec<Purpose>> =
        const { core::cell::RefCell::new(alloc::vec::Vec::new()) };
}
