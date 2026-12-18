//! A scrub reports only its original, fully checked cut. It never uses
//! the result as authority to write a replica. The ordinary repair queue
//! revalidates each candidate after the status commit.
use super::{Phase, ScrubCut, ScrubRecord};
use crate::{
    CheckSteps, Disk, Error, Pool,
    health::{self, Cut, State},
    scan::{Observation, Scan},
};
use alloc::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrubProgress {
    Idle,
    Paused,
    Checking,
    Blocked,
    Stale,
    /// Read the published counts and cut with Pool::scrub_status.
    Finished(Phase),
}

#[derive(Default)]
pub struct ScrubWorker {
    job: Option<Job>,
}
struct Job {
    expected: ScrubRecord,
    session: Arc<()>,
    epoch: u64,
    scan: Scan,
    result: Option<Observation>,
}

impl ScrubWorker {
    /// A step is one bounded scan turn or the final publication. No
    /// foreground I/O can interleave with the publication itself. Pass
    /// a validated wall timestamp in nanoseconds, or zero when unknown.
    pub fn step<D: Disk + Clone + 'static>(
        &mut self,
        pool: &mut Pool<D>,
        budget: usize,
        now: u64,
    ) -> Result<ScrubProgress, Error> {
        use ScrubProgress as P;
        pool.writable()?;
        if !(1..=CheckSteps::MAX_BUDGET).contains(&budget) {
            return Err(Error::Invalid);
        }
        let current = pool.scrub_status();
        if self.job.as_ref().is_some_and(|job| {
            Some(job.expected) != current || !pool.store.repairs.owns(&job.session)
        }) {
            self.job = None;
            return Ok(P::Stale);
        }
        let Some(expected) = current else {
            return Ok(P::Idle);
        };
        match expected.phase {
            Phase::Paused => return Ok(P::Paused),
            Phase::Active => {}
            _ => return Ok(P::Idle),
        }
        if self.job.is_none() {
            if pool.maintenance_ready().is_err() {
                return Ok(P::Blocked);
            }
            self.job = Some(Job {
                expected,
                epoch: pool.store.repairs.epoch(),
                session: pool.store.repairs.session(),
                scan: Scan::default(),
                result: None,
            });
        }
        let job = self.job.as_mut().ok_or(Error::Invalid)?;
        if job.result.is_none() {
            match job.scan.step(pool, budget) {
                Ok(None) => return Ok(P::Checking),
                Ok(Some(observation)) => {
                    if health::classify(&observation.report, false, observation.header_fault)
                        == State::ReadOnly
                    {
                        pool.failed = true;
                        self.job = None;
                        return Err(Error::ReadOnly);
                    }
                    job.result = Some(observation);
                    return Ok(P::Checking);
                }
                Err(Error::Busy) => {
                    self.job = None;
                    return Ok(P::Stale);
                }
                Err(e) => {
                    pool.failed = true;
                    self.job = None;
                    return Err(e);
                }
            }
        }
        if pool.maintenance_ready().is_err() || pool.repair_status().pending != 0 {
            return Ok(P::Blocked);
        }
        let obs = job.result.as_ref().ok_or(Error::Invalid)?;
        let same = Cut::of(pool)? == obs.cut;
        let recent = pool.store.repairs.epoch() != job.epoch || job.epoch == u64::MAX;
        let phase = if obs.clean() && !recent {
            Phase::Clean
        } else {
            Phase::Unresolved
        };
        let cut = ScrubCut {
            commit: obs.cut.commit,
            digest: obs.digest,
        };
        let report = &obs.report;
        let findings = (report.replica_faults.len() as u64)
            .saturating_add(report.damaged.len() as u64)
            .saturating_add(u64::from(obs.header_fault))
            .saturating_add(u64::from(recent));
        let done = match pool.finish_scrub(
            expected,
            phase,
            Some(cut),
            report.blocks_verified,
            findings,
            now,
        ) {
            Ok(record) => record,
            Err(Error::NoSpace | Error::Busy) if !pool.failed => return Ok(P::Blocked),
            Err(e) => {
                self.job = None;
                return Err(e);
            }
        };
        let queue = &mut pool.store.repairs;
        if same && phase == Phase::Clean && queue.epoch() == job.epoch {
            queue.scanned();
        } else {
            queue.require_rescan();
            // Even this status commit can retire a scanned root. Requeue
            // only observations with a retained parent. A pointer whose
            // last owner has aged out is stale, not current tree damage.
            let kept = pool.ring.kept();
            for f in &report.replica_faults {
                if kept.iter().any(|root| root.commit == f.commit) {
                    queue.observe(f.pointer, f.fault, f.file);
                }
            }
        }
        self.job = None;
        Ok(P::Finished(done.phase))
    }
}
