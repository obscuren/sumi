//! Per-pool scrub timing. All samples are nanoseconds. Only the durable
//! scrub result supplies a success time. Never use a Kura commit timestamp
//! to infer elapsed wall time or persist a monotonic timer.

const SECOND: u64 = 1_000_000_000;
const FIRST: u64 = 946_684_800 * SECOND; // 2000-01-01 UTC, as for snapshot scheduling
const WEEK: u64 = 7 * 24 * 60 * 60 * SECOND;
const RETRY: u64 = 60 * 60 * SECOND;
const GRACE: u64 = 60 * SECOND;
const STEP: u64 = 10_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    /// No evidence of a previous attempt.
    New,
    Active,
    Paused,
    /// A complete pass with no unresolved findings.
    Clean,
    /// Failed, cancelled or completed with unresolved findings.
    Retry,
}

#[derive(Clone, Copy)]
struct Window {
    idle: u64,
    busy: u64,
}

impl Window {
    fn after(mono: u64, age: u64) -> Self {
        Self {
            idle: mono.saturating_add(WEEK.saturating_sub(age)),
            busy: mono.saturating_add((2 * WEEK).saturating_sub(age)),
        }
    }
}

pub(crate) struct Schedule {
    state: State,
    success: Option<u64>,
    high: u64,
    mounted: u64,
    // These deadlines are monotonic. A wall clock jump can make a scrub
    // due sooner but cannot shorten an in-session retry delay.
    window: Option<Window>,
    ready: u64,
}

fn valid(wall: Option<u64>) -> Option<u64> {
    wall.filter(|&t| (FIRST..u64::MAX).contains(&t))
}

impl Schedule {
    /// Restore persisted state at mount. An attempt is dated at its end.
    /// If that time is unknown or in the future, wait the full retry
    /// interval. Paused and active passes remain distinct on restart.
    pub(crate) fn new(
        state: State,
        success: Option<u64>,
        attempt: Option<u64>,
        mono: u64,
        wall: Option<u64>,
    ) -> Self {
        let success = valid(success);
        // A retry older than the last success cannot date the latest failure.
        let attempt = valid(attempt).filter(|&t| success.is_none_or(|s| t >= s));
        let mut s = Self {
            state,
            success,
            high: success.max(attempt).unwrap_or(0),
            mounted: mono,
            window: None,
            ready: mono,
        };
        s.window = s.age(wall).map(|age| Window::after(mono, age));
        if state == State::Active {
            // An unsafe check can stop the device before publishing a
            // failure. Pace recovery even without a valid wall clock.
            s.ready = mono.saturating_add(GRACE);
        } else if state == State::Retry {
            let since = s
                .sample(wall)
                .zip(attempt)
                .map_or(0, |(now, end)| now - end);
            s.ready = mono.saturating_add(RETRY.saturating_sub(since));
        }
        s
    }

    /// Use the same validated timestamp for durable evidence and note.
    pub(crate) fn sample(&mut self, wall: Option<u64>) -> Option<u64> {
        let t = valid(wall).filter(|&t| t >= self.high)?;
        self.high = t;
        Some(t)
    }

    pub(crate) fn age(&mut self, wall: Option<u64>) -> Option<u64> {
        Some(self.sample(wall)? - self.success?)
    }

    fn window(&mut self, mono: u64, wall: Option<u64>) -> Window {
        if let Some(age) = self.age(wall) {
            let mut next = Window::after(mono, age);
            // Preserve earlier projections even under a stalled clock.
            if let Some(previous) = &self.window {
                next.idle = next.idle.min(previous.idle);
                next.busy = next.busy.min(previous.busy);
            }
            self.window = Some(next);
        }
        // Until wall time recovers, allow a paced verification. An
        // undated success must not trigger a scrub on every reboot.
        let idle = if self.state == State::Clean {
            self.mounted.saturating_add(RETRY)
        } else {
            self.mounted
        };
        self.window.unwrap_or(Window {
            idle,
            busy: idle.saturating_add(GRACE),
        })
    }

    /// A fault after mount calls for early verification. Preserve the
    /// retry floor, an explicit pause and any pass already in progress.
    pub(super) fn prioritize(&mut self) {
        if !matches!(self.state, State::Paused | State::Active) {
            self.window = Some(Window { idle: 0, busy: 0 });
        }
    }

    /// The port's monotonic wakeup. After draining foreground requests
    /// recheck with the current idle flag. Dispatch at most one bounded
    /// turn if due, then call note on state change or defer on more work.
    pub(crate) fn deadline(&mut self, mono: u64, wall: Option<u64>, idle: bool) -> Option<u64> {
        let window = self.window(mono, wall);
        let mut next = self.ready.max(mono);
        match self.state {
            State::Paused => return None,
            State::Active => {}
            _ => {
                next = next.max(window.idle);
                if !idle && next == mono {
                    // Probe for idle time even if foreground traffic stops
                    // completely. At fourteen days run under load as well.
                    next = mono.saturating_add(SECOND).min(window.busy.max(mono));
                }
            }
        }
        (next != u64::MAX).then_some(next)
    }

