//! Outstanding findings for the pool state (design Q3, row I07). A known
//! fault keeps the pool degraded until matching evidence resolves it: a
//! drained repair queue or a restart never turns it back into healthy.
use super::{IntegrityRecord, cache::Key};
use crate::{Disk, ObjId, Pool, VolId};

/// A damaged or degraded copy, a failed repair, or a lost finding. A bare
/// incomplete marker is not a finding: pool status reports lost evidence
/// on its own ([`Pool::integrity_incomplete`]), never as a state.
pub(super) fn finding(r: &IntegrityRecord) -> bool {
    r.unresolved() && !r.marker_only()
}

impl<D: Disk> Pool<D> {
    /// Files with an unresolved finding: every live row that holds one,
    /// and every saved row with one that the live table no longer
    /// describes (a tracking failure keeps the saved findings). A live row
    /// decides for its file, so a repair or a whole verification counts at
    /// once, before the next checkpoint saves it. Reads memory only.
    pub fn integrity_unresolved(&self) -> usize {
        let cache = &self.store.integrity;
        let saved = self
            .history
            .records
            .integrity
            .iter()
            .filter(|&(&(id, obj), row)| {
                let key: Key = (VolId(id), row.file().volume, ObjId(obj));
                finding(row) && !cache.has_row(&key)
            })
            .count();
        cache.count(finding) + saved
    }
}
