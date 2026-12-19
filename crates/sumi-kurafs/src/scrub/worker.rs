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
    /// `kura check`s that had diagnosed faults when the job began.
    diagnosed: u64,
    scan: Scan,
    result: Option<Observation>,
    // Once an acquired pin expires, publish one failed attempt. Never
    // restart the same durable operation at zero in a tight loop.
    expired: bool,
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
        let resuming = self.job.is_some();
        if !resuming {
            if pool.maintenance_ready().is_err() {
                return Ok(P::Blocked);
            }
            self.job = Some(Job {
                expected,
                epoch: pool.store.repairs.epoch(),
                diagnosed: pool.store.integrity.diagnosed(),
                session: pool.store.repairs.session(),
                scan: Scan::default(),
                result: None,
                expired: false,
            });
        }
        let job = self.job.as_mut().ok_or(Error::Invalid)?;
        if !job.expired && job.result.is_none() {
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
                Err(Error::Busy) if resuming => {
                    job.expired = true;
                    pool.store.repairs.require_rescan();
                    return Ok(P::Checking);
                }
                Err(Error::Busy) => {
                    // Another diagnosis can temporarily own the only pin.
                    self.job = None;
                    return Ok(P::Blocked);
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
        if job.expired {
            let result = pool.finish_scrub(expected, Phase::Failed, None, 0, 0, now);
            if matches!(result, Err(Error::NoSpace | Error::Busy)) && !pool.failed {
                return Ok(P::Blocked);
            }
            self.job = None;
            // A failed attempt is paced like any other finish. Sustained
            // commits can fail every pass, so refused targets retry here too.
            if result.is_ok() {
                pool.store.repairs.retry_refused();
            }
            return result.map(|done| P::Finished(done.phase));
        }
        let obs = job.result.as_ref().ok_or(Error::Invalid)?;
        let same = Cut::of(pool)? == obs.cut;
        // An exclusion recorded mid-pass was not seen by the whole walk, and
        // a check that diagnosed faults meanwhile may have found damage the
        // walk had passed (the note leaves the epoch alone, K-M1).
        let recent = pool.store.repairs.epoch() != job.epoch
            || pool.store.integrity.diagnosed() != job.diagnosed
            || job.epoch == u64::MAX
            || obs.ledger != pool.store.chunks().ledger().generation;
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
        // `phase` is Clean only when neither the epoch nor the diagnosis count moved.
        let clean = phase == Phase::Clean && pool.store.repairs.epoch() == job.epoch;
        if clean {
            // Matching evidence (Q3), even with commits during the pass. A
            // live row with a finding is recorded only from a read of
            // committed data (a dirty file, a preview or a conversion
            // records none), and every current one was observed before
            // this job pinned its cut, the head then (an observation since
            // would have changed the epoch). So its block is in that cut,
            // or was freed before it and is held by no retained root, and
            // the pass reread every copy of every retained root clean.
            // Only the live table changes; the record, the queue and the
            // epoch stay as they are (K-M1).
            pool.store.integrity.discharge();
        }
        let queue = &mut pool.store.repairs;
        if same && clean {
            queue.scanned();
        } else {
            queue.require_rescan();
            queue.retry_refused();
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
