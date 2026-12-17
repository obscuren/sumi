//! Independent, nonmutating proof for a proposed physical repair.
//! A pending flag, a cached page or an old finding cannot stand in for
//! an exact pointer obtained from a verified parent under the current cut.

use super::{Root, finish};
use crate::{
    DamageKind, Disk, DiskError, Error, Mode, OpenError, Pool,
    format::{BlockPtr, STAGE6, Slot},
    pool::{self, damaged, written_root},
    ring::read_ring_steps,
};
use crate::{
    FileRange,
    repair::fallback::{Search, Source},
};
use alloc::collections::{BTreeMap, BTreeSet};

impl<D: Disk> Pool<D> {
    /// Verify that a parent in the current retained set names this exact
    /// allocation, and that every other owner and allocation agrees. For a
    /// read-only revision 6 inspection at the newest cut. This only tests
    /// ownership. It neither examines the data nor grants a write token.
    pub fn verify_ownership(&mut self, ptr: &BlockPtr) -> Result<(), Error> {
        finish(self.repair_authority(ptr, None)).map(|_| ())
    }

    /// The caller must serialize publication and revalidate the physical
    /// source and destination before any write. Never cache this result.
    pub(crate) async fn repair_authority(
        &mut self,
        ptr: &BlockPtr,
        file: Option<(u64, FileRange)>,
    ) -> Result<Option<Source>, Error> {
        self.usable()?;
        if !STAGE6 || !self.store.is_read_only() || self.uncommitted() {
            return Err(Error::Invalid);
        }
        if self.ring.blind()
            || !self.unread_bitmaps.is_empty()
            || self.space_rebuilt.is_some()
            || !self.store.space().held().is_empty()
        {
            return Err(Error::ReadOnly);
        }
        let slots = self.authority_slots().await?;
        let roots: alloc::vec::Vec<_> = slots.values().rev().map(Root::from).collect();
        let search = Search::start(&mut self.store, *ptr, file).await?;
        let w = self.walk_roots(&roots, &[], false, search).await?;
        if w.unreadable || !w.bad_pages.is_empty() {
            return Err(Error::Disk(DiskError::Io));
        }
        if !w.proven()
            || w.blind_root
            || w.seen.get(&ptr.addr).is_none_or(|s| s.bad || s.ptr != *ptr)
            || w.last_objects
                .iter()
                .any(|(id, obj)| self.vols.live.get(id).is_none_or(|v| *obj >= v.next_obj))
        {
            return Err(damaged(ptr.addr, DamageKind::Tree));
        }
        let (leaked, doubly, _, _) = w.compare(&self.store, &BTreeSet::new()).await;
        if leaked != 0 || doubly != 0 {
            return Err(damaged(ptr.addr, DamageKind::Tree));
        }
        // A new publication can change even the set of old roots without
        // changing either of the selected trees (idle commits and rewind).
        if self.authority_slots().await? != slots {
            return Err(Error::Busy);
        }
        Ok(w.search.and_then(|s| s.found))
    }

    async fn authority_slots(&mut self) -> Result<BTreeMap<u64, Slot>, Error> {
        let header = pool::checked_header(self.store.disk_mut()).map_err(|why| match why {
            OpenError::Disk(e) => Error::Disk(e),
            _ => Error::ReadOnly,
        })?;
        if header != self.label {
            return Err(Error::ReadOnly);
        }
        let device = *self.selected_device()?;
        let found = read_ring_steps(self.store.disk_mut(), header.pool_blocks)
            .await
            .map_err(Error::Disk)?;
        if found.ring.blind()
            || found.conflicting_roots
            || !pool::supports_incompat(found.incompat, found.common_incompat)
            || found.ro_compat & !pool::KNOWN_RO_COMPAT != 0
            || found.common_device != Some(device)
        {
            return Err(Error::ReadOnly);
        }
        let selected = found.slots.get(&self.last).ok_or(Error::Busy)?;
        if found.ring.kept() != self.ring.kept()
            || found.ring.newest().is_none_or(|h| h.commit != self.last)
            || selected.pool_root != written_root(&self.pool_tree)?
            || selected.chunk_root != written_root(&self.chunk_tree)?
            || selected.ro_compat != self.ro_compat
        {
            return Err(Error::Busy);
        }
        // Apply writable ledger policy without ever opening writable.
        pool::read_ledger(self.store.disk_mut(), &header, device, Mode::ReadWrite)?;
        Ok(found.slots)
    }
}
