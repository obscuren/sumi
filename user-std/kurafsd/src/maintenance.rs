//! Deferred repair pacing between foreground drains.

use sumi_kurafs::{Error, RepairProgress, RepairWorker};

// Each wake buys at most one proof step and at most one final write.
// Always let the port deliver foreground packets between steps.
const CHECKPOINTS: usize = 8;
const STEP_NS: u64 = 2_000_000;
const RETRY_NS: u64 = 1_000_000_000;

#[derive(Default)]
pub(crate) struct Repairs {
    next: u64,
    worker: Option<RepairWorker>,
}

impl Repairs {
    /// Fold into the existing monotonic timer. An empty queue needs no wake.
    pub(crate) fn deadline(&self, pending: usize) -> Option<u64> {
        (pending != 0).then_some(self.next)
    }

    /// A publication can retire every outstanding request between turns.
    /// Keep a suspended proof only while it can make progress. Measure
    /// delays from completion so slow disk I/O never consumes the backoff.
    pub(crate) fn turn(
        &mut self,
        pending: usize,
        clock: impl Fn() -> u64,
        step: impl FnOnce(&mut RepairWorker, usize) -> Result<RepairProgress, Error>,
    ) -> Result<(), Error> {
        if pending == 0 {
            self.worker = None;
            return Ok(());
        }
        if clock() < self.next {
            return Ok(());
        }
        let mut worker = self.worker.take().unwrap_or_default();
        let delay = match step(&mut worker, CHECKPOINTS)? {
            RepairProgress::Checking => {
                self.worker = Some(worker);
                STEP_NS
            }
            RepairProgress::Verified | RepairProgress::Relocated | RepairProgress::AlreadyGood => {
                STEP_NS
            }
            RepairProgress::Idle
            | RepairProgress::Stale
            | RepairProgress::Blocked
            | RepairProgress::NoSource => RETRY_NS,
        };
        self.next = clock().saturating_add(delay);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn empty_queue_never_wakes_the_port_and_discards_a_stale_walk() {
        let mut repairs = Repairs::default();
        assert_eq!(repairs.deadline(0), None);
        assert_eq!(repairs.deadline(1), Some(0));
        repairs
            .turn(1, || 23, |_, _| Ok(RepairProgress::Checking))
            .unwrap();
        assert!(repairs.worker.is_some());
        repairs
            .turn(0, || 24, |_, _| panic!("queue emptied by publication"))
            .unwrap();
        assert!(repairs.worker.is_none());
        assert_eq!(repairs.deadline(0), None);
    }

    #[test]
    fn one_budget_per_turn_and_an_idle_wakeup_after_io_completes() {
        let mut repairs = Repairs::default();
        let now = Cell::new(1);
        let calls = Cell::new(0);
        for _ in 0..32 {
            repairs
                .turn(
                    64,
                    || now.get(),
                    |_, budget| {
                        assert!((1..=8).contains(&budget));
                        calls.set(calls.get() + 1);
                        now.set(50 * STEP_NS);
                        Ok(RepairProgress::Checking)
                    },
                )
                .unwrap();
        }
        assert_eq!(calls.get(), 1);
        assert_eq!(repairs.deadline(64), Some(51 * STEP_NS));
        now.set(51 * STEP_NS);
        repairs
            .turn(64, || now.get(), |_, _| Ok(RepairProgress::Verified))
            .unwrap();
        assert!(repairs.worker.is_none());
        assert_eq!(repairs.deadline(63), Some(52 * STEP_NS));
    }

    #[test]
    fn blocked_work_backs_off_even_when_a_read_requeues_the_fault() {
        for outcome in [RepairProgress::Blocked, RepairProgress::NoSource] {
            let mut repairs = Repairs::default();
            repairs.turn(1, || 1, |_, _| Ok(outcome)).unwrap();
            assert!(repairs.worker.is_none());
            assert_eq!(repairs.deadline(1), Some(1 + RETRY_NS));
            repairs.turn(0, || 2, |_, _| panic!()).unwrap();
            repairs
                .turn(1, || RETRY_NS, |_, _| panic!("retried too soon"))
                .unwrap();
            assert_eq!(
                repairs.turn(1, || 1 + RETRY_NS, |_, _| Err(Error::Failed)),
                Err(Error::Failed)
            );
            assert!(repairs.worker.is_none());
        }
    }
}
