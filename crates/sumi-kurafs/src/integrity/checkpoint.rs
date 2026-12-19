//! Save unresolved evidence, one bounded maintenance publication at a
//! time. The live table and the stored rows stay distinct: a refused or
//! failed publication changes neither, and the identity stays pending.
//! A checkpoint never touches the repair queue, its refusals, the repair
//! epoch or the scrub record, and earns no scrub credit (K-M1).
use super::{
    IntegrityRecord, TY_INTEGRITY,
    cache::{Desired, Key, marker},
    durable::{LIMIT, LOST, Loss, Unsaved, durable_volume},
    unresolved::finding,
};
use crate::{
    Disk, Error, FileRange, Guid, ObjId, ObjKind, Pool, VolId,
    allocator::{Need, Purpose},
    format::{Key as ItemKey, STAGE6, history::POLICY_RO},
};

/// The earliest commit time accepted from the caller, as for scrub.
const FIRST: u64 = 946_684_800_000_000_000;

enum Work {
    /// Publish the loss filter: a finding was lost since it was saved.
    Loss,
    /// A clean scrub of a later cut verified every lost finding's
    /// storage, or the storage of every known fault the mark carries.
    Retire,
    Settle(Key),
    /// Every finding is settled, but the unsaved filter still differs.
    Unsaved,
}

impl<D: Disk> Pool<D> {
    /// A finding was lost, in this mount or before a restart, and its
    /// identity reads unknown until verified whole. Pool status reports
    /// this separately from scrub progress and the diagnostic ring.
    pub fn integrity_incomplete(&self) -> bool {
        self.history.records.integrity_loss.is_some() || !self.store.integrity.lost().is_empty()
    }

    /// Whether [`checkpoint_integrity`](Self::checkpoint_integrity) has
    /// work. Reads nothing from disk.
    pub fn integrity_pending(&self) -> bool {
        STAGE6
            && !self.is_failed()
            && !self.store.is_read_only()
            && !self.policy.preview
            && self.next_integrity().is_some()
    }

    fn next_integrity(&self) -> Option<Work> {
        let saved = &self.history.records;
        let cache = &self.store.integrity;
        let loss = saved.integrity_loss.as_ref();
        if cache.loss_unsaved(loss.map(|l| &l.marks)) {
            return Some(Work::Loss);
        }
        let covered = |at| self.scrubbed_since(at);
        let fault = saved.integrity_fault.is_some_and(covered);
        if loss.is_some_and(|l| covered(l.commit)) || fault {
            return Some(Work::Retire);
        }
        // A pending home is settled by its removal or return. When the
        // stored rows are full, retire or update before admitting.
        let full = saved.integrity.len() >= LIMIT;
        let mut first = None;
        for &key @ (v, _, obj) in cache.pending() {
            if self.vol(v).is_ok_and(|vol| vol.room.flags != 0) {
                continue;
            }
            if !full || saved.integrity.contains_key(&(v.0, obj.0)) {
                return Some(Work::Settle(key));
            }
            first.get_or_insert(Work::Settle(key));
        }
        first.or_else(|| {
            (self.history.records.integrity_unsaved != self.unsaved_marks(None))
                .then_some(Work::Unsaved)
        })
    }

    /// Settle one pending identity, publish the loss filter, or retire
    /// it after a clean scrub. True when a commit was published; call
    /// again while [`integrity_pending`](Self::integrity_pending). Each
    /// call reads at most one inode and publishes one commit of at most
    /// one row or loss filter, plus the exact unsaved filter.
    /// Busy while repairs are pending, since their outcomes change the
    /// evidence and a commit would retire their proofs. NoSpace and Busy
    /// keep the work pending. The caller serializes maintenance and
    /// writes, and passes validated wall time (zero when unknown).
    pub fn checkpoint_integrity(&mut self, now: u64) -> Result<bool, Error> {
        self.maintenance_ready()?;
        if self.repair_status().pending != 0 {
            return Err(Error::Busy);
        }
        let now = (FIRST..u64::MAX).contains(&now).then_some(now);
        match self.next_integrity() {
            None => Ok(false),
            Some(Work::Loss) => self.publish_loss(now, None).map(|()| true),
            Some(Work::Retire) => self.retire_loss(now).map(|()| true),
            Some(Work::Settle(key)) => self.settle(key, now),
            Some(Work::Unsaved) => {
                let saved = self.history.records.integrity_loss.clone();
                let unsaved = self.unsaved_marks(None);
                self.publish_marker(now, saved.clone(), saved, unsaved)?;
                Ok(true)
            }
        }
    }

