//! A synthetic frame pace (graphics Stage 1.5.4). No display Sumi drives
//! today reports its refresh: VirtIO 2D, Bochs and VGA under QEMU all give
//! `refresh=unknown`. While changes keep coming, desktop frames follow a
//! 60 Hz grid: each waits for the next point of it, so a continuous stream
//! is painted about sixty times a second. The grid continues from its last
//! point, not from the moment a frame was painted, because the kernel wakes
//! a timed wait only on its 250 Hz tick; restarting from each paint would
//! round every interval up, to about 50 frames a second. A change found
//! after the next point has passed is painted at once, so a single key
//! press or click gains no latency; a pause of more than an interval past
//! that point starts a new grid. Cursor-plane moves are not frames and
//! never wait.

/// One interval of a 60 Hz display.
pub const INTERVAL_NS: u64 = 16_666_667;

#[derive(Clone, Copy, Debug, Default)]
pub struct Pace {
    /// The grid's next point; none before the first frame.
    next: Option<u64>,
}

impl Pace {
    /// True when a frame may be painted at `now`.
    pub fn ready(&self, now: u64) -> bool {
        self.next.is_none_or(|next| now >= next)
    }

    /// Records a frame painted at `now`.
    pub fn painted(&mut self, now: u64) {
        // A frame painted within one interval of its point keeps the grid.
        // One painted later, after a pause, starts a new grid; so does one
        // painted before its point (an unpaced exercise), so the next point
        // is never more than one interval ahead.
        self.next = Some(match self.next {
            Some(next) if now >= next && now - next < INTERVAL_NS => {
                next.saturating_add(INTERVAL_NS)
            }
            _ => now.saturating_add(INTERVAL_NS),
        });
    }

    /// When to wake for a frame the pace `held` back; never otherwise. The
    /// point may already have passed when the wait is armed (the wait then
    /// returns at once and the frame is painted), so a held frame is never
    /// left without a wakeup.
    pub fn deadline(&self, held: bool) -> u64 {
        match self.next {
            Some(next) if held => next,
            _ => u64::MAX,
        }
    }

    /// When to wake for the next step of something that moves by itself. A point
    /// that has passed found no free slot. A little time then lets the loop rest
    /// until the release.
    pub fn step(&self, moves: bool, now: impl Fn() -> u64) -> u64 {
        if !moves {
            return u64::MAX;
        }
        self.deadline(true).max(now().saturating_add(REST_NS))
    }
}
const REST_NS: u64 = 2_000_000;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_after_a_pause_is_painted_at_once() {
        let mut p = Pace::default();
        assert!(p.ready(0));
        p.painted(1_000);
        assert!(p.ready(1_000 + INTERVAL_NS));
        assert!(p.ready(5_000_000_000));
    }

    #[test]
    fn a_frame_within_one_interval_waits_for_the_rest_of_it() {
        let mut p = Pace::default();
        p.painted(1_000);
        assert!(!p.ready(1_001));
        assert!(!p.ready(1_000 + INTERVAL_NS - 1));
        assert_eq!(p.deadline(true), 1_000 + INTERVAL_NS);
    }

    #[test]
    fn a_late_wakeup_does_not_slow_the_grid() {
        let mut p = Pace::default();
        p.painted(1_000_000_000);
        let first = 1_000_000_000 + INTERVAL_NS;
        // Woken 3 ms late, on the kernel's tick: the next point stays on
        // the grid, so 60 frames still take one second.
        p.painted(first + 3_000_000);
        assert_eq!(p.deadline(true), first + INTERVAL_NS);
        let mut t = first + INTERVAL_NS;
        for _ in 0..58 {
            assert!(p.ready(t + 3_999_999));
            p.painted(t + 3_999_999);
            t += INTERVAL_NS;
        }
        assert_eq!(p.deadline(true), 1_000_000_000 + 60 * INTERVAL_NS);
    }

    #[test]
    fn a_frame_after_a_pause_starts_a_new_grid() {
        let mut p = Pace::default();
        p.painted(1_000);
        let late = 1_000 + 2 * INTERVAL_NS;
        assert!(p.ready(late));
        p.painted(late);
        assert_eq!(p.deadline(true), late + INTERVAL_NS);
    }

    #[test]
    fn unpaced_frames_never_push_the_grid_past_one_interval() {
        // An exercise that measures capacity paints far faster than the
        // grid. Paced frames afterwards must not wait for the points those
        // frames would have used.
        let mut p = Pace::default();
        let mut now = 1_000_000_000;
        for _ in 0..1000 {
            p.painted(now);
            now += 750_000;
        }
        assert!(p.deadline(true) <= now - 750_000 + INTERVAL_NS);
        assert!(p.ready(now + INTERVAL_NS));
    }

    #[test]
    fn nothing_held_needs_no_wakeup() {
        let mut p = Pace::default();
        assert_eq!(p.deadline(false), u64::MAX);
        p.painted(1_000);
        assert_eq!(p.deadline(false), u64::MAX);
    }

    #[test]
    fn a_held_frame_keeps_its_wakeup_once_its_point_has_passed() {
        let mut p = Pace::default();
        p.painted(1_000);
        let point = 1_000 + INTERVAL_NS;
        // Held one nanosecond before its point; the wait is armed after it.
        assert!(!p.ready(point - 1));
        assert_eq!(p.deadline(true), point);
        assert!(p.ready(point));
    }

    #[test]
    fn what_moves_has_a_step_at_each_point_and_never_spins() {
        let mut p = Pace::default();
        assert_eq!(p.step(false, || panic!()), u64::MAX);
        p.painted(1_000);
        assert_eq!(p.step(false, || panic!()), u64::MAX);
        let point = 1_000 + INTERVAL_NS;
        assert_eq!(p.step(true, || 2_000), point);
        // No slot was free at the point.
        for late in [point - 1, point, point + 50 * INTERVAL_NS] {
            assert_eq!(p.step(true, || late), late + REST_NS);
        }
        assert_eq!(p.step(true, || u64::MAX - 1), u64::MAX);
    }

    #[test]
    fn a_clock_near_its_end_does_not_wrap() {
        let mut p = Pace::default();
        p.painted(u64::MAX - 1);
        assert!(!p.ready(u64::MAX - 1));
        assert_eq!(p.deadline(true), u64::MAX);
    }
}
