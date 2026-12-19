//! Retire private evidence with its authority: a removed volume takes
//! all of its rows, and a purge every row of a selected object, in the
//! same commit. None selects an entire volume. The loss filter holds
//! only hashed identities and stays until a clean scrub retires it. A
//! retired finding sets the known-fault mark at the next commit (fault.rs).
use super::{TY_INTEGRITY, unresolved::finding};
use crate::{Disk, Error, ObjId, Pool, VolId, allocator::Need, format::Key};
use alloc::{collections::BTreeSet, vec::Vec};

impl<D: Disk> Pool<D> {
    /// Keys are contiguous by (volume, type, object). Removing a run
    /// leaves at most two boundary paths to rewrite (including siblings).
    /// Interior leaves disappear. Budget pending extents for the removed
    /// leaves and their parents too. Admission caps the pool at
    /// [`LIMIT`](super::LIMIT) rows.
    pub(crate) fn integrity_removal_cost(&self, vol: VolId, ids: Option<&BTreeSet<u64>>) -> u64 {
        let mut cost = 0;
        let mut count = 0;
        for (&(_, obj), _) in self
            .history
            .records
            .integrity
            .range((vol.0, 0)..=(vol.0, u64::MAX))
        {
            if ids.is_none_or(|ids| ids.contains(&obj)) {
                count += 1;
            } else if count > 0 {
                cost += Need::call(0, 2 * count).meta;
                count = 0;
            }
        }
        if count > 0 {
            cost += Need::call(0, 2 * count).meta;
        }
        cost
    }

    pub(crate) fn retire_integrity(
        &mut self,
        vol: VolId,
        ids: Option<&BTreeSet<u64>>,
    ) -> Result<(), Error> {
        let selected = |v: VolId, obj: u64| v == vol && ids.is_none_or(|ids| ids.contains(&obj));
        let rows = &mut self.history.records.integrity;
        let keys: Vec<_> = rows
            .keys()
            .copied()
            .filter(|&(v, obj)| selected(VolId(v), obj))
            .collect();
        let mut known = false;
        for (v, obj) in keys {
            let key = Key {
                obj: v,
                ty: TY_INTEGRITY,
                off: obj,
            };
            let row = rows.remove(&(v, obj)).ok_or(Error::Invalid)?;
            // Kept roots may still hold its damage: the fault mark keeps it known.
            known |= finding(&row);
            let expected = row.encode()?;
            if self
                .pool_tree
                .remove(&mut self.cache, &mut self.store, &key)?
                != Some(expected)
            {
                return Err(Error::Invalid);
            }
        }
        if known {
            self.store.integrity.set_fault();
        }
        self.store
            .integrity
            .retire(|v, obj: ObjId| selected(v, obj.0));
        Ok(())
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