    fn settle(&mut self, key: Key, now: Option<u64>) -> Result<bool, Error> {
        let (v, uuid, obj) = key;
        let id = (v.0, obj.0);
        let eligible = self
            .vol(v)
            .is_ok_and(|vol| vol.uuid == uuid && durable_volume(vol));
        if !eligible {
            // Gone with its volume, or private service storage.
            self.store.integrity.settled(&key, false);
            return Ok(false);
        }
        let current = match self.live_identity(v, obj) {
            Ok(current) => current,
            // An inode that cannot be read cannot be reconciled. Keep it as a
            // loss, as a finding without room is, rather than retry it forever.
            Err(Error::Damaged(_) | Error::Disk(_)) if !self.is_failed() => {
                self.store.integrity.lose(key);
                self.publish_loss(now, Some(key))?;
                self.store.integrity.settled(&key, false);
                return Ok(true);
            }
            Err(e) => return Err(e),
        };
        let saved = self.history.records.integrity.get(&id).cloned();
        let desired = match self.store.integrity.desired(key, current)? {
            Desired::Drop => None,
            // A stored row of another generation or owner keeps only
            // a marker for the current one.
            Desired::Keep => match (&saved, current) {
                (Some(row), Some(file)) if !row.matches(file) => Some(marker(file)?),
                _ => saved.clone(),
            },
            Desired::Row(row) => Some(row),
        };
        // A saved finding that leaves the rows unresolved (its file was
        // rewritten or removed, and history may hold the damage) stays known.
        let resolved = current.is_some_and(|f| self.store.integrity.resolved(&key, f));
        if saved.as_ref().is_some_and(finding)
            && !desired.as_ref().is_some_and(finding)
            && !resolved
        {
            self.store.integrity.set_fault();
        }
        let unchanged = match (&desired, &saved) {
            (Some(a), Some(b)) => a.same_evidence(b),
            (a, b) => a.is_none() && b.is_none(),
        };
        let full = self.history.records.integrity.len() >= LIMIT;
        if !unchanged && desired.is_some() && saved.is_none() && full {
            // No room: keep the finding as a loss of this identity.
            self.store.integrity.lose(key);
            self.publish_loss(now, Some(key))?;
            self.store.integrity.settled(&key, false);
            return Ok(true);
        }
        if !unchanged {
            self.publish_row(now, key, saved, desired, self.unsaved_marks(Some(key)))?;
        }
        self.store.integrity.settled(&key, current.is_none());
        Ok(!unchanged)
    }

