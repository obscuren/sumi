//! A single verified live CoW replacement. All reservations and changes to
//! ownership stay in an isolated trial until the final batch is known.

use super::*;
use crate::repair::fallback::Source;
use crate::{FileRange, VolId};

impl<D: Disk> Pool<D> {
    /// Caller holds publication serialization and has confirmed the exact
    /// cut, live file and all retained owners. Never replace a snapshot.
    pub(crate) fn evacuate_live(
        &mut self,
        file: FileRange,
        from: BlockPtr,
        source: Option<&Source>,
    ) -> Result<u64, Error> {
        match self.evacuate_trial(file, from, source, false) {
            // No writes from a refused trial. Never retry a failed publication.
            Err(Error::NoSpace) if !self.failed => self.evacuate_trial(file, from, source, true),
            other => other,
        }
    }

    fn evacuate_trial(
        &mut self,
        file: FileRange,
        from: BlockPtr,
        source: Option<&Source>,
        emergency: bool,
    ) -> Result<u64, Error> {
        self.maintenance_ready()?;
        if file.snapshot.is_some() {
            return Err(Error::Busy);
        }
        let mut matches = self.vols.live.iter().filter(|(_, v)| v.uuid == file.volume);
        let Some((&id, v)) = matches.next() else {
            return Err(Error::Busy);
        };
        if matches.next().is_some() {
            return Err(Error::Busy);
        }
        let vol = VolId(id);
        let map = self.store.chunks();
        let index = from.addr / map.chunk_blocks();
        if !map.retired(index) {
            return Err(Error::Busy);
        }
        let kind = match (map.get(index).map(|c| c.kind), v.room.copies) {
            (Some(ChunkKind::Data), 1) => ChunkKind::Data,
            (Some(ChunkKind::DataDup), 1 | 2) | (Some(ChunkKind::Data), 2) => ChunkKind::DataDup,
            _ => return Err(Error::Invalid),
        };

        // A direct read of the complete unit on the current map. Exact
        // historical bytes are the only fallback when neither copy verifies.
        let bytes = match self.store.inspect_replicas(&from, None)?.bytes {
            Ok(bytes) => bytes,
            Err(DamageKind::Checksum | DamageKind::Unreadable) => {
                let plan = source.ok_or(Error::NotFound)?;
                crate::check::finish(plan.read(&mut self.store))?.ok_or(Error::NotFound)?
            }
            Err(why) => return Err(damaged(from.addr, why)),
        };

        let cap = self.limits(vol)?.limit;
        let prior = if cap == 0 {
            0
        } else {
            self.volume_usage(vol, self.last)?.charged()
        };
        self.publish_verified(None, (cap != 0).then_some((vol, prior.max(cap))), |trial| {
            if emergency {
                trial.store.space_mut().begin_emergency(kind)?;
            }
            let to = trial.replace_extent(vol, file.object, file.offset, from, kind, &bytes)?;
            Ok(Some((to, bytes)))
        })
    }

    pub(crate) fn maintenance_ready(&self) -> Result<(), Error> {
        self.writable()?;
        if !STAGE6
            || self.policy.preview
            || self.uncommitted()
            || self.has_background_work()
            || self.history.submission_meta() != 0
            || self.history.audit_meta() != 0
            || self.space_rebuilt.is_some()
            || self.shorten_due
            || !self.store.space().held().is_empty()
            || self.ring.blind()
        {
            return Err(Error::Busy);
        }
        Ok(())
    }

