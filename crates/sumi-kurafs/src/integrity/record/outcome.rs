//! Results of the repair worker for one verification unit.
use super::IntegrityRecord;
use crate::{Error, FileRange, format::BlockPtr};

impl IntegrityRecord {
    pub(crate) fn failed(
        &mut self,
        file: FileRange,
        ptr: BlockPtr,
        replica: u8,
    ) -> Result<bool, Error> {
        self.outcome(file, ptr, replica, None, false)
    }

    /// Call only after a flushed, verified reread of the requested copy.
    pub(crate) fn repaired(
        &mut self,
        file: FileRange,
        ptr: BlockPtr,
        replica: u8,
        utc_ns: u64,
    ) -> Result<bool, Error> {
        self.outcome(file, ptr, replica, Some(utc_ns), true)
    }

    /// The copy was already readable when the repair worker reread it.
    pub(crate) fn confirmed(
        &mut self,
        file: FileRange,
        ptr: BlockPtr,
        replica: u8,
        utc_ns: u64,
    ) -> Result<bool, Error> {
        self.outcome(file, ptr, replica, Some(utc_ns), false)
    }

    /// A clean covering scrub reread every copy after these findings were
    /// observed: clear them. Coverage, completion and an incomplete marker
    /// stay as they are; only a whole verification clears a marker.
    pub(crate) fn discharged(&mut self) -> bool {
        self.update(|row| {
            for u in &mut row.units {
                u.bad = 0;
                u.failed = 0;
                u.damaged = false;
            }
            row.units.retain(|u| u.repaired != 0);
            row.lost_damage = false;
            row.lost_degraded = false;
        })
        .unwrap_or(false)
    }

    fn outcome(
        &mut self,
        file: FileRange,
        ptr: BlockPtr,
        replica: u8,
        verified: Option<u64>,
        written: bool,
    ) -> Result<bool, Error> {
        if !self.matches(file) || replica > 1 {
            return Err(Error::Invalid);
        }
        let bit = 1 << replica;
        self.update(|row| {
            let Some(u) = row
                .units
                .iter_mut()
                .find(|u| u.offset == file.offset && u.ptr == ptr && u.bad & bit != 0)
            else {
                return;
            };
            let Some(utc_ns) = verified else {
                u.failed |= bit;
                return;
            };
            u.bad &= !bit;
            u.failed &= !bit;
            if written {
                u.repaired |= bit;
            }
            u.damaged = false;
            let span = u.span(file.length);
            row.units.retain(|u| u.bad != 0 || u.repaired != 0);
            row.cover(span, utc_ns);
        })
    }
}
