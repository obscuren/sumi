//! The bounded, mount-local table of live evidence. Losing a row affects
//! only the identity it described: a dropped finding marks that file
//! incomplete, and dropped positive evidence makes it unknown, until the
//! next open. No other file's answer changes.
use super::record::{IntegrityRecord, Repair};
use crate::{Error, FileRange, Guid, ObjId, VolId, format::BlockPtr};
use alloc::collections::BTreeMap;

/// Most files with evidence held at once. A row costs at most about 2.1
/// KiB: 184 bytes inline, and vectors cloned per change that can double
/// to 24 ranges and 22 units. Under 768 KiB in all with tree slack. To admit
/// another, the least recently changed row with no outstanding finding
/// makes room; an incomplete marker moves to a loss filter. A row with an
/// unresolved finding is never evicted.
pub const ROWS: usize = 256;
/// Bits in each per-identity loss filter (512 bytes each). An identity
/// shares a bit with others only by hash collision, which can make an
/// unrelated file unknown or incomplete but never verified.
pub const MARK_BITS: usize = 4096;
const _: () = assert!(MARK_BITS.is_multiple_of(64));

// Volume numbers disambiguate even an accidentally reused UUID.
type Key = (VolId, Guid, ObjId);

enum Source {
    Read,
    Fault,
    Outcome,
}

/// A fixed-size set of identities. Cleared only at the next open.
#[derive(Clone)]
struct Marks([u64; MARK_BITS / 64]);

impl Default for Marks {
    fn default() -> Self {
        Self([0; MARK_BITS / 64])
    }
}

