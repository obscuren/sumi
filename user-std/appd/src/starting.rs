//! How long a program has to say that it is ready. The limit is
//! [`STARTUP`], and it counts only while the desktop is on the screen: `windowd`
//! refuses a picture at any other time, and some programs are ready only once they were seen.
//!
//! A text console in front tells `appd` nothing, so `appd` asks `windowd` when the
//! limit is over by the clock.
use crate::STARTUP;
use sumi_abi::Error;
use sumi_proto::{Status, from_error, window::starting::Shown};

/// Whether `windowd` answers. While `appd` waits for it, it does nothing else. So
/// after one wait in vain it leaves `windowd` alone for [`STARTUP`].
#[derive(Default)]
pub struct Patience {
    until: u64,
}
impl Patience {
    /// None: there was no answer in time, or `windowd` is left alone.
    pub fn ask<T>(
        &mut self,
        now: u64,
        question: impl FnOnce() -> Result<T, Status>,
    ) -> Option<Result<T, Status>> {
        const SLOW: [Status; 2] = [from_error(Error::TimedOut), from_error(Error::ShouldWait)];
        if now < self.until {
            return None;
        }
        let answer = question();
        if answer.as_ref().is_err_and(|why| SLOW.contains(why)) {
            self.until = now.saturating_add(STARTUP);
            return None;
        }
        Some(answer)
    }
}

/// Until when a program that is not ready by `now` may go on. None: it had its
/// time. `shown` is what `windowd` says of it, if it says anything.
pub fn longer(now: u64, shown: Option<Result<Shown, Status>>) -> Option<u64> {
    let rest = match shown {
        Some(Ok(s)) if s.time_ns >= STARTUP => return None,
        Some(Ok(s)) if s.now => STARTUP - s.time_ns,
        // Nobody says when the desktop comes back. So this looks again now and then,
        // and seldom, as it can be away for hours.
        Some(Ok(_)) | None => STARTUP,
        // It has no window's place, or `windowd` has taken it back.
        Some(Err(_)) => return None,
    };
    Some(now.saturating_add(rest))
}
#[cfg(test)]
mod tests;
