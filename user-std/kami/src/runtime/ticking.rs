//! The clock of an app: the loop wakes up for it. There is no thread and no timer in the kernel for
//! this, only an earlier end of the wait that the loop does anyway.
use std::time::Duration;

/// See [`App::on_tick`](super::App::on_tick).
pub(super) type Tick = Box<dyn FnMut() -> Option<Duration>>;

/// An app that wants the next one at once would keep the loop from ever waiting.
#[cfg(any(test, target_os = "sumi"))]
const SHORTEST: Duration = Duration::from_millis(10);

/// Calls it, and says when the loop has to come round again at the latest. `now` is in nanoseconds,
/// and `u64::MAX` is never.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn turn(tick: &mut Option<Tick>, now: u64) -> u64 {
    let Some(wait) = tick.as_mut().and_then(|tick| tick()) else {
        return u64::MAX;
    };
    let wait = u64::try_from(wait.max(SHORTEST).as_nanos()).unwrap_or(u64::MAX);
    now.saturating_add(wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn the_loop_waits_as_long_as_the_app_says() {
        assert_eq!(turn(&mut None, 7), u64::MAX);
        for (says, until) in [
            (None, u64::MAX),
            (Some(Duration::from_secs(1)), 1_000_000_007),
            // Never at once.
            (Some(Duration::ZERO), 10_000_007),
            (Some(Duration::MAX), u64::MAX),
        ] {
            let calls = Rc::new(Cell::new(0));
            let count = calls.clone();
            let mut tick: Option<Tick> = Some(Box::new(move || {
                count.set(count.get() + 1);
                says
            }));
            assert_eq!(turn(&mut tick, 7), until);
            assert_eq!(calls.get(), 1);
        }
    }
}
