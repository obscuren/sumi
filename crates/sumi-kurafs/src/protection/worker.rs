//! A conversion owns no writable disk between dispatch turns. A reopen or
//! a change to the selected volume or its holders invalidates a scan.
use super::{Conversion, Preview};
use crate::{
    BLOCK, Disk, Error, FileRange, Pool, VolId, format::BlockPtr, quota::Trial, store::Copies,
};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{
    future::Future,
    pin::Pin,
    task::{Context, Poll, Waker},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionProgress {
    Idle,
    Paused,
    Checking,
    Stale,
    Blocked,
    NoSpace,
    Converted(Conversion),
    Complete,
}

impl Conversion {
    fn advance(self, file: FileRange, from: BlockPtr) -> Result<Self, Error> {
        Ok(Self {
            object: file.object,
            offset: file.offset,
            extents: self.extents.checked_add(1).ok_or(Error::Invalid)?,
            bytes: self
                .bytes
                .checked_add(u64::from(from.blocks) * BLOCK as u64)
                .ok_or(Error::Invalid)?,
            ..self
        })
    }

    fn stage(
        self,
        trial: &mut Pool<Trial<'_>>,
        v: VolId,
        from: BlockPtr,
        bytes: &[u8],
    ) -> Result<BlockPtr, Error> {
        let kind = trial.data_kind(v)?;
        let to = trial.replace_extent(v, self.object, self.offset, from, kind, bytes)?;
        trial.stage_conversion(v, Some(self), crate::allocator::Purpose::Normal)?;
        Ok(to)
    }
}

struct Proof {
    report: Preview,
    // Preserve transient read failures even if the writer could retry.
    fault: Option<Copies>,
}

/// Only the selected volume is walked between turns. CoW keeps its
/// live data, reference counts and active dead lists reachable as long
/// as these exact roots are still current. Purge and rewind replace the
/// entire mount session. No allocation, quota decision or pool-wide
/// ownership proof crosses a publication.
struct Selection {
    root: BlockPtr,
    room: crate::volume::Room,
    holders: Vec<((u64, u64), crate::format::history::Snapshot)>,
    checked: u64,
}

impl Selection {
    fn new<D: Disk>(pool: &Pool<D>, v: VolId) -> Result<Self, Error> {
        let vol = pool.vol(v)?;
        Ok(Self {
            root: vol.disk_root.ok_or(Error::Busy)?,
            room: vol.room.clone(),
            holders: pool
                .history
                .catalogue
                .rows
                .range((v.0, 0)..=(v.0, u64::MAX))
                .map(|(key, s)| (*key, s.clone()))
                .collect(),
            checked: pool.last_commit(),
        })
    }

    fn current<D: Disk>(&mut self, pool: &Pool<D>, v: VolId) -> bool {
        if self.checked == pool.last_commit() {
            return true;
        }
        let Ok(vol) = pool.vol(v) else {
            return false;
        };
        if vol.disk_root != Some(self.root)
            || vol.room != self.room
            || !pool
                .history
                .catalogue
                .rows
                .range((v.0, 0)..=(v.0, u64::MAX))
                .eq(self.holders.iter().map(|(key, s)| (key, s)))
        {
            return false;
        }
        self.checked = pool.last_commit();
        true
    }
}

struct Job {
    session: Arc<()>,
    epoch: u64,
    id: VolId,
    expected: Conversion,
    selection: Selection,
    proof: Pin<Box<dyn Future<Output = Result<Proof, Error>>>>,
}

/// Each step polls a bounded number of ownership checkpoints and
/// publishes at most one new extent. Callers serialize all publication
/// and supply disk clones sharing the same storage, as for RepairWorker.
#[derive(Default)]
pub struct ConversionWorker {
    job: Option<Job>,
}

impl ConversionWorker {
    pub fn step<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        v: VolId,
        budget: usize,
    ) -> Result<ConversionProgress, Error> {
        use ConversionProgress as P;
        pool.writable()?;
        if !(1..=crate::CheckSteps::MAX_BUDGET).contains(&budget) {
            return Err(Error::Invalid);
        }
        // A cancelled volume may already have been removed. Discard
        // the suspended proof before doing a fresh volume lookup.
        if let Some(job) = &mut self.job
            && (job.id != v
                || !pool.store.repairs.owns(&job.session)
                || pool.store.repairs.conversion_epoch(job.expected.volume) != job.epoch
                || pool.uncommitted()
                || !job.selection.current(pool, v)
                || pool.conversion(v)? != Some(job.expected))
        {
            self.job = None;
            return Ok(P::Stale);
        }
        let Some(expected) = pool.conversion(v)? else {
            return Ok(P::Idle);
        };
        if expected.paused {
            return Ok(P::Paused);
        }
        if pool.maintenance_ready().is_err()
            || pool.changing_membership(v)
            || pool.store.repairs.epoch() == u64::MAX
            || pool.store.repairs.front().is_some()
        {
            self.job = None;
            return Ok(P::Blocked);
        }
        if self.job.is_none() {
            let mut view = pool.repair_read_view()?;
            self.job = Some(Job {
                session: pool.store.repairs.session(),
                epoch: pool.store.repairs.conversion_epoch(expected.volume),
                id: v,
                expected,
                selection: Selection::new(pool, v)?,
                proof: Box::pin(async move {
                    let mut report = view.conversion_coverage(v, false).await?;
                    let mut fault = None;
                    let limits = report.usage.limits;
                    if report.remaining_extents == 0 {
                        // A matching profile alone cannot certify completion.
                        // Verify every live data copy on the final pass.
                        report = view.conversion_coverage(v, true).await?;
                    } else if (limits.limit != 0 || limits.reserve != 0)
                        && report.excluded_extents == 0
                        && let Some((file, from)) = report.first
                    {
                        let (observed, _) = view.conversion_source(v, file, from)?;
                        if observed.faults.iter().any(Option::is_some) {
                            fault = Some(observed);
                        } else {
                            observed
                                .bytes
                                .map_err(|why| crate::pool::damaged(from.addr, why))?;
                        }
                    }
                    Ok(Proof { report, fault })
                }),
            });
        }
        let mut cx = Context::from_waker(Waker::noop());
        let job = self.job.as_mut().ok_or(Error::Invalid)?;
        for _ in 0..budget {
            if let Poll::Ready(proof) = job.proof.as_mut().poll(&mut cx) {
                self.job = None;
                let Proof { report, fault } = match proof {
                    Err(Error::NoSpace) => return Ok(P::NoSpace),
                    Ok(r) => r,
                    Err(Error::Busy) => {
                        pool.store.repairs.require_rescan();
                        return Ok(P::Blocked);
                    }
                    Err(e) => {
                        pool.failed = true;
                        return Err(e);
                    }
                };
                // No yield until the new mapping and cursor are durable.
                return match pool.convert_one(v, expected, report, fault) {
                    Err(Error::NoSpace) if !pool.failed => Ok(P::NoSpace),
                    Err(Error::Busy) if !pool.failed => Ok(P::Blocked),
                    Err(e @ (Error::Disk(crate::DiskError::Gone) | Error::Damaged(_))) => {
                        pool.failed = true;
                        Err(e)
                    }
                    other => other,
                };
            }
        }
        Ok(P::Checking)
    }
}

