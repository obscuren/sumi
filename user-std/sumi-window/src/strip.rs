//! What a window says when a copy or a paste came to nothing, on a strip over its content. Nobody
//! would know otherwise: the program is told nothing, or only that it was refused, and for a
//! moment keys do nothing behind a lost paste.
//!
//! This decides what is said, for how long, and which picture has it. Kami and Suzuri lay it out
//! and paint it, each with its own words.

/// How long it stays, from the first picture with it.
pub const TELL_NS: u64 = 2_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nothing {
    Pasted,
    Copied,
}
/// How far the first picture is that shows something new.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// No picture has been sent since. One that is on its way is older.
    Due,
    Sent,
    /// Since this time the person can see it.
    Shown(u64),
}
impl Seen {
    pub fn since(self) -> Option<u64> {
        match self {
            Self::Shown(at) => Some(at),
            _ => None,
        }
    }
    /// A picture was sent.
    pub fn sent(&mut self) {
        if *self == Self::Due {
            *self = Self::Sent
        }
    }
    /// The picture that was sent is on the screen, or it was dropped. Then another one follows.
    pub fn ended(&mut self, shown: bool, now: u64) {
        if *self == Self::Sent {
            *self = if shown { Self::Shown(now) } else { Self::Due }
        }
    }
}
/// `P` is the place of the strip in a picture, for a window in which it can be clicked.
#[derive(Debug)]
pub struct Strip<P = ()> {
    told: Option<(Nothing, Seen)>,
    changed: bool,
    /// Its place in the picture that is on its way, and in the one on the screen.
    sent: Option<P>,
    shown: Option<P>,
}
impl<P> Default for Strip<P> {
    fn default() -> Self {
        Self {
            told: None,
            changed: false,
            sent: None,
            shown: None,
        }
    }
}
impl<P> Strip<P> {
    /// What the next picture has to say.
    pub fn says(&self) -> Option<Nothing> {
        self.told.map(|(what, _)| what)
    }
    /// `held_back`: keys still do nothing behind a lost paste. What is said of that paste stays then,
    /// as it is also the reason for this. Otherwise the last loss counts, and its time begins anew
    /// with a picture of its own.
    pub fn say(&mut self, what: Nothing, held_back: bool) {
        if what == Nothing::Copied && self.says() == Some(Nothing::Pasted) && held_back {
            return;
        }
        self.told = Some((what, Seen::Due));
        self.changed = true
    }
    /// It went through after all, or the next one did.
    pub fn went_through(&mut self, what: Nothing) {
        if self.says() == Some(what) {
            self.take_away()
        }
    }
    /// The person clicked where it is. One that came since then stays, as nobody has seen it.
    pub fn clicked(&mut self, when: u64) {
        let since = self.told.and_then(|(_, seen)| seen.since());
        if since.is_some_and(|since| since <= when) {
            self.take_away()
        }
    }
    fn take_away(&mut self) {
        self.changed |= self.told.take().is_some()
    }
    /// Whether another picture is needed, since the last call.
    pub fn changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }
    /// A picture was sent. `place`: where the strip is in it, if it has one.
    pub fn sent(&mut self, place: Option<P>) {
        if let Some((_, seen)) = &mut self.told {
            seen.sent()
        }
        self.sent = place
    }
    pub fn ended(&mut self, shown: bool, now: u64) {
        if let Some((_, seen)) = &mut self.told {
            seen.ended(shown, now)
        }
        let place = self.sent.take();
        // Nobody knows whether a picture that was dropped was seen. The one before it was.
        if shown || self.shown.is_none() {
            self.shown = place
        }
    }
    /// Where the person sees the strip. That is also so for a moment after it was taken away, until
    /// a picture without it is on the screen.
    pub fn place(&self) -> Option<&P> {
        self.shown.as_ref()
    }
    /// When it goes away, but not before `least`. Call `tick` then, also if nothing else happens.
    pub fn ends(&self, least: u64) -> u64 {
        let since = self.told.and_then(|(_, seen)| seen.since());
        since.map_or(u64::MAX, |at| at.saturating_add(TELL_NS).max(least))
    }
    pub fn tick(&mut self, now: u64, least: u64) {
        if now >= self.ends(least) {
            self.take_away()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Nothing::*, *};

    fn shown(what: Nothing, now: u64) -> Strip<u8> {
        let mut strip = Strip::default();
        strip.say(what, true);
        strip.sent(Some(1));
        strip.ended(true, now);
        assert!(strip.changed() && !strip.changed());
        strip
    }
    #[test]
    fn it_stays_two_seconds_from_the_picture_that_has_it() {
        let mut strip = Strip::<u8>::default();
        assert_eq!((strip.says(), strip.ends(0)), (None, u64::MAX));
        // One that is on its way is older.
        strip.sent(None);
        strip.say(Pasted, false);
        assert!(strip.changed());
        strip.ended(true, 5);
        assert_eq!(strip.ends(0), u64::MAX);
        // One that is dropped counts for nothing.
        for (shown, ends) in [(false, u64::MAX), (true, 2_000_000_007)] {
            strip.sent(Some(1));
            assert_eq!(strip.ends(0), u64::MAX);
            strip.ended(shown, 7);
            assert_eq!(strip.ends(0), ends)
        }
        // The next ones do not begin it anew.
        strip.sent(Some(1));
        strip.ended(true, 90);
        strip.tick(2_000_000_006, 0);
        assert_eq!((strip.says(), strip.changed()), (Some(Pasted), false));
        // Something else can keep it longer, but not make it shorter.
        assert_eq!(strip.ends(3_000_000_000), 3_000_000_000);
        strip.tick(2_000_000_007, 3_000_000_000);
        assert_eq!(strip.says(), Some(Pasted));
        strip.tick(2_000_000_007, 9);
        assert_eq!((strip.says(), strip.changed()), (None, true));
        strip.tick(u64::MAX - 1, 0);
        assert!(!strip.changed(), "it is away already")
    }
    #[test]
    fn the_last_loss_counts_unless_the_keys_wait_for_the_paste() {
        for (first, then, held_back, says) in [
            (Pasted, Copied, true, Pasted),
            (Pasted, Copied, false, Copied),
            (Copied, Pasted, true, Pasted),
            (Copied, Copied, true, Copied),
            (Pasted, Pasted, true, Pasted),
        ] {
            let mut strip = shown(first, 7);
            strip.say(then, held_back);
            assert_eq!(strip.says(), Some(says));
            // It has a picture and two seconds of its own, also with the same words.
            let anew = (first, then, held_back) != (Pasted, Copied, true);
            assert_eq!(strip.changed(), anew, "{first:?} {then:?} {held_back}");
            assert_eq!(strip.ends(0) == u64::MAX, anew)
        }
    }
    #[test]
    fn only_what_is_said_can_go_through() {
        let mut strip = shown(Pasted, 7);
        strip.went_through(Copied);
        assert_eq!((strip.says(), strip.changed()), (Some(Pasted), false));
        strip.went_through(Pasted);
        assert_eq!((strip.says(), strip.changed()), (None, true));
        strip.went_through(Pasted);
        assert!(!strip.changed())
    }
    #[test]
    fn a_click_takes_away_only_what_was_there() {
        let mut strip = shown(Pasted, 7);
        strip.clicked(6);
        assert_eq!((strip.says(), strip.changed()), (Some(Pasted), false));
        strip.clicked(7);
        assert_eq!((strip.says(), strip.changed()), (None, true));
        // The one before was there, and the new one is not yet.
        let mut strip = shown(Pasted, 7);
        strip.say(Pasted, true);
        strip.sent(Some(1));
        strip.clicked(8);
        assert_eq!(strip.says(), Some(Pasted));
        strip.ended(true, 9);
        strip.clicked(8);
        assert_eq!(strip.says(), Some(Pasted));
        strip.clicked(9);
        assert_eq!(strip.says(), None)
    }
    /// A click is for what the person sees.
    #[test]
    fn its_place_is_that_of_the_picture_on_the_screen() {
        let mut strip = shown(Pasted, 7);
        assert_eq!(strip.place(), Some(&1));
        // It is still there when it was taken away, and at its old place when it moves.
        strip.take_away();
        assert_eq!(strip.place(), Some(&1));
        strip.say(Copied, false);
        strip.sent(Some(2));
        assert_eq!(strip.place(), Some(&1));
        strip.ended(false, 8);
        assert_eq!(strip.place(), Some(&1));
        strip.sent(Some(3));
        strip.ended(true, 9);
        assert_eq!(strip.place(), Some(&3));
        strip.take_away();
        strip.sent(None);
        assert_eq!(strip.place(), Some(&3));
        strip.ended(true, 10);
        assert_eq!(strip.place(), None);
        // The person can have seen a picture that was dropped.
        strip.say(Copied, false);
        strip.sent(Some(4));
        assert_eq!(strip.place(), None);
        strip.ended(false, 11);
        assert_eq!(strip.place(), Some(&4))
    }
}
