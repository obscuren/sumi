//! A single verified live CoW replacement. All reservations and changes to
//! ownership stay in an isolated trial until the final batch is known.

use super::*;
use crate::{
    FileRange, VolId,
    check::checkpoint,
    quota::{Limits, Trial},
    repair::fallback::Source,
};

/// A checked charge for one exact trial. The writer must produce the
/// same slot and every byte of the same write set before using it.
pub(crate) struct Charge {
    volume: VolId,
    limits: Limits,
    after: u64,
    emergency: bool,
    digest: blake3::Hash,
}

impl Pool<Trial<'_>> {
    fn stage_evacuation(
        &mut self,
        vol: VolId,
        file: FileRange,
        from: BlockPtr,
        kind: ChunkKind,
        bytes: &[u8],
        emergency: bool,
    ) -> Result<BlockPtr, Error> {
        if emergency {
            self.store.space_mut().begin_emergency(kind)?;
        }
        self.replace_extent(vol, file.object, file.offset, from, kind, bytes)
    }

    /// Only a replacement can change a volume tree. Policy and job
    /// records change pool metadata alone. Derive which volume needs
    /// admission from the trial, before the volume phase cleans it.
    fn stage_owners(&mut self, n: u64) -> Result<Option<VolId>, Error> {
        if self.has_background_work() || !self.uncommitted() {
            return Err(Error::Busy);
        }
        let mut changed = self.vols.live.iter().filter_map(|(&id, vol)| {
            (vol.tree.is_dirty() || !vol.data.is_empty() || !vol.let_go.is_empty())
                .then_some(VolId(id))
        });
        let volume = changed.next();
        if changed.next().is_some() {
            return Err(Error::Busy);
        }
        self.step_work(n)?;
        self.write_owners(n)?;
        Ok(volume)
    }

    fn finish_maintenance(
        &mut self,
        n: u64,
        time: u64,
        charged: Option<(VolId, u64)>,
    ) -> Result<blake3::Hash, Error> {
        if self.ro_compat & crate::format::history::POLICY_RO != 0 {
            self.install_maintenance_policy(charged)?;
        }
        if !self.write_metadata(n)? {
            return Err(Error::Invalid);
        }
        self.store.space_mut().end_emergency();
        self.store.space_mut().set_logging(false);
        // Preflight bootstrap size and commit room without shortening history.
        let slot = self.slot(n, time)?.encode()?;
        if !self.store.space().publication_room() {
            return Err(Error::NoSpace);
        }
        Ok(blake3::hash(&slot))
    }
}

