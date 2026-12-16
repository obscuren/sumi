//! Per-surface delivery timing. The outbox holds at most twelve messages.
//! Track positions, never the text or the events that produced it.
#[derive(Default)]
pub(crate) struct EditTiming {
    queued: u16,
    first: Option<u64>,
    accepted: Option<(u64, u64)>,
}

impl EditTiming {
    /// Called after enqueueing the message containing committed edits.
    pub fn queued(&mut self, depth: usize) {
        if (1..=16).contains(&depth) {
            self.queued |= 1 << (depth - 1);
        } else {
            self.reset();
        }
    }

    /// Every successful FIFO write advances the marker, including replies.
    pub fn sent(&mut self, now: impl FnOnce() -> u64) {
        if self.queued & 1 != 0 {
            self.first.get_or_insert_with(now);
        }
        self.queued >>= 1;
    }

    pub fn accepted(&mut self, commit: u64) {
        self.accepted = self.first.take().map(|start| (commit, start));
    }

    pub fn shown(&mut self, commit: u64, now: u64) -> Option<u64> {
        let (expected, start) = self.accepted.take()?;
        if expected != commit {
            return None;
        }
        now.checked_sub(start).map(|ns| ns / 1000)
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sent_edits_count_and_preexisting_frames_are_excluded() {
        let mut t = EditTiming::default();
        t.queued(2);
        t.queued(3);
        t.sent(|| panic!("the first message was a reply"));
        t.accepted(1);
        t.sent(|| 10_000);
        t.sent(|| 11_000);
        assert_eq!(t.shown(1, 12_000), None);
        t.accepted(2);
        t.queued(1);
        t.sent(|| 13_000);
        assert_eq!(t.shown(2, 15_999), Some(5));
        assert_eq!(t.shown(2, 15_999), None);
        t.accepted(3);
        assert_eq!(t.shown(3, 18_999), Some(5));
    }

    #[test]
    fn reset_retires_markers_deliveries_and_accepted_samples() {
        let mut t = EditTiming::default();
        for stage in 0..3 {
            t.queued(1);
            if stage == 0 {
                t.reset();
            }
            t.sent(|| 1000);
            if stage == 1 {
                t.reset();
            }
            t.accepted(7);
            if stage == 2 {
                t.reset();
            }
            assert_eq!(t.shown(7, 3000), None);
        }
        for (commit, time) in [(6, 3000), (7, 999)] {
            t.queued(1);
            t.sent(|| 1000);
            t.accepted(7);
            assert_eq!(t.shown(commit, time), None);
        }
    }
}
