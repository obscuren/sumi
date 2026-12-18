//! Durable, pool-wide scrub controls. A running job never carries partial
//! verification credit. A pause, restart or lost pin requires a fresh walk.
mod record;
mod worker;
pub use worker::{ScrubProgress, ScrubWorker};

use crate::{
    DamageKind, Disk, Error, Guid, Pool,
    allocator::{Need, Purpose},
    format::{Key, Slot, history::POLICY_RO},
    snapshot::Records,
};
pub(crate) use record::TY_SCRUB;
pub use record::{Phase, ScrubCut, ScrubRecord};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrubAction {
    Pause,
    Resume,
    Cancel,
}

impl Records {
    pub(crate) fn add_scrub(
        &mut self,
        key: Key,
        raw: &[u8],
        pool: Guid,
        slot: Option<&Slot>,
    ) -> Result<(), DamageKind> {
        let slot = slot.ok_or(DamageKind::Decode)?;
        let [device] = slot.devices.as_slice() else {
            return Err(DamageKind::Decode);
        };
        let row = ScrubRecord::decode(key, raw, slot.commit)?;
        if self.scrub.is_some() || row.pool != pool || row.device != device.uuid {
            return Err(DamageKind::Decode);
        }
        self.scrub = Some(row);
        Ok(())
    }
}

// The scheduler checks the wall clock against its high-water mark.
// Never stamp a result earlier than the success it preserves.
fn stamp(now: u64, previous: Option<u64>) -> Option<u64> {
    ((record::FIRST..u64::MAX).contains(&now) && now >= previous.unwrap_or(0)).then_some(now)
}

impl<D: Disk> Pool<D> {
    /// Last published observation, scoped to its recorded cut. After any
    /// uncertain publication a checked reopen is required to learn the result.
    pub fn scrub_status(&self) -> Option<ScrubRecord> {
        if self.is_failed() {
            return None;
        }
        self.history.records.scrub
    }

    /// The caller checks administrative authority, supplies a fresh random
    /// run ID and passes validated wall time in nanoseconds (zero if unknown).
    /// Publish this control before selecting the cut to inspect.
    pub fn start_scrub(&mut self, operation: Guid, now: u64) -> Result<ScrubRecord, Error> {
        self.maintenance_ready()?;
        let prior = self.scrub_status();
        if prior.is_some_and(|s| matches!(s.phase, Phase::Active | Phase::Paused)) {
            return Err(Error::Busy);
        }
        if operation == [0; 16] || prior.is_some_and(|s| s.operation == operation) {
            return Err(Error::Invalid);
        }
        let next = ScrubRecord {
            pool: self.uuid(),
            device: self.selected_device()?.uuid,
            operation,
            started: self.next_commit()?,
            phase: Phase::Active,
            attempted: None,
            attempt_ns: None,
            successful: prior.and_then(|s| s.successful),
            success_ns: prior.and_then(|s| s.success_ns),
            blocks_verified: 0,
            findings: 0,
            ledger: prior.map_or(0, |s| s.ledger),
        };
        self.publish_scrub(next, now)
    }

    /// Authorize against the observed run. A resume keeps the operation
    /// ID but publishes a new start generation, fencing pre-pause results.
    pub fn control_scrub(
        &mut self,
        expected: ScrubRecord,
        action: ScrubAction,
        now: u64,
    ) -> Result<ScrubRecord, Error> {
        self.maintenance_ready()?;
        if self.scrub_status() != Some(expected) {
            return Err(Error::Busy);
        }
        let mut next = expected;
        match (expected.phase, action) {
            (Phase::Active, ScrubAction::Pause) => next.phase = Phase::Paused,
            (Phase::Paused, ScrubAction::Resume) => {
                next.phase = Phase::Active;
                next.started = self.next_commit()?;
            }
            (Phase::Active | Phase::Paused, ScrubAction::Cancel) => {
                next.phase = Phase::Cancelled;
                next.attempt_ns = stamp(now, expected.success_ns);
            }
            _ => return Err(Error::Invalid),
        }
        self.publish_scrub(next, now)
    }

    /// The serialized worker must check the pin, mount and exact cut
    /// immediately before publication. Only a completed clean walk may
    /// advance the success clock. Newer writes are outside its coverage.
    pub(crate) fn finish_scrub(
        &mut self,
        expected: ScrubRecord,
        phase: Phase,
        cut: Option<ScrubCut>,
        blocks: u64,
        findings: u64,
        now: u64,
    ) -> Result<ScrubRecord, Error> {
        self.maintenance_ready()?;
        if self.scrub_status() != Some(expected) {
            return Err(Error::Busy);
        }
        if expected.phase != Phase::Active
            || !matches!(phase, Phase::Failed | Phase::Unresolved | Phase::Clean)
            || cut.is_some_and(|c| c.commit > self.last_commit())
        {
            return Err(Error::Invalid);
        }
        let mut next = ScrubRecord {
            phase,
            attempted: cut,
            attempt_ns: stamp(now, expected.success_ns),
            blocks_verified: blocks,
            findings,
            ..expected
        };
        if phase == Phase::Clean {
            next.successful = cut;
            next.success_ns = next.attempt_ns;
            // The worker certifies only a pass that confirmed this ledger.
            next.ledger = self.store.chunks().ledger().generation;
        }
        self.publish_scrub(next, now)
    }

    fn publish_scrub(&mut self, next: ScrubRecord, now: u64) -> Result<ScrubRecord, Error> {
        let key = ScrubRecord::KEY;
        let previous = self.scrub_status();
        let before = previous.map(|s| s.encode()).transpose()?;
        let value = next.encode()?;
        ScrubRecord::decode(key, &value, self.next_commit()?).map_err(|_| Error::Invalid)?;
        self.publish_verified(stamp(now, previous.and_then(|s| s.success_ns)), None, |p| {
            p.store
                .space_mut()
                .reserve_quiet(Need::call(0, 0), Purpose::Normal)?;
            let prior = p
                .pool_tree
                .insert(&mut p.cache, &mut p.store, key, &value)?;
            if prior.as_deref() != before.as_ref().map(|b| b.as_slice()) {
                return Err(Error::Invalid);
            }
            p.history.records.scrub = Some(next);
            p.ro_compat |= POLICY_RO;
            Ok(None)
        })?;
        Ok(next)
    }
}

#[cfg(all(test, feature = "stage6-fixtures"))]
mod tests;
