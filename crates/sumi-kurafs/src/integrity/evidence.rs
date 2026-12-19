//! Private evidence for one live file handle (6I-4, design Q9). The
//! service supplies its current permission rule as a closure; the engine
//! only resolves metadata with the store held read-only and not observing,
//! so a status page never queues a repair, records evidence (not even on a
//! read-only mount that keeps findings in memory) or writes. Service
//! storage is refused here (K9),
//! whatever the rule says. Restore candidates are a bounded hint found by
//! the opener's saved relative path: a path grants no access, and every
//! step is checked again under the caller's current rights.
use super::{Detail, IntegrityRecord, Verified};
use crate::{Disk, Error, FileRange, Guid, ObjId, ObjKind, Pool, Stat, VolId, format::STAGE6};
use alloc::vec::Vec;

/// The right asked of the service's rule at each metadata step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Pass through a directory on the hint path.
    Search,
    /// See the file's name in its parent directory.
    ListAndSearch,
    /// Read the file's private evidence: the live file, and the saved
    /// file behind each restore candidate.
    ReadFile,
}

/// One answer for a live file. `revision` changes whenever anything the
/// reply carries changes, so a binding that matches implies the same rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEvidence {
    pub record: IntegrityRecord,
    pub copies: u8,
    pub revision: u64,
    /// Newest first, at most [`RECENT`].
    pub candidates: Vec<Guid>,
}

/// Most bytes of a saved hint path; the service charges every connection
/// for it. Bounds both retained metadata and synchronous path work.
pub const HINT_BYTES: usize = 512;
/// Most components of a hint path that are walked.
pub const HINT_COMPONENTS: usize = 8;
/// Most recent saved points examined for candidates, whatever access the
/// caller has to each, so a page never walks an unbounded history.
pub const RECENT: usize = 32;

// Holds the store read-only, and not observing, for the whole resolution,
// then restores both: resolving evidence records none, even on a read-only
// mount that keeps its findings in memory (6I-10).
struct Metadata<'a, D: Disk> {
    pool: &'a mut Pool<D>,
    read_only: bool,
    observing: bool,
}

impl<D: Disk> Drop for Metadata<'_, D> {
    fn drop(&mut self) {
        self.pool.store.set_read_only(self.read_only);
        self.pool.store.set_observing(self.observing);
    }
}

impl<D: Disk> Pool<D> {
    fn evidence_metadata(&mut self) -> Metadata<'_, D> {
        let read_only = self.store.is_read_only();
        let observing = self.store.observing();
        self.store.set_read_only(true);
        self.store.set_observing(false);
        Metadata {
            pool: self,
            read_only,
            observing,
        }
    }

    /// Read private evidence for the live file only. Resolve its current
    /// identity through metadata with the store held read-only, so a bad
    /// metadata copy found here queues no repair. Never read file
    /// contents or walk history. The caller combines this with the
    /// volume's [`copy_policy`](Pool::copy_policy) for expected copies.
    pub fn integrity(&mut self, vol: VolId, obj: ObjId) -> Result<IntegrityRecord, Error> {
        let metadata = self.evidence_metadata();
        let stat = metadata.pool.stat(vol, obj)?;
        metadata.record(vol, obj, stat)
    }

    /// Evidence for the live file `obj` if `allowed` grants
    /// [`Access::ReadFile`] on it now; `None` with nothing private when
    /// it does not, or when the volume is service storage. `hint` is the
    /// opener's path relative to the volume root. It may only suggest
    /// restore candidates, never select the file reported on.
    pub fn file_evidence(
        &mut self,
        vol: VolId,
        obj: ObjId,
        hint: Option<&str>,
        allowed: impl Fn(Stat, Access) -> bool,
    ) -> Result<Option<FileEvidence>, Error> {
        let policy = self.copy_policy(vol)?;
        let volume = self.vol(vol)?;
        if volume.kind == crate::VolumeKind::Service || volume.name.starts_with("service/") {
            return Ok(None);
        }
        let history = volume.kind == crate::VolumeKind::File;
        let mut metadata = self.evidence_metadata();
        let stat = metadata.pool.stat(vol, obj)?;
        if stat.kind != ObjKind::File || !allowed(stat, Access::ReadFile) {
            return Ok(None);
        }
        let record = metadata.record(vol, obj, stat)?;
        let mut candidates = Vec::new();
        if history
            && metadata.pool.has_history(vol)
            && let Some(path) =
                hint.filter(|s| s.len() <= HINT_BYTES && s.split('/').count() <= HINT_COMPONENTS)
            && unreadable_hides(metadata.visible(vol, obj, None, path, &allowed))?
        {
            // The order and cap do not depend on access: never scan an
            // unbounded series of hidden or draining points for one page.
            let points = metadata
                .pool
                .history
                .catalogue
                .rows
                .range((vol.0, 0)..=(vol.0, u64::MAX))
                .rev()
                .take(RECENT)
                .filter(|(_, s)| s.drain.is_none() && s.volume == policy.volume)
                .map(|(&(_, number), s)| crate::SnapshotId {
                    volume: vol,
                    number,
                    guid: s.guid,
                })
                .collect::<Vec<_>>();
            for point in points {
                // A damaged saved point or directory cannot authorize a
                // candidate, and need not block the status of the live file.
                let seen = match metadata.pool.open_snapshot(point) {
                    Ok(reader) => metadata.visible(vol, obj, Some(&reader), path, &allowed),
                    Err(err) => Err(err),
                };
                if unreadable_hides(seen)? {
                    candidates.push(point.guid);
                }
            }
        }
        let revision = revision(
            metadata.pool.uuid(),
            vol,
            stat,
            &policy,
            &record,
            &candidates,
        );
        Ok(Some(FileEvidence {
            record,
            copies: policy.copies,
            revision,
            candidates,
        }))
    }
}