impl Marks {
    fn bit((vol, volume, obj): Key) -> (usize, u64) {
        // FNV-1a: deterministic, and only collisions are at stake.
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let bytes = vol.0.to_le_bytes().into_iter();
        for b in bytes.chain(volume).chain(obj.0.to_le_bytes()) {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        let n = (h % MARK_BITS as u64) as usize;
        (n / 64, 1 << (n % 64))
    }
    fn set(&mut self, key: Key) {
        let (word, bit) = Self::bit(key);
        if let Some(w) = self.0.get_mut(word) {
            *w |= bit;
        }
    }
    // A missing word cannot happen. Answer marked, the safe side.
    fn get(&self, key: Key) -> bool {
        let (word, bit) = Self::bit(key);
        self.0.get(word).is_none_or(|w| w & bit != 0)
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    rows: BTreeMap<Key, IntegrityRecord>,
    /// Opened over existing storage: earlier evidence is gone.
    reopened: bool,
    /// Identities whose positive evidence was dropped for room.
    dropped: Marks,
    /// Identities that lost a finding or an incomplete marker. Their next
    /// row starts incomplete and needs a whole verification.
    lost: Marks,
    sequence: u64,
}

impl Cache {
    /// Forget all evidence and marks. Revisions keep counting upwards,
    /// so a cursor issued before cannot match a page issued after.
    pub(crate) fn reopen(&mut self) {
        *self = Self {
            reopened: true,
            sequence: self.sequence,
            ..Self::default()
        };
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    #[cfg(test)]
    pub(super) fn rows(&self) -> impl Iterator<Item = &IntegrityRecord> {
        self.rows.values()
    }

    #[cfg(test)]
    pub(super) fn exhaust(&mut self) {
        self.sequence = u64::MAX;
    }

    pub(super) fn lookup(
        &self,
        vol: VolId,
        file: FileRange,
        dirty: bool,
    ) -> Result<IntegrityRecord, Error> {
        let key = (vol, file.volume, file.object);
        let row = self.rows.get(&key);
        if let Some(row) = row.filter(|r| r.matches(file)) {
            return Ok(row.clone());
        }
        let mut fresh = IntegrityRecord::new(file)?;
        // A stale row describes another generation or owner.
        if dirty || self.reopened || row.is_some() || self.dropped.get(key) || self.lost.get(key) {
            fresh.lose_coverage()?;
        }
        Ok(fresh)
    }

    // The least recently changed row with no outstanding finding. An
    // incomplete marker moves to the loss filter with the same answer:
    // incomplete until a whole verification.
    fn evict(&mut self) -> bool {
        let victim = self
            .rows
            .iter()
            .filter(|(_, r)| !r.unresolved() || r.marker_only())
            .min_by_key(|(_, r)| r.revision())
            .map(|(k, _)| *k);
        let Some(key) = victim else {
            return false;
        };
        if self.rows.remove(&key).is_some_and(|r| r.marker_only()) {
            self.lost.set(key);
        } else {
            self.dropped.set(key);
        }
        true
    }

    // Ordinary reads never fail over accounting. On a tracking failure
    // suppress positive answers for this file instead of a stale row.
    fn update(
        &mut self,
        vol: VolId,
        file: FileRange,
        source: Source,
        change: impl FnOnce(&mut IntegrityRecord) -> Result<bool, Error>,
    ) {
        if file.snapshot.is_some() {
            return;
        }
        let key = (vol, file.volume, file.object);
        let current = self.rows.get(&key).is_some_and(|r| r.matches(file));
        if matches!(source, Source::Outcome) && !current {
            return;
        }
        if !self.rows.contains_key(&key) && self.rows.len() >= ROWS && !self.evict() {
            // Every row holds a finding. Keep them, and mark this file.
            match source {
                Source::Fault => self.lost.set(key),
                Source::Read | Source::Outcome => self.dropped.set(key),
            }
            return;
        }
        let result = (|| -> Result<(), Error> {
            if !current {
                let mut next = IntegrityRecord::new(file)?;
                // A finding belongs to its generation and owner, but a new
                // one, a rewrite included, may still map the bad unit. It
                // gets a marker, not the findings, and only a whole
                // verification clears it. Positive evidence never carries.
                let hidden = self.rows.get(&key).is_some_and(|r| r.unresolved());
                if hidden || self.lost.get(key) {
                    next.lose_coverage()?;
                }
                self.rows.insert(key, next);
            }
            let row = self.rows.get_mut(&key).ok_or(Error::Invalid)?;
            if change(row)? || !current {
                // Reserve revisions zero and one for uncached queries.
                self.sequence = self.sequence.max(1).checked_add(1).ok_or(Error::Invalid)?;
                row.revision = self.sequence;
            }
            Ok(())
        })();
        if result.is_err() {
            self.rows.remove(&key);
            self.lost.set(key);
        }
    }

    pub(crate) fn read(&mut self, vol: VolId, file: FileRange, n: u64, utc_ns: u64) {
        self.update(vol, file, Source::Read, |r| r.read(file, n, utc_ns));
    }

    pub(crate) fn note_fault(
        &mut self,
        vol: VolId,
        file: FileRange,
        ptr: BlockPtr,
        replica: u8,
        damaged: bool,
    ) {
        self.update(vol, file, Source::Fault, |r| {
            r.fault(file, ptr, replica, damaged)
        });
    }

    /// The repair worker has observed every copy of this exact unit.
    /// A target that was already readable does not count as a repair.
    pub(crate) fn verified(
        &mut self,
        vol: VolId,
        file: FileRange,
        ptr: BlockPtr,
        replica: u8,
        written: bool,
        utc_ns: u64,
    ) {
        self.update(vol, file, Source::Outcome, |r| {
            let changed = if written {
                r.repaired(file, ptr, replica, utc_ns)?
            } else {
                r.confirmed(file, ptr, replica, utc_ns)?
            };
            // Every copy of the file's only unit now verifies: a whole
            // verification, which also clears an incomplete marker.
            if changed
                && IntegrityRecord::whole_file(file, ptr)
                && matches!(r.repair(), Repair::None | Repair::Verified)
            {
                r.mark_known_good(file, utc_ns)?;
            }
            Ok(changed)
        });
    }

    pub(crate) fn failed(&mut self, vol: VolId, file: FileRange, ptr: BlockPtr, replica: u8) {
        self.update(vol, file, Source::Outcome, |r| r.failed(file, ptr, replica));
    }
}
