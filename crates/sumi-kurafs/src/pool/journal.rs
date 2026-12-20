//! A pinned scrub reads the exact ring at the beginning of the pass.
//! Normal publication may replace slots while the checker is suspended.
//! Remember only the first preimage of each such slot, up to 148 pages.
//! An unreadable slot is a failed observation, never a zero page.
use crate::{BLOCK, Disk, DiskError, Pool};
use alloc::{boxed::Box, collections::BTreeMap};
pub(crate) type Slots = BTreeMap<u64, Option<Result<Box<[u8; BLOCK]>, DiskError>>>;

impl<D: Disk> Pool<D> {
    pub(super) fn save_scrub_slot(&mut self, block: u64) -> Result<(), crate::Error> {
        if self.scrub.strong_count() == 0 {
            self.saved_slots.clear();
            return Ok(());
        }
        let off = block * BLOCK as u64;
        if let alloc::collections::btree_map::Entry::Vacant(slot) = self.saved_slots.entry(off) {
            let mut page = Box::new([0; BLOCK]);
            let found = self.store.disk_mut().read(off, page.as_mut());
            if let Err(DiskError::Gone) = found {
                return Err(crate::Error::Disk(DiskError::Gone));
            }
            slot.insert(Some(found.map(|_| page)));
        }
        Ok(())
    }
    /// Keep a marker after handoff so that the next ring wrap does
    /// not require another read or a second saved page for this slot.
    pub(crate) fn handoff_slots(&mut self, target: &mut Slots) {
        if target.len() == self.saved_slots.len() {
            return;
        }
        for (&off, record) in &mut self.saved_slots {
            if record.is_some() {
                target.insert(off, record.take());
            }
        }
    }
}