    /// Stage a single maintenance transaction, including any job record.
    /// The caller validates authority and the selected generation before
    /// entering. Only the evacuation path can request recovery capacity.
    pub(crate) fn publish_verified(
        &mut self,
        now: Option<u64>,
        limit: Option<(VolId, u64)>,
        change: impl FnOnce(
            &mut Pool<crate::quota::Trial<'_>>,
        ) -> Result<Option<(BlockPtr, Vec<u8>)>, Error>,
    ) -> Result<u64, Error> {
        self.maintenance_ready()?;
        let n = self.next_commit()?;
        let time = now.map_or(self.time, |t| self.record_time(t));
        let mut trial = self.trial();
        let data = change(&mut trial)?;
        let emergency = trial.store.space().using_emergency();
        trial.materialise()?;
        trial.store.space_mut().end_emergency();
        trial.store.space_mut().set_logging(false);
        if let Some((vol, max)) = limit
            && trial.measure(vol)?.charged() > max
        {
            return Err(Error::NoSpace);
        }
        // Check bootstrap size, commit room and the full destination
        // before any physical write. Do not shorten history to make room.
        trial.slot(n, time)?.encode()?;
        if !trial.store.space().publication_room() {
            return Err(Error::NoSpace);
        }
        let writes = trial.store.disk_mut().take_writes();
        if writes.is_empty() {
            return Err(Error::Invalid);
        }
        if let Some((to, bytes)) = data {
            for at in trial
                .store
                .writable_copies(to.addr, to.blocks)?
                .into_iter()
                .flatten()
            {
                if writes.get(&(at * BLOCK as u64)) != Some(&bytes) {
                    return Err(Error::Invalid);
                }
            }
        }
        let Pool {
            store,
            policy,
            cache,
            chunk_tree,
            pool_tree,
            vols,
            history,
            ro_compat,
            chunk_items,
            pend_items,
            freed_lists,
            pend_new,
            pend_synced,
            dirty_chunks,
            events,
            ..
        } = trial;
        let (space, store_events, _, _) = store.detach();
        if !store_events.is_empty() || !events.is_empty() {
            return Err(Error::Busy);
        }
        self.validate_placement(&writes, space.chunks(), emergency)?;
        // From here to successful slot publication any failure stops the
        // session. Staging never overwrites the source or a retained owner.
        let result = self.write_replacement(&writes);
        self.settled(result)?;
        *self.store.space_mut() = space;
        self.policy = policy;
        self.policy.preview = false;
        self.cache = cache;
        self.chunk_tree = chunk_tree;
        self.pool_tree = pool_tree;
        self.vols = vols;
        self.history = history;
        self.ro_compat = ro_compat;
        self.chunk_items = chunk_items;
        self.pend_items = pend_items;
        self.freed_lists = freed_lists;
        self.pend_new = pend_new;
        self.pend_synced = pend_synced;
        self.dirty_chunks = dirty_chunks;
        let result = self.publish_trees(n, time, true);
        let k = self.settled(result)?;
        if let Some(now) = now {
            self.clock = Some(now);
        }
        Ok(k)
    }

    /// Verify the physical write set against the original allocation.
    /// A bit set in that image includes pending and historical holds.
    fn validate_placement(
        &self,
        writes: &BTreeMap<u64, Vec<u8>>,
        planned: &crate::chunks::ChunkMap,
        emergency: bool,
    ) -> Result<(), Error> {
        let map = self.store.chunks();
        let (lo, hi) = map.data_region();
        let mut end = lo;
        for (&off, bytes) in writes {
            let at = off / BLOCK as u64;
            let blocks = bytes.len() as u64 / BLOCK as u64;
            if !off.is_multiple_of(BLOCK as u64)
                || !bytes.len().is_multiple_of(BLOCK)
                || blocks == 0
                || blocks > u64::from(crate::BIG)
                || at < end
                || map.excluded(at, blocks)
            {
                return Err(Error::Invalid);
            }
            end = at.checked_add(blocks).ok_or(Error::Invalid)?;
            // Each write must lie wholly inside one eligible stripe of
            // the new map. A borrower may use only the committed SYSTEM
            // allowance and its canonical recovery stripes.
            let (&start, &index) = planned
                .stripes
                .range(..=at)
                .next_back()
                .ok_or(Error::Invalid)?;
            let chunk = planned.get(index).ok_or(Error::Invalid)?;
            let eligible = match (emergency, chunk.kind) {
                (false, _) => end <= hi,
                (true, ChunkKind::System) => map.get(index) == Some(chunk),
                (true, _) => planned.is_claim(chunk),
            };
            if !eligible || end - start > planned.chunk_blocks() || planned.retired(index) {
                return Err(Error::Invalid);
            }
            for pos in at..end {
                if let Some((&start, &index)) = map.stripes.range(..=pos).next_back()
                    && pos - start < map.chunk_blocks()
                {
                    let bit = pos - start;
                    let data = self.store.space().bitmap(index).ok_or(Error::Invalid)?;
                    if map.retired(index)
                        || data
                            .get((bit / 8) as usize)
                            .is_none_or(|b| b & (1 << (bit % 8)) != 0)
                    {
                        return Err(Error::Invalid);
                    }
                }
            }
        }
        Ok(())
    }

    fn write_replacement(&mut self, writes: &BTreeMap<u64, Vec<u8>>) -> Result<(), Error> {
        if checked_header(self.store.disk_mut()) != Ok(self.label) {
            return Err(Error::ReadOnly);
        }
        self.confirm_ledger(Mode::ReadWrite)?;
        for (&off, data) in writes {
            self.store
                .disk_mut()
                .write(off, data)
                .map_err(Error::Disk)?;
        }
        self.store.flush()?;
        let mut readback = Vec::new();
        for (&off, data) in writes {
            readback.resize(data.len(), 0);
            self.store
                .disk_mut()
                .read(off, &mut readback)
                .map_err(Error::Disk)?;
            if &readback != data {
                return Err(Error::Disk(DiskError::Io));
            }
        }
        if checked_header(self.store.disk_mut()) != Ok(self.label) {
            return Err(Error::ReadOnly);
        }
        self.confirm_ledger(Mode::ReadWrite)
    }
}
