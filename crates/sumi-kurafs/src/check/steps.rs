//! Drive the same traversal to completion or one bounded turn at a time.
//! Disk operations are synchronous. The walk yields only at explicit
//! checkpoints, so neither driver needs an executor or an external wakeup.

use super::{CheckReport, Error};
use alloc::boxed::Box;
use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};

/// End the current poll. The next poll resumes immediately after this point.
pub(crate) async fn checkpoint() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}

/// Run a cooperative walk synchronously. Use only with futures that yield
/// at checkpoints and never wait for external events.
pub(crate) fn finish<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
            return result;
        }
    }
}

type CheckFuture<'a> = Pin<Box<dyn Future<Output = Result<CheckReport, Error>> + 'a>>;

/// A suspended diagnostic walk. Dropping it cancels the walk and releases
/// its borrowed view. Only a completed walk can produce a report.
#[must_use = "call step to advance the check"]
pub struct CheckSteps<'a> {
    future: Option<CheckFuture<'a>>,
}

impl<'a> CheckSteps<'a> {
    /// Maximum number of polls per call to [`Self::step`].
    pub const MAX_BUDGET: usize = 64;

    pub(super) fn new(future: impl Future<Output = Result<CheckReport, Error>> + 'a) -> Self {
        Self {
            future: Some(Box::pin(future)),
        }
    }

    /// Run up to `budget` polls, each ending at the next checkpoint or the
    /// end of the walk. `Ok(None)` means the walk still has work to do.
    /// Completion and traversal errors consume the walk. An invalid budget
    /// leaves it untouched. Calling again after completion or failure, or
    /// supplying a budget outside `1..=MAX_BUDGET`, returns [`Error::Invalid`].
    pub fn step(&mut self, budget: usize) -> Result<Option<CheckReport>, Error> {
        if !(1..=Self::MAX_BUDGET).contains(&budget) {
            return Err(Error::Invalid);
        }
        let future = self.future.as_mut().ok_or(Error::Invalid)?;
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
                self.future = None;
                return result.map(Some);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn budgets_count_each_checkpoint_and_never_publish_partial_work() {
        let polls = Cell::new(0);
        let mut check = CheckSteps::new(async {
            for _ in 0..=CheckSteps::MAX_BUDGET {
                polls.set(polls.get() + 1);
                checkpoint().await;
            }
            Ok(CheckReport {
                blocks_verified: polls.get() as u64,
                ..CheckReport::default()
            })
        });
        for invalid in [0, CheckSteps::MAX_BUDGET + 1, usize::MAX] {
            assert_eq!(check.step(invalid), Err(Error::Invalid));
        }
        assert_eq!(polls.get(), 0);
        assert_eq!(check.step(1), Ok(None));
        assert_eq!(polls.get(), 1);
        assert_eq!(check.step(0), Err(Error::Invalid));
        assert_eq!(check.step(CheckSteps::MAX_BUDGET), Ok(None));
        assert_eq!(polls.get(), CheckSteps::MAX_BUDGET + 1);
        let report = check.step(1).unwrap().unwrap();
        assert_eq!(report.blocks_verified, polls.get() as u64);
        assert_eq!(check.step(1), Err(Error::Invalid));
    }

    #[test]
    fn failure_is_terminal_for_both_drivers() {
        let fail = || async {
            checkpoint().await;
            Err::<CheckReport, _>(Error::Disk(crate::DiskError::Gone))
        };
        let mut check = CheckSteps::new(fail());
        assert_eq!(check.step(1), Ok(None));
        assert_eq!(check.step(2), Err(Error::Disk(crate::DiskError::Gone)));
        assert_eq!(check.step(1), Err(Error::Invalid));
        assert_eq!(finish(fail()), Err(Error::Disk(crate::DiskError::Gone)));
    }

    #[test]
    fn cancellation_drops_suspended_state_without_finishing() {
        struct Guard<'a>(&'a Cell<bool>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let dropped = Cell::new(false);
        let finished = Cell::new(false);
        let mut check = CheckSteps::new(async {
            let _guard = Guard(&dropped);
            checkpoint().await;
            finished.set(true);
            Ok(CheckReport::default())
        });
        assert_eq!(check.step(1), Ok(None));
        assert!(!dropped.get());
        drop(check);
        assert!(dropped.get());
        assert!(!finished.get());
    }
}
