//! A conversion owns no writable disk between dispatch turns. Reopen,
//! publication, cancellation and a different policy all invalidate a scan.
use super::{Conversion, Preview};
use crate::{
    BLOCK, Disk, Error, FileRange, Pool, VolId, format::BlockPtr, health::Cut, pool::Charge,
    quota::Trial, store::Copies,
};
use alloc::{boxed::Box, sync::Arc};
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

enum Projection {
    Ready(Option<Charge>),
    // A transient failure in the isolated view is still adverse
    // evidence. Only the live queue is bound to the current session.
    Fault(Copies),
}

struct Proof {
    report: Preview,
    projection: Projection,
}

struct Job {
    session: Arc<()>,
    epoch: u64,
    id: VolId,
    expected: Conversion,
    cut: Cut,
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
        if let Some(job) = &self.job
            && (job.id != v
                || !pool.store.repairs.owns(&job.session)
                || pool.store.repairs.epoch() != job.epoch
                || pool.uncommitted()
                || Cut::of(pool)? != job.cut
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
                epoch: pool.store.repairs.epoch(),
                id: v,
                expected,
                cut: Cut::of(pool)?,
                proof: Box::pin(async move {
                    let mut report = view.conversion_coverage(v, false).await?;
                    let mut charge = None;
                    let limits = report.usage.limits;
                    if report.remaining_extents == 0 {
                        // A matching profile alone cannot certify completion.
                        // Verify every live data copy on the final pass.
                        report = view.conversion_coverage(v, true).await?;
                    } else if (limits.limit != 0 || limits.reserve != 0)
                        && report.excluded_extents == 0
                        && let Some((file, from)) = report.first
                    {
                        let observed = view.conversion_source(v, file, from)?;
                        if observed.faults.iter().any(Option::is_some) {
                            return Ok(Proof {
                                report,
                                projection: Projection::Fault(observed),
                            });
                        }
                        let bytes = observed
                            .bytes
                            .map_err(|why| crate::pool::damaged(from.addr, why))?;
                        let next = expected.advance(file, from)?;
                        charge = Some(
                            view.project_charge(v, report.usage.charged(), |trial| {
                                next.stage(trial, v, from, &bytes)?;
                                Ok(())
                            })
                            .await?,
                        );
                    }
                    Ok(Proof {
                        report,
                        projection: Projection::Ready(charge),
                    })
                }),
            });
        }
        let mut cx = Context::from_waker(Waker::noop());
        let job = self.job.as_mut().ok_or(Error::Invalid)?;
        for _ in 0..budget {
            if let Poll::Ready(proof) = job.proof.as_mut().poll(&mut cx) {
                self.job = None;
                let Proof { report, projection } = match proof {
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
                return match pool.convert_one(v, expected, report, projection) {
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
        projection: Projection,
    ) -> Result<ConversionProgress, Error> {
        use ConversionProgress as P;
        if self.conversion(v)? != Some(expected)
            || Cut::of(self)? != report.cut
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
        let (charge, observed) = match projection {
            Projection::Ready(charge) => (charge, self.conversion_source(v, file, from)?),
            Projection::Fault(observed) => (None, observed),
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
    ) -> Result<Copies, Error> {
        let stat = self.stat(v, file.object)?;
        if file.snapshot.is_some()
            || stat.data_gen != file.data_generation
            || stat.size != file.length
            || stat.uid != file.owner
            || self
                .file_reference(v, file.object, file.offset)?
                .map(|p| p.0)
                != Some(from)
        {
            return Err(Error::Busy);
        }
        self.store.inspect_replicas(&from, None)
    }
}
