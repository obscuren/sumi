//! The known-fault mark at (0, 38, 2): version 1, seven zero bytes, then
//! the commit that set it (little-endian u64, from 1 to the root's commit).
//! A restart cannot improve health, and healthy means no known outstanding
//! fault (design Q3). Saved rows carry findings in live files; this mark
//! carries every other fault the pool learned and could not leave to one:
//! a refused repair, a metadata or snapshot fault whose repair is pending
//! when a commit is made, a live finding no saved row holds at a commit, a
//! fault the table could not hold, and a finding that left the table
//! unresolved (its file rewritten, given a new owner or removed, or retired
//! with its volume or a purged object) while kept roots may still hold the
//! damaged block, and a completed `kura check` with findings (owner ruling
//! 2026-12-19). It names nothing. A verified repair does not clear it.
//!
//! Every ordinary commit sets it when such a fault is known and no mark
//! stands; an ordinary commit never clears it.
//! Checkpoint publications carry it the same way, and health publications
//! set it as an ordinary commit would (carry.rs). Only a clean scrub of a
//! cut at or after its commit retires it, as for the loss filter: the state
//! stops counting it at once, and the next checkpoint removes it. Setting
//! or retiring it never touches the repair queue, its epoch or the scrub
//! record, and earns no scrub credit (K-M1). Lost evidence is never this
//! mark (owner ruling: `integrity_incomplete` is a field, not a state).
use super::{cache::Key as Key3, record::TY_INTEGRITY, unresolved::finding};
use crate::{
    DamageKind, Disk, Error, Pool,
    allocator::{Need, Purpose},
    format::{Key, STAGE6, history::POLICY_RO, rd64},
};

pub(crate) const FAULT: Key = Key {
    obj: 0,
    ty: TY_INTEGRITY,
    off: 2,
};
const VERSION: [u8; 8] = [1, 0, 0, 0, 0, 0, 0, 0];
const SIZE: usize = 16;

pub(super) fn encode(commit: u64) -> [u8; SIZE] {
    let mut b = [0; SIZE];
    b[..8].copy_from_slice(&VERSION);
    b[8..].copy_from_slice(&commit.to_le_bytes());
    b
}

/// The commit a stored mark names, read from a root at `commit`.
pub(crate) fn decode(raw: &[u8], commit: u64) -> Result<u64, DamageKind> {
    let b: &[u8; SIZE] = raw.try_into().map_err(|_| DamageKind::Decode)?;
    let at = rd64(b, 8);
    if b[..8] != VERSION || at == 0 || at > commit {
        return Err(DamageKind::Decode);
    }
    Ok(at)
}

impl<D: Disk> Pool<D> {
    /// A known fault no saved live-file row carries: recorded on disk and
    /// not yet covered by a clean scrub, or learned since the last commit.
    /// Reads memory only. The pool state counts it as degraded.
    pub fn fault_recorded(&self) -> bool {
        self.store.integrity.fault() || self.store.repairs.fault_noted() || self.fault_standing()
    }

    /// A completed `kura check` found faults (any result that is not clean;
    /// owner ruling 2026-12-19). The pool now knows a fault no saved row
    /// carries: the state is degraded at once, and on a writable mount the
    /// next ordinary commit records the mark (`fault_unwritten` makes it
    /// due), as for any read fault learned since the last commit. A
    /// read-only mount keeps it in memory only. No repair is queued and no
    /// row written; only a covering clean scrub retires it ("Scrub as ZFS
    /// does"). A scrub pass open at the note cannot be that scrub: its
    /// finish sees the diagnosis count move and ends unresolved, even after
    /// a commit has let a standing mark take over the in-memory flag (the
    /// check may have found damage the pass already walked past). Nothing
    /// in a preview pool.
    pub fn note_diagnosed_fault(&mut self) {
        if STAGE6 && !self.policy.preview {
            self.store.integrity.note_diagnosed();
        }
    }

    /// A stored mark that no clean scrub of a cut at or after it covers.
    fn fault_standing(&self) -> bool {
        self.history
            .records
            .integrity_fault
            .is_some_and(|at| !self.scrubbed_since(at))
    }

    pub(super) fn scrubbed_since(&self, commit: u64) -> bool {
        let clean = self.history.records.scrub.and_then(|s| s.successful);
        clean.is_some_and(|cut| cut.commit >= commit)
    }

    /// Whether the pool knows a fault the mark must carry: one noted since
    /// a standing mark last recorded it (a refusal, an unattributed request,
    /// a finding gone unresolved), an unattributed request still queued, or
    /// a live finding no saved row holds, treating `saving` as saved by the
    /// publication being prepared. With `dropping`, every pending request
    /// counts: the ordinary commit being prepared rebinds the queue, which
    /// drops them. The repair queue is only read. Lost evidence alone is
    /// never a known fault.
    fn fault_wanted(&self, saving: Option<Key3>, dropping: bool) -> bool {
        let q = &self.store.repairs;
        let rows = &self.history.records.integrity;
        self.store.integrity.fault()
            || q.fault_noted()
            || q.unattributed()
            || (dropping && q.len() != 0)
            || self.store.integrity.any_row(|&key @ (v, _, obj), row| {
                finding(row)
                    && Some(key) != saving
                    && !rows.get(&(v.0, obj.0)).is_some_and(|saved| {
                        row.durable().is_some_and(|live| live.same_evidence(saved))
                    })
            })
    }