fn seal(slot: blake3::Hash, writes: &BTreeMap<u64, Vec<u8>>) -> blake3::Hash {
    let mut digest = blake3::Hasher::new();
    digest.update(slot.as_bytes());
    for (offset, bytes) in writes {
        digest.update(&offset.to_le_bytes());
        digest.update(&(bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    digest.finalize()
}

impl<D: Disk> Pool<D> {
    /// A concurrent writer on another volume can change placement. Use
    /// only the measured charge of the unchanged target and its holders
    /// across yields. Rebuild and seal this one batch on the current cut.
    pub(crate) fn project_conversion(
        &mut self,
        volume: VolId,
        prior: u64,
        from: BlockPtr,
        shared: bool,
        change: impl FnOnce(&mut Pool<Trial<'_>>) -> Result<BlockPtr, Error>,
    ) -> Result<Charge, Error> {
        self.maintenance_ready()?;
        if self.changing_membership(volume) {
            return Err(Error::Busy);
        }
        let limits = self.limits(volume)?;
        let n = self.next_commit()?;
        let time = self.time;
        let mut trial = self.trial();
        if trial.vget(volume, &crate::clone::key(from.addr))?.is_some() != shared {
            return Err(Error::Busy);
        }
        let to = change(&mut trial)?;
        let v = trial.vol(volume)?;
        if v.let_go != [from]
            || !v.data.is_empty()
            || !v.tree.is_dirty()
            || from.kind != crate::format::KIND_DATA
            || to.kind != from.kind
            || to.blocks != from.blocks
            || to.birth != n
            || to.checksum != from.checksum
            || trial.store.space().using_emergency()
        {
            return Err(Error::Invalid);
        }
        let credit = if shared {
            0
        } else {
            trial.conversion_credit(volume, from, n)
        };
        let data = prior
            .checked_sub(credit)
            .ok_or(Error::Invalid)?
            .checked_add(crate::quota::bytes(trial.store.chunks(), to))
            .ok_or(Error::TooBig)?;
        trial.policy.conversion_charge = Some((volume, data));
        if trial.stage_owners(n)? != Some(volume) {
            return Err(Error::Busy);
        }
        let (_, after) = trial
            .policy
            .conversion_charge
            .take()
            .ok_or(Error::Invalid)?;
        if limits.limit != 0 && after > limits.limit.max(prior) {
            return Err(Error::NoSpace);
        }
        let slot = trial.finish_maintenance(n, time, Some((volume, after)))?;
        let digest = seal(slot, &trial.store.disk_mut().take_writes());
        Ok(Charge {
            volume,
            limits,
            after,
            emergency: false,
            digest,
        })
    }

    /// The caller measured prior ownership at the same cut. Only the
    /// disposable overlay can write, never the suspended disk clone.
    pub(crate) async fn project_charge(
        &mut self,
        volume: VolId,
        prior: u64,
        change: impl FnOnce(&mut Pool<Trial<'_>>) -> Result<(), Error>,
    ) -> Result<Charge, Error> {
        if self.mode != Mode::ReadOnly || !self.store.is_read_only() {
            return Err(Error::Invalid);
        }
        let limits = self.limits(volume)?;
        let n = self.next_commit()?;
        let time = self.time;
        checkpoint().await;
        let mut trial = self.trial();
        trial.mode = Mode::ReadWrite;
        change(&mut trial)?;
        let emergency = trial.store.space().using_emergency();
        if trial.stage_owners(n)? != Some(volume) {
            return Err(Error::Busy);
        }
        let after = trial.measure_steps(volume).await?.charged();
        if limits.limit != 0 && after > limits.limit.max(prior) {
            return Err(Error::NoSpace);
        }
        checkpoint().await;
        let slot = trial.finish_maintenance(n, time, Some((volume, after)))?;
        let digest = seal(slot, &trial.store.disk_mut().take_writes());
        checkpoint().await;
        Ok(Charge {
            volume,
            limits,
            after,
            emergency,
            digest,
        })
    }

    pub(crate) async fn project_evacuation(
        &mut self,
        volume: VolId,
        file: FileRange,
        from: BlockPtr,
        source: Option<&Source>,
    ) -> Result<Option<Charge>, Error> {
        let limits = self.limits(volume)?;
        if limits.limit == 0 && limits.reserve == 0 {
            return Ok(None);
        }
        let prior = if limits.limit == 0 {
            0
        } else {
            self.measure_steps(volume).await?.charged()
        };
        let (vol, kind, bytes) = self.evacuation_source(file, from, source)?;
        if vol != volume {
            return Err(Error::Busy);
        }
        for emergency in [false, true] {
            let result = self
                .project_charge(vol, prior, |trial| {
                    trial.stage_evacuation(vol, file, from, kind, &bytes, emergency)?;
                    Ok(())
                })
                .await;
            match result {
                Err(Error::NoSpace) if !emergency => continue,
                other => return other.map(Some),
            }
        }
        Err(Error::Invalid)
    }

    /// Caller holds publication serialization and has confirmed the exact
    /// cut, live file and all retained owners. Never replace a snapshot.
    pub(crate) fn evacuate_live(
        &mut self,
        file: FileRange,
        from: BlockPtr,
        source: Option<&Source>,
        charge: Option<Charge>,
    ) -> Result<u64, Error> {
        self.maintenance_ready()?;
        let emergency = charge.as_ref().is_some_and(|p| p.emergency);
        let proven = charge.is_some();
        match self.evacuate_trial(file, from, source, emergency, charge) {
            // No writes from a refused trial. Never retry a failed publication.
            Err(Error::NoSpace) if !proven && !self.failed => {
                self.evacuate_trial(file, from, source, true, None)
            }
            other => other,
        }
    }

    fn evacuate_trial(
        &mut self,
        file: FileRange,
        from: BlockPtr,
        source: Option<&Source>,
        emergency: bool,
        charge: Option<Charge>,
    ) -> Result<u64, Error> {
        let (vol, kind, bytes) = self.evacuation_source(file, from, source)?;
        self.publish_verified(None, charge, |trial| {
            let to = trial.stage_evacuation(vol, file, from, kind, &bytes, emergency)?;
            Ok(Some((to, bytes)))
        })
    }

    fn evacuation_source(
        &mut self,
        file: FileRange,
        from: BlockPtr,
        source: Option<&Source>,
    ) -> Result<(VolId, ChunkKind, Vec<u8>), Error> {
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

        Ok((vol, kind, bytes))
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
        charge: Option<Charge>,
        change: impl FnOnce(&mut Pool<Trial<'_>>) -> Result<Option<(BlockPtr, Vec<u8>)>, Error>,
    ) -> Result<u64, Error> {
        self.maintenance_ready()?;
        let n = self.next_commit()?;
        let time = now.map_or(self.time, |t| self.record_time(t));
        let mut trial = self.trial();
        let data = change(&mut trial)?;
        let emergency = trial.store.space().using_emergency();
        let volume = trial.stage_owners(n)?;
        if data.is_some() != volume.is_some() {
            return Err(Error::Busy);
        }
        let expected = match volume {
            Some(v) => {
                let limits = trial.limits(v)?;
                (limits.limit != 0 || limits.reserve != 0).then_some((v, limits, emergency))
            }
            None => None,
        };
        if charge.as_ref().map(|p| (p.volume, p.limits, p.emergency)) != expected {
            return Err(Error::Busy);
        }
        let slot =
            trial.finish_maintenance(n, time, charge.as_ref().map(|p| (p.volume, p.after)))?;
        let writes = trial.store.disk_mut().take_writes();
        if charge.is_some_and(|p| p.digest != seal(slot, &writes)) {
            return Err(Error::Busy);
        }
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
    pub(super) fn validate_placement(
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

    pub(super) fn write_replacement(
        &mut self,
        writes: &BTreeMap<u64, Vec<u8>>,
    ) -> Result<(), Error> {
        self.check_publication_guard()?;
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
        self.check_publication_guard()
    }

    fn check_publication_guard(&mut self) -> Result<(), Error> {
        match checked_header(self.store.disk_mut()) {
            Ok(label) if label == self.label => self.confirm_ledger(Mode::ReadWrite),
            Err(OpenError::Disk(e)) => Err(Error::Disk(e)),
            _ => Err(Error::ReadOnly),
        }
    }
}