impl<D: Disk> Pool<D> {
    fn convert_one(
        &mut self,
        v: VolId,
        expected: Conversion,
        report: Preview,
        fault: Option<Copies>,
    ) -> Result<ConversionProgress, Error> {
        use ConversionProgress as P;
        if self.conversion(v)? != Some(expected)
            || self.uuid() != report.cut.pool
            || self.selected_device()?.uuid != report.cut.device
            || self.limits(v)? != report.usage.limits
            || self.copy_policy(v)? != report.policy
            || report.policy.generation != expected.generation
            || report.policy.copies != expected.copies
            || report.policy.volume != expected.volume
            || expected.paused
            || report.excluded_extents != 0
            || self.changing_membership(v)
        {
            return Ok(P::Blocked);
        }
        let parent = self.confirm_conversion_parent();
        self.settled(parent)?;
        let Some((file, from)) = report.first else {
            if report.remaining_extents != 0 {
                return Err(Error::Invalid);
            }
            self.publish_verified(None, None, |trial| {
                trial.stage_conversion(v, None, crate::allocator::Purpose::Normal)?;
                Ok(None)
            })?;
            return Ok(P::Complete);
        };
        let (observed, shared) = match fault {
            Some(observed) => (observed, false),
            None => self.conversion_source(v, file, from)?,
        };
        if observed.faults.iter().any(Option::is_some) {
            for fault in observed.faults.into_iter().flatten() {
                self.store.repairs.observe(from, fault, Some(file));
            }
            return Ok(P::Blocked);
        }
        let bytes = observed
            .bytes
            .map_err(|why| crate::pool::damaged(from.addr, why))?;
        let next = expected.advance(file, from)?;
        // Rebuild the exact physical write set and reserve calculation
        // on the writer's current allocator, never on a suspended view.
        let limits = report.usage.limits;
        let charge = if limits.limit != 0 || limits.reserve != 0 {
            Some(
                self.project_conversion(v, report.usage.charged(), from, shared, |trial| {
                    next.stage(trial, v, from, &bytes)
                })?,
            )
        } else {
            None
        };
        self.publish_verified(None, charge, |trial| {
            let to = next.stage(trial, v, from, &bytes)?;
            Ok(Some((to, bytes)))
        })?;
        Ok(P::Converted(next))
    }

    fn conversion_source(
        &mut self,
        v: VolId,
        file: FileRange,
        from: BlockPtr,
    ) -> Result<(Copies, bool), Error> {
        let stat = self.stat(v, file.object)?;
        let (current, count) = self
            .file_reference(v, file.object, file.offset)?
            .ok_or(Error::Busy)?;
        if file.snapshot.is_some()
            || stat.data_gen != file.data_generation
            || stat.size != file.length
            || stat.uid != file.owner
            || current != from
        {
            return Err(Error::Busy);
        }
        Ok((self.store.inspect_replicas(&from, None)?, count > 1))
    }
}