    /// The stored mark before and after the commit being prepared: set at
    /// that commit when a fault is known and no mark stands; with `retire`,
    /// removed when a clean scrub covers it and nothing is known. A standing
    /// mark never moves: a fault observed after a scrub's cut changes the
    /// repair epoch, which leaves that pass unresolved (K-M1).
    pub(super) fn fault_next(
        &self,
        retire: bool,
        saving: Option<Key3>,
        dropping: bool,
    ) -> Result<(Option<u64>, Option<u64>), Error> {
        let before = self.history.records.integrity_fault;
        let standing = self.fault_standing();
        if standing && !retire {
            return Ok((before, before));
        }
        let wanted = self.fault_wanted(saving, dropping);
        let after = if wanted && !standing {
            Some(self.next_commit()?)
        } else if retire && !wanted && before.is_some_and(|at| self.scrubbed_since(at)) {
            None
        } else {
            before
        };
        Ok((before, after))
    }

    /// An ordinary commit would write the mark now: a fault is known, no
    /// mark stands, and this pool may write it. The service commits for it
    /// on a clean stop and soon after a refusal, so an idle pool never
    /// keeps a known fault in memory only.
    pub fn fault_unwritten(&self) -> bool {
        self.fault_unwritten_when(false)
    }

    /// As [`Pool::fault_unwritten`], for the last commit before a clean
    /// stop: every pending request counts, as that commit's rebind would
    /// drop it, and no repair worker runs after the stop (a conversion's
    /// observation, for one, records no row).
    pub fn fault_unwritten_at_stop(&self) -> bool {
        self.fault_unwritten_when(true)
    }

    fn fault_unwritten_when(&self, dropping: bool) -> bool {
        STAGE6
            && !self.policy.preview
            && !self.store.is_read_only()
            && !self.failed
            && self
                .fault_next(false, None, dropping)
                .is_ok_and(|(before, after)| before != after)
    }

    /// Reserve for a change of the stored mark.
    pub(super) fn reserve_fault(
        &mut self,
        (before, after): (Option<u64>, Option<u64>),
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

    /// Replace the stored mark within the commit or publication being
    /// prepared, after `reserve_fault`, checking what it replaces.
    pub(super) fn write_fault(
        &mut self,
        (before, after): (Option<u64>, Option<u64>),
    ) -> Result<(), Error> {
        if before == after {
            return Ok(());
        }
        let prior = match after {
            Some(at) => {
                self.pool_tree
                    .insert(&mut self.cache, &mut self.store, FAULT, &encode(at))?
            }
            None => self
                .pool_tree
                .remove(&mut self.cache, &mut self.store, &FAULT)?,
        };
        if prior != before.map(|at| encode(at).to_vec()) {
            return Err(Error::Invalid);
        }
        self.history.records.integrity_fault = after;
        self.ro_compat |= POLICY_RO;
        Ok(())
    }

    /// After a commit or publication: a standing mark carries what the
    /// table learned.
    pub(crate) fn fault_saved(&mut self) {
        if self.fault_standing() {
            self.store.integrity.fault_saved();
            self.store.repairs.fault_saved();
        }
    }

    /// Commit hook: set the mark in an ordinary commit. Without room for
    /// it the next commit retries, as for the unsaved filter; any other
    /// failure, the tree change's included, fails the commit.
    pub(crate) fn stage_fault(&mut self) -> Result<(), Error> {
        // The commit's own rebind drops every pending request.
        let next = self.fault_next(false, None, true)?;
        match self.reserve_fault(next, Purpose::Freeing) {
            Err(Error::NoSpace) => return Ok(()),
            r => r?,
        }
        self.write_fault(next)?;
        self.fault_saved();
        Ok(())
    }
}

#[cfg(test)]
std::thread_local! {
    /// Tests only: every reservation for a change of the mark finds no room.
    pub(crate) static NO_ROOM: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_is_canonical() {
        let b = encode(7);
        assert_eq!(decode(&b, 7), Ok(7));
        assert_eq!(decode(&b, 9), Ok(7));
        assert!(decode(&b, 6).is_err(), "after the root");
        assert!(decode(&encode(0), 7).is_err());
        let mut bad = b;
        bad[1] = 1;
        assert!(decode(&bad, 7).is_err());
        bad = b;
        bad[0] = 2;
        assert!(decode(&bad, 7).is_err());
        assert!(decode(&b[..15], 7).is_err());
    }
}
