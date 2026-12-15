//! Isolated admission. Dirty nodes, pending releases and allocator reservations
//! belong to the same generation. Nothing in the trial can write the real disk.
use super::*;
use crate::quota::Trial;

impl<D: Disk> Pool<D> {
    pub(crate) fn trial(&mut self) -> Pool<Trial<'_>> {
        Pool {
            policy: self.policy.for_trial(),
            store: self.store.fork(),
            cache: self.cache.clone(),
            chunk_tree: self.chunk_tree.clone(),
            pool_tree: self.pool_tree.clone(),
            vols: self.vols.clone(),
            history: self.history.clone(),
            label: self.label,
            ring: self.ring.clone(),
            last_slot: self.last_slot.clone(),
            devices: self.devices.clone(),
            chunk_items: self.chunk_items.clone(),
            pend_items: self.pend_items.clone(),
            freed_lists: self.freed_lists.clone(),
            pend_new: self.pend_new.clone(),
            dirty_chunks: self.dirty_chunks.clone(),
            unread_bitmaps: self.unread_bitmaps.clone(),
            mode: self.mode,
            last: self.last,
            time: self.time,
            clock: self.clock,
            next: self.next,
            compat: self.compat,
            ro_compat: self.ro_compat,
            pend_synced: self.pend_synced,
            failed: self.failed,
            shorten_due: self.shorten_due,
            space_rebuilt: self.space_rebuilt,
            freed_pages: self.freed_pages,
            #[cfg(test)]
            fallbacks: 0,
            events: Vec::new(),
        }
    }
}

impl Pool<Trial<'_>> {
    pub(crate) fn materialise(&mut self) -> Result<(), Error> {
        if self.uncommitted() {
            let n = self.next_commit()?;
            self.step_work(n)?;
            self.write_trees(n)?;
        }
        Ok(())
    }
}
