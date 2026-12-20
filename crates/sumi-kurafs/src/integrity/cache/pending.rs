//! The table's side of durable evidence (6I-3): which identities await
//! a checkpoint, what each stored row should become, the loss filter's
//! bytes, and the state an open restores.
use super::{Cache, Key, MARK_BITS, Marks};
use crate::integrity::unresolved::finding;
use crate::{Error, FileRange, ObjId, VolId, integrity::IntegrityRecord, snapshot::Records};
use alloc::{collections::BTreeSet, vec::Vec};

/// Most identities awaiting a durable checkpoint. A change that finds
/// the set full marks its identity lost instead, which the checkpoint
/// makes durable through the loss filter.
const PENDING: usize = 2 * super::ROWS;

/// What the durable row of one identity should become.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::integrity) enum Desired {
    /// Retire the stored row, if any.
    Drop,
    /// The table no longer knows: keep whatever is stored.
    Keep,
    Row(IntegrityRecord),
}

impl Marks {
    /// Bit n is bit n % 8 of byte n / 8: little-endian words.
    pub(in crate::integrity) const BYTES: usize = MARK_BITS / 8;

    pub(in crate::integrity) fn from_bytes(b: &[u8; Self::BYTES]) -> Self {
        let mut words = [0; MARK_BITS / 64];
        for (w, c) in words.iter_mut().zip(b.as_chunks::<8>().0) {
            *w = u64::from_le_bytes(*c);
        }
        Self(words)
    }
    pub(in crate::integrity) fn to_bytes(&self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        for (c, w) in b.as_chunks_mut::<8>().0.iter_mut().zip(self.0) {
            *c = w.to_le_bytes();
        }
        b
    }
    pub(in crate::integrity) fn is_empty(&self) -> bool {
        self.0.iter().all(|&w| w == 0)
    }
    /// Every identity marked here is marked in `other` too.
    pub(in crate::integrity) fn within(&self, other: &Self) -> bool {
        self.0.iter().zip(other.0).all(|(&a, b)| a & !b == 0)
    }
    pub(in crate::integrity) fn union(&self, other: &Self) -> Self {
        let mut out = self.clone();
        for (a, b) in out.0.iter_mut().zip(other.0) {
            *a |= b;
        }
        out
    }
    #[cfg(test)]
    pub(in crate::integrity) fn of(keys: &[Key]) -> Self {
        let mut m = Self::default();
        keys.iter().for_each(|&k| m.set(k));
        m
    }
}

/// A bare incomplete row for `file`: something unresolved was known
/// about this identity, but no finding of this generation and owner.
pub(in crate::integrity) fn marker(file: FileRange) -> Result<IntegrityRecord, Error> {
    let mut row = IntegrityRecord::new(file)?;
    row.lose_coverage()?;
    Ok(row)
}

impl Cache {
    /// The identity changed in a way the table cannot see alone: an
    /// inode written or removed, a replaced row or a changed finding.
    pub(in crate::integrity) fn enqueue(&mut self, key: Key) {
        if self.pending.len() < PENDING || self.pending.contains(&key) {
            self.pending.insert(key);
        } else {
            self.lose(key);
        }
    }

    /// A finding of `key` is gone from the table. Its next row starts
    /// incomplete, and the checkpoint saves the loss filter.
    pub(in crate::integrity) fn lose(&mut self, key: Key) {
        self.lost.set(key);
        self.lost_since = true;
    }

    pub(in crate::integrity) fn pending(&self) -> impl Iterator<Item = &Key> {
        self.pending.iter()
    }

    /// Whether the table has any row for this identity, current or not.
    pub(in crate::integrity) fn has_row(&self, key: &Key) -> bool {
        self.rows.contains_key(key)
    }

    /// Rows that `keep` selects. Memory only.
    pub(in crate::integrity) fn count(&self, keep: impl Fn(&IntegrityRecord) -> bool) -> usize {
        self.rows.values().filter(|r| keep(r)).count()
    }

    /// The table holds a finding or a marker for this identity.
    pub(in crate::integrity) fn has_finding(&self, key: &Key) -> bool {
        self.rows.get(key).is_some_and(IntegrityRecord::unresolved)
    }

    /// The object was removed: the next commit retires its stored row.
    pub(in crate::integrity) fn unlinked(&mut self, key: Key) {
        self.unlinked.insert(key);
    }

    pub(in crate::integrity) fn take_unlinked(&mut self) -> BTreeSet<Key> {
        core::mem::take(&mut self.unlinked)
    }

    /// A reload reopened the root this mount just published (a purge).
    /// The live table is still current, so keep it on top of what the
    /// root restored: a reload never improves health.
    pub(crate) fn carry(&mut self, live: Cache) {
        self.reopened = live.reopened;
        self.sequence = self.sequence.max(live.sequence);
        self.dropped = live.dropped;
        self.lost = self.lost.union(&live.lost);
        self.lost_since |= live.lost_since;
        self.fault |= live.fault;
        self.rows.extend(live.rows);
        self.pending.extend(live.pending);
        self.unlinked = live.unlinked;
    }

    /// The stored row now matches. A gone object leaves the table too,
    /// and a finding it held stays known through the fault mark.
    pub(in crate::integrity) fn settled(&mut self, key: &Key, gone: bool) {
        self.pending.remove(key);
        if gone {
            self.drop_row(key);
        }
    }

    /// The one way a row leaves the table: a finding it held stays known
    /// through the fault mark, since kept roots may still hold its damage.
    pub(in crate::integrity) fn drop_row(&mut self, key: &Key) -> Option<IntegrityRecord> {
        let row = self.rows.remove(key)?;
        self.fault |= finding(&row);
        Some(row)
    }

