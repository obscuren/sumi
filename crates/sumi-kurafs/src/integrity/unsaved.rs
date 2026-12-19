//! The unsaved filter at (0, 38, 1). A restart cannot improve health
//! (design Q3), but the live table is lost at every stop. So each
//! ordinary commit made while a finding awaits its checkpoint also
//! names that finding's identity here, and an open counts every named
//! identity as lost (cache/pending.rs). Checkpoint publications set the
//! filter exactly and remove it once every finding is saved.
//!
//! The filter only grows in an ordinary commit, by at most one pool
//! item. Without room it waits for the next commit. A purge stages it
//! in its own commit from the live table, and a health publication grows
//! it (carry.rs); other maintenance publications never carry it. The same hook retires the stored rows of objects the
//! commit removed, one pool path each, at most [`LIMIT`] in all; without
//! room the checkpoint retires them later. The hook then sets the
//! known-fault mark (fault.rs) when the pool knows a fault it must carry.
#[cfg(doc)]
use super::LIMIT;
use super::{
    cache::Key,
    durable::{UNSAVED, Unsaved, durable_volume},
    record::TY_INTEGRITY,
};
use crate::{
    Disk, Error, Pool,
    allocator::{Need, Purpose},
    format::{Key as ItemKey, STAGE6, history::POLICY_RO},
};

impl<D: Disk> Pool<D> {
    /// The identities in file volumes with unresolved evidence that no
    /// stored row holds, treating `except` as saved by the publication
    /// being prepared. None when empty.
    pub(super) fn unsaved_marks(&self, except: Option<Key>) -> Option<Unsaved> {
        let rows = &self.history.records.integrity;
        let marks = self.store.integrity.unsaved(|&key @ (v, uuid, obj), row| {
            Some(key) == except
                || !self
                    .vol(v)
                    .is_ok_and(|vol| vol.uuid == uuid && durable_volume(vol))
                || rows
                    .get(&(v.0, obj.0))
                    .zip(row.durable())
                    .is_some_and(|(saved, live)| live.same_evidence(saved))
        });
        (!marks.is_empty()).then_some(Unsaved(marks))
    }

    /// Commit hook: before the trees of an ordinary commit are written,
    /// retire the stored rows of removed objects, then add every identity
    /// with unsaved evidence, and every lost one the loss filter does not
    /// yet show, to the stored filter.
    pub(crate) fn stage_unsaved(&mut self) -> Result<(), Error> {
        if !STAGE6 || self.policy.preview || self.store.is_read_only() {
            return Ok(());
        }
        self.retire_unlinked()?;
        self.grow_unsaved()?;
        self.stage_fault()
    }

    // An unlinked object's findings leave with it, in the same commit.
    fn retire_unlinked(&mut self) -> Result<(), Error> {
        for key @ (v, _, obj) in self.store.integrity.take_unlinked() {
            let id = (v.0, obj.0);
            if let Some(row) = self.history.records.integrity.get(&id) {
                let expected = row.encode()?;
                let need = Need::call(0, 2);
                match self.store.space_mut().reserve_quiet(need, Purpose::Freeing) {
                    // Still pending: the checkpoint retires it.
                    Err(Error::NoSpace) => continue,
                    r => r?,
                }
                let item = ItemKey {
                    obj: v.0,
                    ty: TY_INTEGRITY,
                    off: obj.0,
                };
                let prior = self
                    .pool_tree
                    .remove(&mut self.cache, &mut self.store, &item)?;
                if prior != Some(expected) {
                    return Err(Error::Invalid);
                }
                self.history.records.integrity.remove(&id);
            }
            self.store.integrity.settled(&key, true);
        }
        Ok(())
    }

    /// Add the live table's unsaved identities to the stored filter, as
    /// part of the commit being prepared. A purge calls this on its trial.
    pub(crate) fn grow_unsaved(&mut self) -> Result<(), Error> {
        let Some(next) = self.unsaved_grown() else {
            return Ok(());
        };
        let saved = self.history.records.integrity_unsaved.clone();
        let need = Need::call(0, 0);
        match self.store.space_mut().reserve_quiet(need, Purpose::Freeing) {
            Err(Error::NoSpace) => return Ok(()),
            r => r?,
        }
        self.write_unsaved(saved.as_ref(), Some(next))
    }

    /// The stored filter grown by every identity with unsaved evidence and
    /// every lost one the loss filter does not yet show; None when it
    /// already names them all. Reads memory only.
    pub(super) fn unsaved_grown(&self) -> Option<Unsaved> {
        let saved = self.history.records.integrity_unsaved.as_ref();
        let loss = self.history.records.integrity_loss.as_ref();
        let cache = &self.store.integrity;
        let mut want = self.unsaved_marks(None).map(|u| u.0).unwrap_or_default();
        if cache.loss_unsaved(loss.map(|l| &l.marks)) {
            want = want.union(cache.lost());
        }
        Some(Unsaved(match saved {
            _ if want.is_empty() => return None,
            Some(have) if want.within(&have.0) => return None,
            Some(have) => have.0.union(&want),
            None => want,
        }))
    }

    /// Reserve for a change of the stored filter within a publication.
    pub(super) fn reserve_unsaved(
        &mut self,
        before: Option<&Unsaved>,
        after: Option<&Unsaved>,
        purpose: Purpose,
    ) -> Result<(), Error> {
        if before == after {
            return Ok(());
        }
        #[cfg(test)]
        if NO_ROOM.with(core::cell::Cell::get) {
            return Err(Error::NoSpace);
        }
        #[cfg(test)]
        super::carry::RESERVED.with(|r| r.borrow_mut().push(purpose));
        self.store
            .space_mut()
            .reserve_quiet(Need::call(0, 0), purpose)
    }

    /// Replace the stored filter, checking what it replaces.
    pub(super) fn write_unsaved(
        &mut self,
        before: Option<&Unsaved>,
        after: Option<Unsaved>,
    ) -> Result<(), Error> {
        if before == after.as_ref() {
            return Ok(());
        }
        let prior = match &after {
            Some(u) => {
                self.pool_tree
                    .insert(&mut self.cache, &mut self.store, UNSAVED, &u.encode())?
            }
            None => self
                .pool_tree
                .remove(&mut self.cache, &mut self.store, &UNSAVED)?,
        };
        if prior != before.map(Unsaved::encode) {
            return Err(Error::Invalid);
        }
        self.history.records.integrity_unsaved = after;
        self.ro_compat |= POLICY_RO;
        Ok(())
    }
}

#[cfg(test)]
std::thread_local! {
    /// Tests only: every reservation for a change of the filter within a
    /// publication finds no room.
    pub(crate) static NO_ROOM: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}