    /// Mirror an accepted control or a completed turn. An explicit start
    /// or resume overrides automatic deferral. Coalesce duplicate starts.
    pub(crate) fn note(&mut self, state: State, mono: u64, wall: Option<u64>) {
        let stamp = self.sample(wall);
        if state == State::Active && self.state == State::Active {
            return;
        }
        self.state = state;
        self.ready = mono;
        match state {
            State::Clean => {
                self.success = stamp;
                self.window = Some(Window::after(mono, 0));
            }
            State::Retry => self.ready = mono.saturating_add(RETRY),
            State::New => {
                self.success = None;
                self.mounted = mono;
                self.window = None;
            }
            State::Active | State::Paused => {}
        }
    }

    /// A busy writer consumes the lifetime of a pinned cut. Shorten
    /// the sleep between scan turns while preserving the poll budget.
    pub(super) fn scanning(&mut self, mono: u64, changed: bool) {
        let gap = if changed { 1_000_000 } else { STEP };
        self.ready = self.ready.max(mono.saturating_add(gap));
    }

    /// Pace from the end of I/O. Temporary contention gets a longer wait.
    pub(crate) fn defer(&mut self, mono: u64, blocked: bool) {
        self.ready = self
            .ready
            .max(mono.saturating_add(if blocked { SECOND } else { STEP }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use State::*;

    const T: u64 = 1_800_000_000 * SECOND;
    const BOOT: u64 = 17 * SECOND;

    // A previous success is t=0. The independent monotonic clock starts
    // at BOOT. No timer or hardware is involved.
    fn clean() -> Schedule {
        Schedule::new(Clean, Some(T), Some(T), BOOT, Some(T))
    }

    fn due(s: &mut Schedule, elapsed: u64, idle: bool) -> bool {
        let mono = BOOT + elapsed;
        s.deadline(mono, Some(T + elapsed), idle)
            .is_some_and(|t| t <= mono)
    }

    #[test]
    fn idle_week_then_progress_under_continuous_foreground_load() {
        let mut s = clean();
        assert_eq!(s.deadline(BOOT, Some(T), true), Some(BOOT + WEEK));
        assert!(!due(&mut s, WEEK - 1, true));
        assert!(due(&mut s, WEEK, true));
        let wake = s.deadline(BOOT + WEEK, Some(T + WEEK), false).unwrap();
        assert!(wake > BOOT + WEEK && wake <= BOOT + WEEK + SECOND);
        assert!(due(&mut s, wake - BOOT, true));
        assert!(!due(&mut s, 2 * WEEK - 1, false));
        assert!(due(&mut s, 2 * WEEK, false));
    }

    #[test]
    fn missed_weeks_coalesce_and_completion_paces_even_a_slow_turn() {
        let mut s = Schedule::new(Clean, Some(T), Some(T), BOOT, Some(T + 8 * WEEK));
        let now = Some(T + 8 * WEEK);
        assert_eq!(s.deadline(BOOT, now, false), Some(BOOT));
        s.note(Active, BOOT, now);
        let done = BOOT + 10 * SECOND;
        s.defer(done, false);
        for _ in 0..32 {
            s.note(Active, done, now); // repeated start cannot bypass pacing
            assert_eq!(s.deadline(done, now, false), Some(done + STEP));
        }
        let next = done + STEP;
        assert_eq!(s.deadline(next, now, false), Some(next));
        s.note(Clean, next, now);
        assert_eq!(s.deadline(next, now, true), Some(next + WEEK));
        assert_eq!(s.age(now), Some(0));
    }

    #[test]
    fn initial_verification_needs_neither_a_clock_nor_permanent_idle() {
        for wall in [None, Some(0), Some(FIRST - 1), Some(u64::MAX), Some(T)] {
            let mut s = Schedule::new(New, None, None, BOOT, wall);
            assert_eq!(s.age(wall), None);
            assert_eq!(s.deadline(BOOT, wall, true), Some(BOOT));
            assert!(s.deadline(BOOT, wall, false).unwrap() > BOOT);
            let busy = BOOT + GRACE;
            assert_eq!(s.deadline(busy, wall, false), Some(busy));
            s.note(Clean, busy, wall);
            assert_eq!(s.deadline(busy, wall, true), Some(busy + WEEK));
            assert_eq!(
                s.deadline(busy + 2 * WEEK, wall, false),
                Some(busy + 2 * WEEK)
            );
        }
    }

    #[test]
    fn regression_hides_age_even_above_success_and_keeps_monotonic_deadlines() {
        let mut s = clean();
        assert_eq!(s.age(Some(T + WEEK)), Some(WEEK));
        assert_eq!(s.age(Some(T + WEEK - 1)), None);
        assert_eq!(s.age(None), None);
        assert_eq!(s.age(Some(T)), None);
        let busy = BOOT + 2 * WEEK;
        assert_eq!(s.deadline(busy, Some(T), false), Some(busy));
        assert_eq!(s.age(Some(T + WEEK + 1)), Some(WEEK + 1));
        s.note(Clean, busy, Some(T + 1));
        assert_eq!(s.age(Some(T + WEEK + 2)), None);
        assert_eq!(s.deadline(busy, None, true), Some(busy + WEEK));
    }

    #[test]
    fn manual_start_pause_resume_restart_and_temporary_refusal() {
        let mut s = clean();
        s.note(Active, BOOT, None);
        assert!(due(&mut s, 0, false));
        s.defer(BOOT, true);
        assert!(!due(&mut s, SECOND - 1, true));
        assert!(due(&mut s, SECOND, false));
        s.note(Paused, BOOT + SECOND, None);
        assert_eq!(s.deadline(BOOT + SECOND, None, true), None);
        let now = Some(T + 20 * WEEK);
        let mut s = Schedule::new(Paused, Some(T), Some(T + SECOND), 1, now);
        assert_eq!(s.deadline(1, now, true), None);
        s.note(Active, 2, now);
        assert_eq!(s.deadline(2, now, false), Some(2));
        let mut s = Schedule::new(Active, Some(T), None, 3, None);
        assert_eq!(s.deadline(3, None, false), Some(3 + GRACE));
        assert_eq!(s.deadline(3 + GRACE, None, false), Some(3 + GRACE));
    }

    #[test]
    fn overdue_failure_or_cancellation_preserves_success_and_throttles_even_after_reopen() {
        let at = T + 3 * WEEK;
        let mut s = clean();
        s.note(Active, BOOT, Some(at));
        s.note(Retry, BOOT, Some(at));
        assert_eq!(s.age(Some(at)), Some(3 * WEEK));
        // A leap in wall time never consumes a running backoff.
        assert_eq!(s.deadline(BOOT, Some(at + WEEK), true), Some(BOOT + RETRY));
        let later = Some(at + SECOND);
        let mut s = Schedule::new(Retry, Some(T), Some(at), BOOT, later);
        let retry = BOOT + RETRY - SECOND;
        assert_eq!(s.deadline(BOOT, later, true), Some(retry));
        assert_eq!(s.deadline(retry, later, false), Some(retry));
        let mut bad = Schedule::new(Retry, Some(T), Some(T - 1), BOOT, Some(at));
        assert_eq!(bad.deadline(BOOT, Some(at), true), Some(BOOT + RETRY));
        for wall in [None, Some(0), Some(at - 1)] {
            let mut s = Schedule::new(Retry, Some(T), Some(at), BOOT, wall);
            assert_eq!(s.age(wall), None);
            assert_eq!(s.deadline(BOOT, wall, true), Some(BOOT + RETRY));
            s.note(Active, BOOT, wall); // explicit manual override
            assert_eq!(s.deadline(BOOT, wall, false), Some(BOOT));
        }
    }

    #[test]
    fn undated_success_and_undated_failure_do_not_loop_on_reopen() {
        for state in [Clean, Retry] {
            let mut s = Schedule::new(state, None, None, BOOT, None);
            assert_eq!(s.deadline(BOOT, None, true), Some(BOOT + RETRY));
            assert_eq!(
                s.deadline(BOOT + RETRY + GRACE, None, false),
                Some(BOOT + RETRY + GRACE)
            );
        }
    }

    #[test]
    fn trusted_time_replaces_a_provisional_mount_deadline() {
        let mut s = Schedule::new(Clean, Some(T), Some(T), BOOT, None);
        assert_eq!(s.deadline(BOOT, None, true), Some(BOOT + RETRY));
        assert_eq!(
            s.deadline(BOOT + SECOND, Some(T + SECOND), true),
            Some(BOOT + WEEK)
        );
        let regressed = Some(T - SECOND);
        assert_eq!(s.sample(regressed), None);
        assert_eq!(s.deadline(BOOT + RETRY, regressed, true), Some(BOOT + WEEK));
        assert_eq!(
            s.deadline(BOOT + RETRY, Some(T + 3 * WEEK), false),
            Some(BOOT + RETRY)
        );
    }

    #[test]
    fn cancelling_an_early_manual_scan_cannot_displace_the_next_weekly_scrub() {
        let mut s = clean();
        s.note(Active, BOOT, Some(T));
        s.note(Retry, BOOT + SECOND, Some(T + SECOND));
        assert!(!due(&mut s, RETRY + SECOND, true));
        assert!(due(&mut s, WEEK, true));
        let mut s = Schedule::new(Retry, Some(T), Some(T + SECOND), BOOT, Some(T + 2 * SECOND));
        assert_eq!(
            s.deadline(BOOT, Some(T + 2 * SECOND), true),
            Some(BOOT + WEEK - 2 * SECOND)
        );
    }

    #[test]
    fn overflow_cannot_wrap_a_timer_or_schedule_an_immediate_wake() {
        let mut s = Schedule::new(Clean, Some(T), Some(T), u64::MAX - 17, Some(T));
        assert_eq!(s.deadline(u64::MAX - 17, Some(T), true), None);
        s.note(Active, u64::MAX - 17, Some(T));
        s.defer(u64::MAX - 17, false);
        assert_eq!(s.deadline(u64::MAX, Some(T), false), None);
    }
}
