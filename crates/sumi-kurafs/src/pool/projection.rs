//! Isolated admission. Dirty nodes, pending releases and allocator reservations
//! belong to the same generation. Nothing in the trial can write the real disk.
use super::*;
use crate::quota::Trial;

impl<D: Disk> Pool<D> {
    pub(crate) fn trial(&mut self) -> Pool<Trial<'_>> {
        self.view_with(Store::fork)
    }
    fn view_with<'a, T: Disk>(
        &'a mut self,
        f: impl FnOnce(&'a mut Store<D>) -> Store<T>,
    ) -> Pool<T> {
        Pool {
            policy: self.policy.for_trial(),
            // Project the same releases without extending the hold.
            // Shortening in a trial invalidates only its own weak link.
            scrub: self.scrub.clone(),
            saved_slots: Default::default(),
            store: f(&mut self.store),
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
            install: self.install,
            #[cfg(test)]
            fallbacks: 0,
            events: Vec::new(),
        }
    }
}

impl<D: Disk + Clone> Pool<D> {
    pub(crate) fn scan_view<T: Disk>(&mut self, wrap: impl FnOnce(D) -> T) -> Pool<T> {
        let mut view = self.view_with(|s| s.map_reader(wrap));
        view.mode = Mode::ReadOnly;
        view.history.discard_reader_pins();
        view
    }

    /// A repair must cancel before reading again if the writer changes
    /// cut or session. The view pins no root. Its read-only disk clone
    /// must refer to the same serialized device.
    pub(crate) fn repair_read_view(&mut self) -> Result<Self, Error> {
        if self.uncommitted() || self.space_rebuilt.is_some() {
            return Err(Error::Busy);
        }
        let mut view = self.checked_read_view()?;
        view.history.discard_reader_pins();
        Ok(view)
    }

    /// Capture the accepted state for the duration of a single recovery
    /// request. The caller must drop this view before resuming normal work.
    /// No background work, purge, rewind shortening or unrelated writer is
    /// allowed in that interval. Both new generations retain the base root.
    /// The disk clone must point to the same serialized device.
    pub fn recovery_read_view(&mut self) -> Result<Self, Error> {
        self.checked_read_view()
    }

    fn checked_read_view(&mut self) -> Result<Self, Error> {
        self.writable()?;
        if self.has_background_work() || self.ring.blind() || !self.store.space().held().is_empty()
        {
            return Err(Error::Busy);
        }
        let mut other = self.view_with(Store::reader);
        other.mode = Mode::ReadOnly;
        Ok(other)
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