    /// A clean scrub whose repair epoch never changed reread every copy of
    /// every retained root after each current finding was observed: the
    /// same proof as the repair worker's "already good". Discharge the
    /// per-copy findings of every live row, granting no coverage and no
    /// verification, and queue each changed row for the checkpoint.
    pub(crate) fn discharge(&mut self) {
        let keys: Vec<Key> = self
            .rows
            .iter()
            .filter(|(_, r)| finding(r))
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            let Some(next) = self.sequence.max(1).checked_add(1) else {
                return;
            };
            let Some(row) = self.rows.get_mut(&key) else {
                continue;
            };
            if row.discharged() {
                self.sequence = next;
                row.revision = next;
                self.enqueue(key);
            }
        }
    }

    pub(in crate::integrity) fn fault(&self) -> bool {
        self.fault
    }

    /// A fault no row carries is known: the store's read of an observing
    /// read-only mount sets it for metadata and snapshot faults.
    pub(crate) fn set_fault(&mut self) {
        self.fault = true;
    }

    /// A standing fault mark now carries what the table learned.
    pub(in crate::integrity) fn fault_saved(&mut self) {
        self.fault = false;
    }

    /// The live row for `key` describes `file` and holds no finding.
    pub(in crate::integrity) fn resolved(&self, key: &Key, file: FileRange) -> bool {
        self.rows
            .get(key)
            .is_some_and(|r| r.matches(file) && !finding(r))
    }

    /// The identities whose unresolved evidence is not stored: a pending
    /// row with a finding or a marker that `stored` says no saved row
    /// holds. A row the table lost is the loss filter's business.
    pub(in crate::integrity) fn unsaved(
        &self,
        mut stored: impl FnMut(&Key, &IntegrityRecord) -> bool,
    ) -> Marks {
        let mut marks = Marks::default();
        for key in &self.pending {
            if let Some(row) = self.rows.get(key)
                && row.unresolved()
                && !stored(key, row)
            {
                marks.set(*key);
            }
        }
        marks
    }

    /// Tests: the answer for `file` even on a failed pool.
    #[cfg(test)]
    pub(crate) fn peek(&self, vol: VolId, file: FileRange) -> IntegrityRecord {
        self.lookup(vol, file, false).unwrap()
    }

    pub(in crate::integrity) fn lost(&self) -> &Marks {
        &self.lost
    }

    /// Whether a loss happened that the stored filter may not show.
    pub(in crate::integrity) fn loss_unsaved(&self, saved: Option<&Marks>) -> bool {
        self.lost_since || saved.map_or(!self.lost.is_empty(), |s| !self.lost.within(s))
    }

    /// `marks` is now the stored filter. None retires it.
    pub(in crate::integrity) fn loss_saved(&mut self, marks: Option<Marks>) {
        self.lost = marks.unwrap_or_default();
        self.lost_since = false;
    }

    /// Whether any row and its identity satisfy `keep`. Memory only.
    pub(in crate::integrity) fn any_row(
        &self,
        keep: impl Fn(&Key, &IntegrityRecord) -> bool,
    ) -> bool {
        self.rows.iter().any(|(k, r)| keep(k, r))
    }

    /// Forget every row and pending review that `selected` names. A finding
    /// among them stays known through the fault mark: kept roots may still
    /// hold its damaged blocks.
    pub(in crate::integrity) fn retire(&mut self, selected: impl Fn(VolId, ObjId) -> bool) {
        let gone: Vec<Key> = self
            .rows
            .keys()
            .filter(|&&(v, _, obj)| selected(v, obj))
            .copied()
            .collect();
        for key in gone {
            self.drop_row(&key);
        }
        self.pending.retain(|&(v, _, obj)| !selected(v, obj));
        self.unlinked.retain(|&(v, _, obj)| !selected(v, obj));
    }

    /// The durable form of this identity, given the live file `current`
    /// (None once the object is gone, which retires its findings). A
    /// finding is cleared only by matching evidence: a new data
    /// generation, a rewrite included, or a new owner of a file with an
    /// unresolved finding keeps a bare incomplete marker until a whole
    /// verification, never the old findings and never a clean slate.
    pub(in crate::integrity) fn desired(
        &self,
        key: Key,
        current: Option<FileRange>,
    ) -> Result<Desired, Error> {
        let Some(file) = current else {
            return Ok(Desired::Drop);
        };
        Ok(match self.rows.get(&key) {
            Some(row) if row.matches(file) => row.durable().map_or(Desired::Drop, Desired::Row),
            Some(row) if row.unresolved() => Desired::Row(marker(file)?),
            Some(_) => Desired::Drop,
            // A tracking failure removed the row: its last durable
            // findings stand, and the loss filter covers the rest.
            None if self.lost.get(key) => Desired::Keep,
            None => Desired::Drop,
        })
    }

    /// Start a mount from the durable rows and loss filter of the root
    /// just opened. Restored rows hold findings only, so every file is
    /// unknown or damaged until observed again. Each is reviewed once,
    /// since an unlink, rewrite or new owner may have been committed
    /// after its last checkpoint. Evidence the root names as unsaved
    /// was lost with the previous mount, so its identities join the loss
    /// filter, which the next checkpoint saves.
    pub(crate) fn restore(&mut self, records: &Records) {
        self.reopen();
        if let Some(loss) = &records.integrity_loss {
            self.lost = loss.marks.clone();
        }
        if let Some(unsaved) = &records.integrity_unsaved {
            self.lost = self.lost.union(&unsaved.0);
            self.lost_since = true;
        }
        for (&(id, obj), row) in &records.integrity {
            let key = (VolId(id), row.file().volume, ObjId(obj));
            self.sequence = self.sequence.max(row.revision());
            self.rows.insert(key, row.clone());
            self.pending.insert(key);
        }
    }
}
