//! Explicit conversion controls. Each transition publishes a revision
//! under the same checks as a data replacement. Progress alone never
//! authorizes a write to an older or changed object.
use super::{Conversion, Preview};
use crate::{
    Disk, Error, Guid, ObjId, Pool, VolId,
    allocator::{Need, Purpose},
    format::history::POLICY_RO,
    health::Cut,
    quota::Trial,
    snapshot::timing::wall_stamp,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionAction {
    Pause,
    Resume,
    Cancel,
}

fn cut_digest(cut: &Cut) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(b"KuraFS conversion v1");
    hash.update(&cut.pool);
    hash.update(&cut.device);
    hash.update(&cut.commit.to_le_bytes());
    for ptr in [cut.pool_root, cut.chunk_root] {
        let mut bytes = [0; 96];
        ptr.encode(&mut bytes);
        hash.update(&bytes);
    }
    *hash.finalize().as_bytes()
}

impl<D: Disk> Pool<D> {
    /// One scheduler entry in volume order. Wrap at the end and include
    /// paused jobs so a turn never needs to scan all volumes.
    pub fn next_conversion(&self, after: Option<VolId>) -> Option<(VolId, Conversion)> {
        use core::ops::Bound::{Excluded, Unbounded};
        if self.is_failed() {
            return None;
        }
        let jobs = &self.history.records.conversions;
        let (&id, &job) = after
            .and_then(|v| jobs.range((Excluded(v.0), Unbounded)).next())
            .or_else(|| jobs.first_key_value())?;
        Some((VolId(id), job))
    }

    /// Last recorded progress only. Use preview_conversion to measure
    /// what remains, including changes made since the last replacement.
    pub fn conversion(&self, v: VolId) -> Result<Option<Conversion>, Error> {
        self.usable()?;
        self.check_attached(v)?;
        Ok(self.history.records.conversions.get(&v.0).copied())
    }

    /// The caller checks administrative access, binds the confirmed
    /// reduction to this exact preview and generates a fresh operation ID.
    pub fn start_conversion(
        &mut self,
        v: VolId,
        observed: &Preview,
        operation: Guid,
        confirm_reduction: bool,
        now: u64,
    ) -> Result<Conversion, Error> {
        self.maintenance_ready()?;
        if self.conversion(v)?.is_some() || self.stage_on(v) {
            return Err(Error::Busy);
        }
        if operation == [0; 16]
            || self
                .history
                .records
                .conversions
                .values()
                .any(|job| job.operation == operation)
        {
            return Err(Error::Invalid);
        }
        if self.preview_conversion(v)? != *observed {
            return Err(Error::Busy);
        }
        if observed.remaining_extents == 0 || (observed.policy.copies == 1 && !confirm_reduction) {
            return Err(Error::Invalid);
        }
        if observed.excluded_extents != 0 {
            return Err(Error::Busy);
        }
        let record = Conversion {
            pool: self.uuid(),
            volume: observed.policy.volume,
            generation: observed.policy.generation,
            copies: observed.policy.copies,
            root: cut_digest(&observed.cut),
            operation,
            started: self.next_commit()?,
            paused: false,
            object: ObjId(0),
            offset: 0,
            extents: 0,
            bytes: 0,
        };
        self.publish_verified(wall_stamp(now), None, |p| {
            p.stage_conversion(v, Some(record), Purpose::Normal)?;
            Ok(None)
        })?;
        Ok(record)
    }

    /// The caller must authorize the action against the latest job.
    /// Cancellation leaves completed replacements intact.
    pub fn control_conversion(
        &mut self,
        v: VolId,
        expected: Conversion,
        action: ConversionAction,
        now: u64,
    ) -> Result<Option<Conversion>, Error> {
        self.maintenance_ready()?;
        if self.conversion(v)? != Some(expected) {
            return Err(Error::Busy);
        }
        let next = match action {
            ConversionAction::Pause if !expected.paused => Some(Conversion {
                paused: true,
                ..expected
            }),
            ConversionAction::Resume if expected.paused => Some(Conversion {
                paused: false,
                ..expected
            }),
            ConversionAction::Cancel => None,
            _ => return Err(Error::Invalid),
        };
        self.publish_verified(wall_stamp(now), None, |p| {
            p.stage_conversion(
                v,
                next,
                if action == ConversionAction::Cancel {
                    Purpose::Freeing
                } else {
                    Purpose::Normal
                },
            )?;
            Ok(None)
        })?;
        Ok(next)
    }
}

impl Pool<Trial<'_>> {
    pub(crate) fn stage_conversion(
        &mut self,
        v: VolId,
        next: Option<Conversion>,
        purpose: Purpose,
    ) -> Result<(), Error> {
        let key = Conversion::key(v);
        let before = self.conversion(v)?.map(|job| job.encode()).transpose()?;
        // Only an explicit cancellation can reclaim the cursor with
        // the freeing margin. Completion must fit ordinary capacity.
        self.store
            .space_mut()
            .reserve_quiet(Need::call(0, 0), purpose)?;
        let prior = if let Some(job) = next {
            let bytes = job.encode()?;
            if Conversion::decode(key, &bytes, self.next_commit()?).is_err() {
                return Err(Error::Invalid);
            }
            self.history.records.conversions.insert(v.0, job);
            self.history
                .records
                .validate_conversions(self.uuid(), &self.vols)
                .map_err(|_| Error::Invalid)?;
            self.ro_compat |= POLICY_RO;
            self.pool_tree
                .insert(&mut self.cache, &mut self.store, key, &bytes)?
        } else {
            self.history
                .records
                .conversions
                .remove(&v.0)
                .ok_or(Error::NotFound)?;
            self.pool_tree
                .remove(&mut self.cache, &mut self.store, &key)?
        };
        if prior.as_deref() != before.as_ref().map(|b| b.as_slice()) {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod stamp_tests;
#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
