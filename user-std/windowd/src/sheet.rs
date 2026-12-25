//! What the owner of the sheet hears of it. The sheet itself is in
//! `spaces/sheet.rs`.

/// Two messages to one client are at least this far apart.
const PACE_NS: u64 = 16_000_000;

/// `SheetAt`, owed to the owner. Only the newest place counts, so however often
/// the sheet moves, no more than one message waits.
#[derive(Default)]
pub struct Told {
    last: Option<(u32, u32)>,
    due: Option<(u32, u32)>,
    next: u64,
}
impl Told {
    /// The owner asked for a place. It hears where the sheet is then, also if
    /// nothing changed. Requests within `PACE_NS` get one answer between them.
    pub fn asked(&mut self) {
        self.last = None;
    }
    /// Where the sheet is now: position and height.
    pub fn see(&mut self, at: Option<(u32, u32)>) {
        self.due = at.filter(|_| at != self.last);
    }
    /// The place to tell now. `ready`: the client can have a message. It is only
    /// asked if there is one.
    pub fn take(&mut self, now: u64, ready: impl FnOnce() -> bool) -> Option<(u32, u32)> {
        if self.due.is_none() || now < self.next || !ready() {
            return None;
        }
        self.last = Some(self.due.take()?);
        self.next = now.saturating_add(PACE_NS);
        self.last
    }
    /// When there is something to tell.
    pub fn deadline(&self) -> Option<u64> {
        self.due.map(|_| self.next)
    }
}

/// A picture of a closed sheet is never on the screen, so no frame ends it.
/// It is over a moment after it was taken: at once would let a program that
/// draws again after each picture run without a pause.
#[derive(Default)]
pub struct Unseen(Option<u64>);
impl Unseen {
    /// Whether the picture is over. `waits`: there is one that no frame ends.
    pub fn over(&mut self, waits: bool, now: u64) -> bool {
        if !waits {
            self.0 = None;
            return false;
        }
        let at = *self.0.get_or_insert(now.saturating_add(PACE_NS));
        if now < at {
            return false;
        }
        self.0 = None;
        true
    }
    pub fn deadline(&self) -> Option<u64> {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::window::desktop::sheet::{CLOSED, CONVERSATION, RUNNER};

    #[test]
    fn a_hundred_moves_leave_one_message() {
        let mut told = Told::default();
        told.see(Some((RUNNER, 60)));
        assert_eq!(told.deadline(), Some(0));
        assert_eq!(told.take(1000, || true), Some((RUNNER, 60)));
        assert_eq!((told.deadline(), told.take(1000, || true)), (None, None));
        // A reader that hangs: nothing is sent, and only the newest waits.
        for height in 1..=100 {
            told.see(Some((CONVERSATION, 200 + height)));
            assert_eq!(
                told.take(1000 + PACE_NS + u64::from(height), || false),
                None
            );
        }
        assert_eq!(told.deadline(), Some(1000 + PACE_NS));
        // It reads again.
        let now = 1000 + 9 * PACE_NS;
        assert_eq!(told.take(now, || true), Some((CONVERSATION, 300)));
        assert_eq!(told.take(now, || true), None);
        // One that reads hears of a hundred moves in 100 ms six times.
        let mut heard = Vec::new();
        for ms in 1..=100 {
            told.see(Some((CONVERSATION, 300 + ms)));
            heard.extend(told.take(now + u64::from(ms) * 1_000_000, || true));
        }
        assert_eq!(heard.len(), 6);
        // And of the last one a moment later.
        let at = told.deadline().unwrap();
        assert_eq!(told.take(at - 1, || true), None);
        assert_eq!(told.take(at, || true), Some((CONVERSATION, 400)));
        assert_eq!(told.deadline(), None);
    }
    #[test]
    fn a_request_is_answered_even_if_nothing_changed() {
        let mut told = Told::default();
        told.see(Some((CLOSED, 0)));
        assert!(told.take(0, || true).is_some());
        told.see(Some((CLOSED, 0)));
        assert_eq!(told.take(PACE_NS, || true), None);
        told.asked();
        told.see(Some((CLOSED, 0)));
        assert_eq!(told.take(PACE_NS, || true), Some((CLOSED, 0)));
        // There and back before it was told is no news.
        told.see(Some((RUNNER, 60)));
        told.see(Some((CLOSED, 0)));
        assert_eq!(
            (told.deadline(), told.take(9 * PACE_NS, || true)),
            (None, None)
        );
        // Nobody counts a message that there is not.
        assert_eq!(told.take(9 * PACE_NS, || panic!()), None);
        // Before its first picture there is nothing to tell.
        told.asked();
        told.see(None);
        assert_eq!(told.take(9 * PACE_NS, || true), None);
        told.see(Some((RUNNER, 60)));
        assert_eq!(told.take(9 * PACE_NS, || true), Some((RUNNER, 60)));
    }
}