impl<D: Disk> Metadata<'_, D> {
    /// Whether `path` reaches `obj` from the volume root, live or in the
    /// saved cut `reader`, with every step allowed now.
    fn visible(
        &mut self,
        vol: VolId,
        obj: ObjId,
        reader: Option<&crate::SnapshotReader>,
        path: &str,
        allowed: &impl Fn(Stat, Access) -> bool,
    ) -> Result<bool, Error> {
        let mut names = path.split('/').peekable();
        let mut at = crate::ROOT_OBJ;
        while let Some(name) = names.next() {
            if matches!(name, "" | "." | ".." | ".versions") {
                return Ok(false);
            }
            let dir = match reader {
                Some(r) => self.pool.snapshot_stat(r, at)?,
                None => self.pool.stat(vol, at)?,
            };
            let access = if names.peek().is_none() {
                Access::ListAndSearch
            } else {
                Access::Search
            };
            if dir.kind != ObjKind::Dir || !allowed(dir, access) {
                return Ok(false);
            }
            let child = match reader {
                Some(r) => self.pool.snapshot_lookup(r, at, name.as_bytes())?,
                None => self.pool.lookup(vol, at, name.as_bytes())?,
            };
            let Some(child) = child else {
                return Ok(false);
            };
            at = child;
        }
        if at != obj {
            return Ok(false);
        }
        let stat = match reader {
            Some(r) => self.pool.snapshot_stat(r, at)?,
            None => self.pool.stat(vol, at)?,
        };
        Ok(stat.kind == ObjKind::File && allowed(stat, Access::ReadFile))
    }

    fn record(&self, vol: VolId, obj: ObjId, stat: Stat) -> Result<IntegrityRecord, Error> {
        match stat.kind {
            ObjKind::Dir => return Err(Error::IsDir),
            ObjKind::Symlink => return Err(Error::Invalid),
            ObjKind::File => {}
        }
        let volume = self.pool.vol(vol)?;
        let file = FileRange {
            volume: volume.uuid,
            object: obj,
            owner: stat.uid,
            data_generation: stat.data_gen,
            length: stat.size,
            offset: 0,
            snapshot: None,
        };
        let dirty = !STAGE6
            || self.read_only
            || self.pool.policy.preview
            || volume.tree.is_dirty()
            || volume.data.contains_key(&obj.0);
        self.pool.store.integrity.lookup(vol, file, dirty)
    }
}

/// A path that cannot be read for damage or a device error authorizes no
/// candidate, live or saved, and never hides the file's own status.
fn unreadable_hides(seen: Result<bool, Error>) -> Result<bool, Error> {
    match seen {
        Err(Error::Damaged(_) | Error::Disk(crate::DiskError::Io)) => Ok(false),
        other => other,
    }
}

/// Everything a reply depends on: the incarnation and its metadata
/// (owner, mode and times included), the protection policy, the
/// summary, every detail and every candidate. A policy change need not
/// change the data generation, and a permission change can change the
/// candidate set before any commit.
fn revision(
    pool: Guid,
    vol: VolId,
    stat: Stat,
    policy: &crate::protection::CopyPolicy,
    record: &IntegrityRecord,
    candidates: &[Guid],
) -> u64 {
    let mut h = blake3::Hasher::new();
    h.update(b"KuraFS file evidence v1");
    h.update(&pool);
    h.update(&vol.0.to_le_bytes());
    h.update(&crate::version_identity(
        policy.volume,
        record.file().object,
        stat,
    ));
    h.update(&stat.uid.to_le_bytes());
    h.update(&policy.generation.to_le_bytes());
    h.update(&[policy.copies]);
    h.update(&record.revision().to_le_bytes());
    let (verified, at) = match record.verified() {
        Verified::Absent => (0, 0),
        Verified::At(ns) => (1, ns),
        Verified::ClockInvalid => (2, 0),
    };
    h.update(&[
        record.state() as u8,
        record.replicas() as u8,
        record.repair() as u8,
        u8::from(record.incomplete()),
        verified,
    ]);
    h.update(&at.to_le_bytes());
    h.update(&record.verified_bytes().to_le_bytes());
    // Count first, so details and candidates cannot shift into each other.
    h.update(&(record.details().count() as u64).to_le_bytes());
    for Detail {
        offset,
        length,
        issue,
    } in record.details()
    {
        h.update(&offset.to_le_bytes());
        h.update(&length.to_le_bytes());
        h.update(&[issue as u8]);
    }
    h.update(&(candidates.len() as u64).to_le_bytes());
    for id in candidates {
        h.update(id);
    }
    let mut key = [0; 8];
    key.copy_from_slice(&h.finalize().as_bytes()[..8]);
    u64::from_le_bytes(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DamageKind, DiskError};

    #[test]
    fn an_unreadable_path_hides_only_the_candidate() {
        for err in [
            crate::pool::damaged(5, DamageKind::Checksum),
            Error::Disk(DiskError::Io),
        ] {
            assert_eq!(unreadable_hides(Err(err)), Ok(false));
        }
        assert_eq!(unreadable_hides(Ok(true)), Ok(true));
        for err in [Error::Disk(DiskError::Gone), Error::ReadOnly, Error::Failed] {
            assert_eq!(unreadable_hides(Err(err)), Err(err));
        }
    }
}
