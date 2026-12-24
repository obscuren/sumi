//! A client whose picture was refused waits for windowd to say when it can
//! draw again. This remembers that windowd owes it a `Redraw`. If one gets
//! lost, the window stays as it is, or never appears.

/// What decides whether a `Redraw` can go now. It is of no use while the
/// picture that follows would be refused again.
#[derive(Clone, Copy)]
pub struct View {
    pub seat: bool,
    pub mapped: bool,
    pub covered: bool,
    /// A picture of the client is on its way to the screen.
    pub pending: bool,
    /// The client reads its messages.
    pub room: bool,
}
#[derive(Default)]
pub struct Owed {
    asked: bool,
    sent: bool,
    pages: Option<u64>,
}
impl Owed {
    /// The reason for a refusal is gone: the seat is back, the window is no
    /// longer covered, or it has its role again.
    pub fn again(&mut self) {
        self.asked = true;
        self.sent = false;
    }
    /// The client asks itself. One `Redraw` for each picture is enough.
    pub fn requested(&mut self) {
        self.asked = !self.sent;
    }
    /// windowd had no `pages` for its copy of the picture.
    pub fn short(&mut self, pages: u64) {
        self.pages = Some(pages);
    }
    /// A picture came, or none is wanted.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// Whether to send a `Redraw` now. True once for each debt.
    pub fn take(&mut self, v: View, available: impl FnOnce(u64) -> bool) -> bool {
        let owed = self.asked || self.pages.is_some_and(available);
        // Only a window on screen can have something over it.
        let covered = v.mapped && v.covered;
        if !(owed && v.seat && !covered && !v.pending && v.room) {
            return false;
        }
        *self = Self {
            sent: true,
            ..Self::default()
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FREE: View = View {
        seat: true,
        mapped: true,
        covered: false,
        pending: false,
        room: true,
    };
    const NEW: View = View {
        mapped: false,
        ..FREE
    };
    fn none(_: u64) -> bool {
        false
    }

    #[test]
    fn a_window_hears_of_the_seat_whether_it_was_on_screen_or_not() {
        for v in [FREE, NEW] {
            let mut o = Owed::default();
            assert!(!o.take(v, none));
            o.again();
            assert!(o.take(v, none));
            // Once. A client that is refused again must not turn in circles.
            assert!(!o.take(v, none));
        }
    }
    #[test]
    fn a_redraw_waits_until_a_picture_would_be_taken() {
        for v in [FREE, NEW] {
            let mut o = Owed::default();
            o.again();
            for not_yet in [
                View { seat: false, ..v },
                View { pending: true, ..v },
                View { room: false, ..v },
            ] {
                assert!(!o.take(not_yet, none));
            }
            assert!(o.take(v, none));
        }
        let mut o = Owed::default();
        o.again();
        assert!(!o.take(
            View {
                covered: true,
                ..FREE
            },
            none
        ));
        assert!(o.take(FREE, none));
        // A window that is not on screen has nothing over it.
        o.again();
        assert!(o.take(
            View {
                covered: true,
                ..NEW
            },
            none
        ));
    }
    #[test]
    fn a_first_picture_that_was_dropped_is_asked_for_again() {
        let mut o = Owed::default();
        // Accepted. The seat goes before the picture is on screen, the client
        // hears `Discarded`, draws, and is refused.
        o.clear();
        let away = View { seat: false, ..NEW };
        assert!(!o.take(away, none));
        o.again();
        assert!(o.take(NEW, none));
        // The next one is accepted and nothing is owed any more.
        o.clear();
        assert!(!o.take(NEW, none));
    }
    #[test]
    fn a_refused_copy_waits_for_its_pages() {
        for v in [FREE, NEW] {
            let mut o = Owed::default();
            o.short(7);
            assert!(!o.take(v, |p| p < 7));
            assert!(!o.take(View { seat: false, ..v }, |p| p <= 7));
            assert!(o.take(v, |p| p <= 7));
            assert!(!o.take(v, |_| true));
        }
    }
    #[test]
    fn a_new_reason_counts_although_one_was_sent() {
        let mut o = Owed::default();
        o.again();
        assert!(o.take(FREE, none));
        // The client did not draw, and the seat went and came back. That it
        // asks as well must not take the debt away.
        o.again();
        o.requested();
        assert!(o.take(FREE, none));
    }
    #[test]
    fn nothing_is_owed_after_a_picture() {
        for v in [FREE, NEW] {
            let mut o = Owed::default();
            o.again();
            o.clear();
            assert!(!o.take(v, none));
            o.short(7);
            o.clear();
            assert!(!o.take(v, |_| true));
        }
    }
    #[test]
    fn a_client_that_asks_gets_one_redraw_for_each_picture() {
        let mut o = Owed::default();
        o.requested();
        assert!(o.take(FREE, none));
        o.requested();
        assert!(!o.take(FREE, none));
        o.clear();
        o.requested();
        assert!(o.take(FREE, none));
    }
}
