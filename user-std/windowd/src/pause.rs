//! Keys that were typed can be lost: a window takes too long, nobody has seen
//! it yet, no window has the keys, or a program does not read. What follows can
//! then be the end of a line whose beginning or middle is missing, and Return
//! would run it. So after such a loss no press of a key goes to a window until
//! the person has paused. Then the line can be looked at first. `dispd` does
//! the same for what `windowd` loses. The same holds when a line goes on in another
//! window than it began in (owner.rs), although nothing is lost then. That pause ends at
//! once if the person chooses what the next keys are for.
//!
//! It also holds from a key or a click that starts a program until that shows. The person
//! types for the new window, but which one it is windowd does not know. So nobody gets that.
use std::collections::BTreeMap;
use sumi_proto::{input::KEY, screen::ScreenInput};

/// How long no key may be pressed before the next one counts.
const PAUSE_NS: u64 = 500_000_000;
/// How long a key is down before it is taken for one that hangs, whether it repeats
/// or not. A modifier is never taken for that: with it down a letter would mean
/// something else.
const HANGS_NS: u64 = 10_000_000_000;

/// The first key that is a modifier: Shift, Super and the like. They are not part of
/// a line, as each key says which of them were down with it.
const MODIFIERS: u16 = 0xe0;

/// Whether a line has a hole if this reaches no window. A repeat is enough: after a
/// held Backspace that is cut short, Return runs a line that is half erased.
pub fn types(kind: u16, code: u16, value: i32) -> bool {
    kind == KEY && code < MODIFIERS && value != 0
}

