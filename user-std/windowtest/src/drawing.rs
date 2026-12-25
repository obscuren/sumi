//! Whether a program owes its window a picture.

pub type Size = (u32, u32);

/// What `windowd` asked for, and what it has got.
#[derive(Default)]
pub struct Drawing {
    pub size: Size,
    pub serial: u64,
    sent: Option<(Size, u64)>,
    shown: (Size, u64),
}
impl Drawing {
    pub fn configured(&mut self, size: Size, serial: u64) {
        (self.size, self.serial) = (size, serial);
    }
    /// Each `Configure` asks for a picture, also one with the size of the last.
    pub fn due(&self) -> bool {
        self.serial != 0 && self.sent.is_none() && self.shown.1 != self.serial
    }
    pub fn sent(&mut self) {
        self.sent = Some((self.size, self.serial));
    }
    /// False: there was no such picture.
    pub fn shown(&mut self) -> bool {
        let sent = self.sent.take();
        self.shown = sent.unwrap_or(self.shown);
        sent.is_some()
    }
    pub fn discarded(&mut self) {
        self.sent = None;
    }
    /// The program wants to draw once more, although nobody asked.
    pub fn again(&mut self) {
        self.shown.1 = 0;
    }
    /// The picture for the last `Configure` has been on the screen, and this is
    /// its size.
    pub fn settled(&self) -> Option<Size> {
        (self.serial != 0 && self.shown == (self.size, self.serial)).then_some(self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LOW: Size = (1280, 60);

    #[test]
    fn each_configure_wants_a_picture_also_at_the_same_size() {
        let mut d = Drawing::default();
        assert!(!d.due() && d.settled().is_none() && !d.shown());
        // The sheet opens at the height that it had when it was closed.
        for serial in 1..4 {
            d.configured(LOW, serial);
            assert!(d.due() && d.settled().is_none(), "{serial}");
            d.sent();
            assert!(!d.due() && d.settled().is_none());
            assert!(d.shown());
            assert!(!d.due() && d.settled() == Some(LOW));
        }
        // One more by itself counts only when it is on the screen.
        d.again();
        assert!(d.due() && d.settled().is_none());
        d.sent();
        assert!(d.settled().is_none() && d.shown() && d.settled() == Some(LOW));
        // One was on its way when the next was asked for.
        d.configured(LOW, 4);
        d.sent();
        d.configured(LOW, 5);
        assert!(d.shown() && d.due() && d.settled().is_none());
        // And one that `windowd` did not take.
        d.sent();
        d.discarded();
        assert!(d.due());
    }
}