    /// The committed identity of a live file, read with the store held
    /// read-only, so a bad metadata copy found here queues no repair.
    fn live_identity(&mut self, vol: VolId, obj: ObjId) -> Result<Option<FileRange>, Error> {
        #[cfg(test)]
        if let Some(e) = IDENTITY_FAULT.with(core::cell::Cell::take) {
            return Err(e);
        }
        let read_only = self.store.is_read_only();
        self.store.set_read_only(true);
        let stat = self.stat(vol, obj);
        self.store.set_read_only(read_only);
        let stat = match stat {
            Ok(stat) if stat.kind == ObjKind::File => stat,
            Ok(_) | Err(Error::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(Some(FileRange {
            volume: self.vol(vol)?.uuid,
            object: obj,
            owner: stat.uid,
            data_generation: stat.data_gen,
            length: stat.size,
            offset: 0,
            snapshot: None,
        }))
    }

    fn publish_row(
        &mut self,
        now: Option<u64>,
        saving: Key,
        saved: Option<IntegrityRecord>,
        next: Option<IntegrityRecord>,
        unsaved: Option<Unsaved>,
    ) -> Result<(), Error> {
        let (v, _, obj) = saving;
        let unsaved_before = self.history.records.integrity_unsaved.clone();
        let key = ItemKey {
            obj: v.0,
            ty: TY_INTEGRITY,
            off: obj.0,
        };
        let before = saved.as_ref().map(IntegrityRecord::encode).transpose()?;
        let value = next.as_ref().map(IntegrityRecord::encode).transpose()?;
        if let Some(b) = &value {
            // Never publish a row the next open would refuse.
            let back = IntegrityRecord::decode(key, b).map_err(|_| Error::Invalid)?;
            if !back.is_durable() || !back.valid_at(self.last_commit()) {
                return Err(Error::Invalid);
            }
        }
        let fault = self.fault_next(true, Some(saving), false)?;
        self.publish_verified(now, None, |p| {
            p.reserve_fault(fault, Purpose::Normal)?;
            p.write_fault(fault)?;
            p.store
                .space_mut()
                .reserve_quiet(Need::call(0, 0), Purpose::Normal)?;
            let prior = match &value {
                Some(b) => p.pool_tree.insert(&mut p.cache, &mut p.store, key, b)?,
                None => p.pool_tree.remove(&mut p.cache, &mut p.store, &key)?,
            };
            if prior != before {
                return Err(Error::Invalid);
            }
            p.reserve_unsaved(unsaved_before.as_ref(), unsaved.as_ref(), Purpose::Normal)?;
            p.write_unsaved(unsaved_before.as_ref(), unsaved)?;
            let rows = &mut p.history.records.integrity;
            match next {
                Some(row) => rows.insert((v.0, obj.0), row),
                None => rows.remove(&(v.0, obj.0)),
            };
            p.ro_compat |= POLICY_RO;
            Ok(None)
        })?;
        self.fault_saved();
        Ok(())
    }

    /// Store the union of the saved and live loss filters, dated by the
    /// commit that publishes it. `except` is being made a loss.
    fn publish_loss(&mut self, now: Option<u64>, except: Option<Key>) -> Result<(), Error> {
        let saved = self.history.records.integrity_loss.clone();
        let live = self.store.integrity.lost();
        let marks = saved.as_ref().map_or(live.clone(), |l| l.marks.union(live));
        let loss = Loss {
            commit: self.next_commit()?,
            marks,
        };
        let unsaved = self.unsaved_marks(except);
        self.publish_marker(now, saved, Some(loss.clone()), unsaved)?;
        self.store.integrity.loss_saved(Some(loss.marks));
        Ok(())
    }

    /// Every finding lost before the marker's commit was on storage that
    /// a later clean pass verified in full, on every copy.
    /// The same publication retires a covered fault mark (fault.rs).
    fn retire_loss(&mut self, now: Option<u64>) -> Result<(), Error> {
        let saved = self.history.records.integrity_loss.clone();
        let next = saved.clone().filter(|l| !self.scrubbed_since(l.commit));
        let retired = next.is_none();
        self.publish_marker(now, saved, next, self.unsaved_marks(None))?;
        if retired {
            self.store.integrity.loss_saved(None);
        }
        Ok(())
    }

    fn publish_marker(
        &mut self,
        now: Option<u64>,
        saved: Option<Loss>,
        next: Option<Loss>,
        unsaved: Option<Unsaved>,
    ) -> Result<(), Error> {
        let before = saved.as_ref().map(Loss::encode);
        let value = next.as_ref().map(Loss::encode);
        let unsaved_before = self.history.records.integrity_unsaved.clone();
        let fault = self.fault_next(true, None, false)?;
        self.publish_verified(now, None, |p| {
            p.reserve_fault(fault, Purpose::Normal)?;
            p.write_fault(fault)?;
            if value != before {
                p.store
                    .space_mut()
                    .reserve_quiet(Need::call(0, 0), Purpose::Normal)?;
                let prior = match &value {
                    Some(b) => p.pool_tree.insert(&mut p.cache, &mut p.store, LOST, b)?,
                    None => p.pool_tree.remove(&mut p.cache, &mut p.store, &LOST)?,
                };
                if prior != before {
                    return Err(Error::Invalid);
                }
            }
            p.reserve_unsaved(unsaved_before.as_ref(), unsaved.as_ref(), Purpose::Normal)?;
            p.write_unsaved(unsaved_before.as_ref(), unsaved)?;
            p.history.records.integrity_loss = next;
            p.ro_compat |= POLICY_RO;
            Ok(None)
        })?;
        self.fault_saved();
        Ok(())
    }

    /// An inode was written or removed (`gone`). If this identity has a
    /// finding or a stored row, review it at the next checkpoint; a
    /// removal retires the stored row in its own commit (unsaved.rs).
    /// Positive evidence alone is never queued.
    pub(crate) fn note_inode(&mut self, vol: VolId, uuid: Guid, obj: u64, gone: bool) {
        let key = (vol, uuid, ObjId(obj));
        let stored = self.history.records.integrity.contains_key(&(vol.0, obj));
        if stored || self.store.integrity.has_finding(&key) {
            self.store.integrity.enqueue(key);
            if gone {
                self.store.integrity.unlinked(key);
            }
        }
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;

#[cfg(test)]
std::thread_local! {
    /// Tests only: the next live identity read fails with this error.
    pub(crate) static IDENTITY_FAULT: core::cell::Cell<Option<Error>> =
        const { core::cell::Cell::new(None) };
}
