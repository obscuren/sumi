//! Pacing of health turns, and the budget of a clean stop (6I-8).
use super::{Act, Dates, FINISH_NS, FINISH_STEPS, GAP_NS, Health, RETRY_MAX_NS, RETRY_NS, ready};
use sumi_kurafs::{Disk, Error, Pool};

impl Health {
    pub(super) fn paced<D: Disk>(
        &mut self,
        pool: &mut Pool<D>,
        mono: u64,
        clocks: Dates,
    ) -> Result<Act, Error> {
        let result = self.step(pool, mono, clocks);
        self.settle(mono, result)
    }

    /// Pace after a step: a gap after work, a doubling wait after a refusal.
    pub(super) fn settle(&mut self, mono: u64, result: Result<Act, Error>) -> Result<Act, Error> {
        match result {
            Ok(Act::Idle) => Ok(Act::Idle),
            Ok(act) => {
                // A refused file is retired like a skipped one.
                self.delay = 0;
                self.next = mono.saturating_add(GAP_NS);
                Ok(act)
            }
            Err(Error::Busy | Error::NoSpace) => {
                self.delay = self.delay.saturating_mul(2).clamp(RETRY_NS, RETRY_MAX_NS);
                self.next = mono.saturating_add(self.delay);
                Ok(Act::Idle)
            }
            // The next observation shows the warning; owed work stays,
            // paced so a refusal while the pool looks writable never spins.
            Err(Error::Failed | Error::ReadOnly) => {
                self.next = mono.saturating_add(RETRY_NS);
                Ok(Act::Idle)
            }
            Err(e) => Err(e),
        }
    }

    /// Before a clean stop, after the final client commit: apply what is
    /// owed within a small budget. The first refusal ends it; what is left
    /// is lost with the process (the evidence is marked incomplete and
    /// notices are at least once), never published half.
    pub fn finish<D: Disk>(
        &mut self,
        pool: &mut Pool<D>,
        clock: impl Fn() -> u64,
        dates: Dates,
    ) -> Result<(), Error> {
        let end = clock().saturating_add(FINISH_NS);
        for _ in 0..FINISH_STEPS {
            let mono = clock();
            if mono >= end || !ready(pool) {
                break;
            }
            self.next = 0;
            if self.paced(pool, mono, dates)? == Act::Idle {
                break;
            }
        }
        Ok(())
    }
}