#[derive(Default)]
pub(super) struct Pause {
    waits: bool,
    /// A key was lost since it began. Then a choice of the person does not end it.
    hole: bool,
    /// When the person has started a program whose window does not show yet. If a key was
    /// lost since, `waits` holds on after that. True: in the menu of the bar.
    starting: Option<(u64, bool)>,
    /// When a key was last pressed or repeated, whatever it was for, or when keys
    /// were last lost if that was later. Before that nobody could see the loss.
    last: u64,
    /// The keys that are down, and since when.
    down: BTreeMap<u16, u64>,
    /// Keys were lost, and the log does not know of it yet.
    lost: bool,
}
impl Pause {
    /// Every key of the seat, before it is given to anyone. A press ends the
    /// pause if it is long enough, and if no other key is down: no window heard
    /// of that one, so it would not know of the chord. A key that hangs is held by
    /// nobody.
    pub fn key(&mut self, e: &ScreenInput) {
        if e.code >= 256 {
            return;
        }
        let since = self.down.remove(&e.code);
        if e.value == 0 {
            return;
        }
        let hangs =
            |code: u16, since: u64| code < MODIFIERS && e.time_ns.saturating_sub(since) >= HANGS_NS;
        let since = since.filter(|_| e.value != 1).unwrap_or(e.time_ns);
        if !hangs(e.code, since) {
            let paused = |since| e.time_ns.saturating_sub(since) >= PAUSE_NS;
            if e.value == 1 && paused(self.last) && self.down.iter().all(|(&c, &t)| hangs(c, t)) {
                (self.waits, self.hole) = (false, false);
                self.starting.take_if(|(since, _)| paused(*since));
            }
            self.last = self.last.max(e.time_ns);
        }
        self.down.insert(e.code, since);
    }
    /// Keys were lost at `now`. That can be long after they were pressed.
    pub fn lose(&mut self, now: u64) {
        (self.waits, self.hole, self.lost) = (true, true, true);
        self.last = self.last.max(now);
    }
    /// The line would go on in another window. Nothing is lost by that yet.
    pub fn change(&mut self) {
        self.waits = true;
    }
    /// The person has chosen what the next keys are for. So no line goes on in another
    /// window than it was meant for, but one with a hole could still be run.
    pub fn chosen(&mut self) {
        self.waits = self.hole;
    }
    /// This key or this click starts a program.
    pub fn start(&mut self, at: u64, menu: bool) {
        self.starting = Some((at, menu));
    }
    /// The button is up. Only now it was a click.
    pub fn button_up(&mut self, at: u64) {
        self.starting = self.starting.map(|(_, menu)| (at, menu));
    }
    pub fn starting(&self) -> bool {
        self.starting.is_some()
    }
    /// Whether the person's last choice was a row in the menu of the bar.
    pub fn in_menu(&self) -> bool {
        self.starting.is_some_and(|(_, menu)| menu)
    }
    /// The program shows, or the person does something else.
    pub fn started(&mut self) {
        self.starting = None;
    }
    /// Whether no press goes to a window.
    pub fn waits(&self) -> bool {
        self.waits || self.starting()
    }
    /// A new seat epoch: no release comes for what is down.
    pub fn reset(&mut self) {
        *self = Self {
            lost: self.lost,
            ..Self::default()
        };
    }
    /// When `take_lost` has something to say.
    pub fn deadline(&self) -> u64 {
        if self.lost {
            self.last.saturating_add(PAUSE_NS)
        } else {
            u64::MAX
        }
    }
    /// Whether keys were lost, once in each pause of the person.
    pub fn take_lost(&mut self, now: u64) -> bool {
        now >= self.deadline() && std::mem::take(&mut self.lost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MS: u64 = 1_000_000;

    /// One key at `ms`, and whether presses are held back after it.
    fn key(p: &mut Pause, ms: u64, code: u16, value: i32) -> bool {
        p.key(&ScreenInput {
            time_ns: ms * MS,
            kind: sumi_proto::input::KEY,
            code,
            value,
            mods: 0,
        });
        p.waits()
    }
    #[test]
    fn a_press_half_a_second_after_the_last_key_ends_it() {
        for (next, waits) in [(1499, true), (1500, false)] {
            let mut p = Pause::default();
            assert!(!key(&mut p, 1000, 4, 1));
            assert!(!key(&mut p, 1010, 4, 0));
            p.lose(0);
            assert!(p.waits());
            assert_eq!(key(&mut p, next, 5, 1), waits);
        }
        // Each press and each repeat starts the half second again. A release
        // does not.
        let mut p = Pause::default();
        p.lose(0);
        for (ms, value) in [(100, 1), (500, 2), (900, 2), (1300, 0)] {
            assert!(key(&mut p, ms, 4, value));
        }
        assert!(key(&mut p, 1399, 5, 1) && key(&mut p, 1400, 5, 0));
        assert!(!key(&mut p, 1899, 5, 1));
    }
    #[test]
    fn a_key_that_is_down_holds_it() {
        let mut p = Pause::default();
        key(&mut p, 100, 0xe1, 1);
        p.lose(0);
        assert!(key(&mut p, 900, 4, 1) && key(&mut p, 900, 4, 0));
        assert!(key(&mut p, 1000, 0xe1, 0));
        // The same key again: its release was lost, or it would hold for ever.
        assert!(key(&mut p, 1000, 4, 1));
        assert!(!key(&mut p, 1500, 4, 1));
        // Codes that no key has.
        assert!(!key(&mut p, 1500, 256, 1) && !key(&mut p, 1500, u16::MAX, 0));
    }
    #[test]
    fn a_key_that_hangs_does_not_hold_it() {
        // Repeating or not. A modifier can hold it for ever.
        for (code, value, waits) in [(4, 0, false), (4, 2, false), (0xe1, 0, true)] {
            let mut p = Pause::default();
            key(&mut p, 100, code, 1);
            p.lose(0);
            for ms in (600..10_100).step_by(100) {
                if value == 2 {
                    key(&mut p, ms, code, value);
                }
            }
            // Another key does not count before the ten seconds are over.
            assert!(key(&mut p, 10_099, 5, 1) && key(&mut p, 10_099, 5, 0));
            for ms in (10_100..10_700).step_by(30) {
                if value == 2 {
                    key(&mut p, ms, code, value);
                }
            }
            assert_eq!(key(&mut p, 10_700, 5, 1), waits, "{code:#x} {value}");
        }
    }
    #[test]
    fn what_makes_a_hole_in_a_line() {
        for (kind, code, value, hole) in [
            (KEY, 4, 1, true),
            (KEY, 4, 2, true),
            (KEY, 4, 0, false),
            (KEY, 0xdf, 1, true),
            (KEY, 0xe0, 1, false),
            (KEY, 0xe1, 2, false),
            (sumi_proto::input::BUTTON, 1, 1, false),
        ] {
            assert_eq!(types(kind, code, value), hole, "{kind} {code} {value}");
        }
    }
    /// windowd can be behind. Nobody could see the loss before it happened, so a
    /// gap between two older keys is no pause.
    #[test]
    fn the_pause_begins_with_the_loss_if_that_is_later() {
        for (next, waits) in [(4499, true), (4500, false)] {
            let mut p = Pause::default();
            key(&mut p, 1000, 4, 1);
            key(&mut p, 1000, 4, 0);
            p.lose(4000 * MS);
            assert!(key(&mut p, 1550, 5, 1) && key(&mut p, 1550, 5, 0));
            assert_eq!(key(&mut p, next, 6, 1), waits);
        }
        // Clocks of two processors can differ a little.
        let mut p = Pause::default();
        key(&mut p, 1000, 4, 1);
        key(&mut p, 1000, 4, 0);
        p.lose(900 * MS);
        assert!(key(&mut p, 1499, 5, 1));
        let mut p = Pause::default();
        key(&mut p, 1000, 4, 1);
        key(&mut p, 990, 5, 1);
        p.lose(0);
        assert_eq!(p.deadline(), 1500 * MS);
    }
    #[test]
    fn a_new_epoch_ends_it_and_the_line_for_the_log_stays() {
        let mut p = Pause::default();
        key(&mut p, 100, 4, 1);
        assert!(!p.waits() && p.deadline() == u64::MAX && !p.take_lost(u64::MAX));
        p.lose(0);
        p.reset();
        assert!(!p.waits());
        assert!(!p.take_lost(PAUSE_NS - 1) && p.take_lost(PAUSE_NS));
        p.lose(0);
        assert!(!key(&mut p, 600, 5, 1));
        // What was started before it is not waited for either.
        p.start(700 * MS, false);
        assert!(p.waits());
        p.reset();
        assert!(!p.waits());
    }
    #[test]
    fn one_line_for_all_that_was_lost_until_the_pause() {
        let mut p = Pause::default();
        key(&mut p, 100, 4, 1);
        p.lose(0);
        key(&mut p, 300, 5, 1);
        p.lose(0);
        assert_eq!(p.deadline(), 800 * MS);
        assert!(!p.take_lost(800 * MS - 1) && p.take_lost(800 * MS));
        assert!(!p.take_lost(u64::MAX) && p.deadline() == u64::MAX);
        // The pause itself goes on until the next press.
        assert!(p.waits());
    }
}
