//! What `dispd` still owes each screen (plan 7c Task 4, fix round 1: review I1), with no
//! system calls (host-tested).
//!
//! A screen's channel holds at most 64 messages. When it is full, a write fails
//! (`ShouldWait`), and `dispd` never waits for a screen. Some events can be lost and some
//! cannot:
//!
//! - **`Input` may be dropped.** Keys and motion that arrive while a screen is not reading are
//!   lost, as they would be past the input driver's own queue (D3). The first input dropped
//!   for a connection is reported once (`deliver` returns [`Delivered::FirstDrop`]), so the
//!   program logs it once.
//! - **`Shown`, `Front` and `Back` are owed until written.**
//!   - A screen waits for `Shown` before it draws again (plan 7c Review Focus 2). It answers
//!     `Front` with a whole-screen damage (ruling H6).
//!   - Losing any of them would freeze the screen for good, so a write that fails leaves them
//!     owed: a flag for `Shown`, and the latest of `Front` and `Back` (a later one replaces an
//!     earlier one, since the screen needs only where it is now).
//!   - [`Outbox::retry`] writes what is owed. The program calls it on every pass of its loop,
//!     and on a short timer while anything is owed ([`Outbox::owes`]).
//!   - While a connection owes anything, its new `Input` is dropped rather than sent. Input
//!     must not fill the room the owed events need, and must not reach the screen ahead of a
//!     `Front` or `Back` it has not had.
//!
//! A borrow's control channel (plan 7c Task 7) is kept the same way: `Presented` is owed as
//! `Shown` is (a borrower pacing on it would wait for good), and the latest of `Lost` and
//! `Regained` as `Front` and `Back` are. A `TakeBack` to a screen is owed too (its console
//! sends its session the interrupt for it), and goes after `Front` or `Back`, before `Shown`.
//!
//! A write that fails for any other reason (the screen is gone) counts as written. The
//! connection ends when its `PEER_CLOSED` is read, and [`Outbox::forget`] then drops what it
//! was owed.

use std::collections::BTreeMap;

use crate::state::Event;

/// Why a write to a screen failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsent {
    /// Its channel is full (`ShouldWait`), or the write cannot be paid for now: try again
    /// later.
    Full,
    /// It is gone: nothing more to do.
    Gone,
}

/// What [`Outbox::deliver`] did with an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivered {
    /// Written.
    Sent,
    /// Kept, owed until a retry writes it (every event but `Input`).
    Owed,
    /// An `Input` dropped.
    Dropped,
    /// The first `Input` dropped for this connection: log it.
    FirstDrop,
}

/// What one connection is owed.
#[derive(Clone, Debug, Default)]
struct Owed {
    /// An unwritten `Shown` (or, on a control channel, `Presented`).
    shown: Option<Event>,
    /// The latest unwritten `Front` or `Back` (or `Lost` or `Regained`).
    place: Option<Event>,
    /// An unwritten `TakeBack`.
    take_back: bool,
    /// Whether an `Input` was dropped for it already (logged once).
    dropped: bool,
}

impl Owed {
    fn any(&self) -> bool {
        self.shown.is_some() || self.place.is_some() || self.take_back
    }
}

/// The events owed to each connection (see the module docs).
#[derive(Debug, Default)]
pub struct Outbox {
    owed: BTreeMap<u64, Owed>,
}

impl Outbox {
    /// Delivers `event` to `conn` through `send`, or keeps it owed, or drops it (see the
    /// module docs). What `conn` is owed already is written first.
    pub fn deliver(
        &mut self,
        conn: u64,
        event: Event,
        send: &mut dyn FnMut(u64, &Event) -> Result<(), Unsent>,
    ) -> Delivered {
        let owed = self.owed.entry(conn).or_default();
        let clear = flush(conn, owed, send);
        let result = match event {
            Event::Input(_) => {
                if clear && send(conn, &event) != Err(Unsent::Full) {
                    Delivered::Sent
                } else if owed.dropped {
                    Delivered::Dropped
                } else {
                    owed.dropped = true;
                    Delivered::FirstDrop
                }
            }
            Event::Shown | Event::Presented => {
                if clear && send(conn, &event) != Err(Unsent::Full) {
                    Delivered::Sent
                } else {
                    owed.shown = Some(event);
                    Delivered::Owed
                }
            }
            Event::TakeBack => {
                if clear && send(conn, &event) != Err(Unsent::Full) {
                    Delivered::Sent
                } else {
                    owed.take_back = true;
                    Delivered::Owed
                }
            }
            Event::Front | Event::Back | Event::Lost | Event::Regained => {
                if clear && send(conn, &event) != Err(Unsent::Full) {
                    Delivered::Sent
                } else {
                    owed.place = Some(event);
                    Delivered::Owed
                }
            }
        };
        if !owed.any() && !owed.dropped {
            self.owed.remove(&conn);
        }
        result
    }

    /// Tries again to write everything owed: for each connection, `Front` or `Back` first,
    /// then `Shown`.
    pub fn retry(&mut self, send: &mut dyn FnMut(u64, &Event) -> Result<(), Unsent>) {
        for (&conn, owed) in self.owed.iter_mut() {
            flush(conn, owed, send);
        }
        self.owed.retain(|_, owed| owed.any() || owed.dropped);
    }

    /// Whether anything is owed to anyone.
    pub fn owes(&self) -> bool {
        self.owed.values().any(Owed::any)
    }

    /// `conn` is gone: it is owed nothing.
    pub fn forget(&mut self, conn: u64) {
        self.owed.remove(&conn);
    }
}

/// Writes what `owed` holds for `conn`, `Front` or `Back` (or `Lost` or `Regained`) first,
/// then `TakeBack`, then `Shown` (or `Presented`), until a write finds the channel full. Whether nothing is owed now.
fn flush(
    conn: u64,
    owed: &mut Owed,
    send: &mut dyn FnMut(u64, &Event) -> Result<(), Unsent>,
) -> bool {
    if let Some(place) = &owed.place {
        if send(conn, place) == Err(Unsent::Full) {
            return false;
        }
        owed.place = None;
    }
    if owed.take_back {
        if send(conn, &Event::TakeBack) == Err(Unsent::Full) {
            return false;
        }
        owed.take_back = false;
    }
    if let Some(shown) = &owed.shown {
        if send(conn, shown) == Err(Unsent::Full) {
            return false;
        }
        owed.shown = None;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::usage;
    use crate::state::{Action, Config, State};
    use sumi_proto::input::{self, InputEvent};
    use sumi_proto::screen::Rect;

    /// Screens' channels: up to `CAP` messages each, read only when a test says so.
    struct Channels {
        queues: BTreeMap<u64, Vec<Event>>,
        gone: Vec<u64>,
    }

    const CAP: usize = 64;

    impl Channels {
        fn new() -> Channels {
            Channels {
                queues: BTreeMap::new(),
                gone: Vec::new(),
            }
        }

        fn send(&mut self, conn: u64, event: &Event) -> Result<(), Unsent> {
            if self.gone.contains(&conn) {
                return Err(Unsent::Gone);
            }
            let q = self.queues.entry(conn).or_default();
            if q.len() >= CAP {
                return Err(Unsent::Full);
            }
            q.push(event.clone());
            Ok(())
        }

        /// The screen on `conn` reads everything queued.
        fn read(&mut self, conn: u64) -> Vec<Event> {
            std::mem::take(self.queues.entry(conn).or_default())
        }
    }

    /// Carries out the state's sends through `out`; the first-drop reports.
    fn run(s: &mut State, out: &mut Outbox, ch: &mut Channels) -> Vec<u64> {
        let mut first = Vec::new();
        out.retry(&mut |c, e| ch.send(c, e));
        for action in s.take() {
            if let Action::Send { conn, event } = action
                && out.deliver(conn, event, &mut |c, e| ch.send(c, e)) == Delivered::FirstDrop
            {
                first.push(conn);
            }
        }
        first
    }

    fn key(code: u16, value: i32) -> InputEvent {
        InputEvent {
            time_ns: 1,
            kind: input::KEY,
            code,
            value,
        }
    }

    fn motion() -> InputEvent {
        InputEvent {
            time_ns: 1,
            kind: input::REL,
            code: 0,
            value: 1,
        }
    }

    fn is_input(e: &Event) -> bool {
        matches!(e, Event::Input(_))
    }

    /// I1: screen 1's channel is filled with input (it is busy and not reading); its `Shown`
    /// is owed, not lost. A switch to 2 owes it `Back`, and 2 gets its `Front` at once. When 1
    /// reads again, the next pass gives it `Back` and `Shown`, and no input sent after them.
    /// Switching back gives it `Front`. The first dropped input is reported once.
    #[test]
    fn a_full_screen_still_gets_shown() {
        let mut s = State::new(Config {
            width: 64,
            height: 32,
            full_height: 62,
            log_frames: false,
            crash_key: false,
        });
        let mut out = Outbox::default();
        let mut ch = Channels::new();
        assert_eq!(s.attach(101, 1, [1; 16]), sumi_proto::OK);
        assert_eq!(s.attach(102, 2, [2; 16]), sumi_proto::OK);
        run(&mut s, &mut out, &mut ch);
        assert_eq!(ch.read(101), [Event::Front]);
        // 1 is busy: the mouse fills its channel (64 inputs per message, 64 messages).
        for _ in 0..64 * 64 {
            s.input(&motion());
        }
        assert!(
            run(&mut s, &mut out, &mut ch).is_empty(),
            "nothing dropped yet"
        );
        assert_eq!(ch.queues[&101].len(), CAP);
        // More motion: dropped, reported once.
        s.input(&motion());
        assert_eq!(run(&mut s, &mut out, &mut ch), [101]);
        s.input(&motion());
        assert!(run(&mut s, &mut out, &mut ch).is_empty(), "reported once");
        // 1 drew: its `Shown` is owed, not lost.
        s.damage(
            101,
            &[Rect {
                x: 0,
                y: 0,
                w: 64,
                h: 32,
            }],
        );
        run(&mut s, &mut out, &mut ch);
        assert!(out.owes());
        assert!(!ch.queues[&101].contains(&Event::Shown));
        // The user switches to 2: 2 gets `Front` at once; 1 is owed `Back` too.
        for (code, value) in [
            (usage::LEFT_SUPER, 1),
            (0x3B, 1),
            (0x3B, 0),
            (usage::LEFT_SUPER, 0),
        ] {
            s.input(&key(code, value));
        }
        run(&mut s, &mut out, &mut ch);
        assert_eq!(s.front(), 2);
        assert_eq!(ch.read(102), [Event::Front]);
        // 1 reads its queue: the next pass writes what it is owed, and only that.
        let old = ch.read(101);
        assert!(old.iter().all(is_input), "{old:?}");
        run(&mut s, &mut out, &mut ch);
        assert_eq!(ch.read(101), [Event::Back, Event::Shown]);
        assert!(!out.owes());
        // Back to 1: `Front`, and input reaches it again.
        for (code, value) in [
            (usage::LEFT_SUPER, 1),
            (0x3A, 1),
            (0x3A, 0),
            (usage::LEFT_SUPER, 0),
        ] {
            s.input(&key(code, value));
        }
        s.input(&motion());
        run(&mut s, &mut out, &mut ch);
        let got = ch.read(101);
        assert_eq!(got[0], Event::Front, "{got:?}");
        assert!(got[1..].iter().any(is_input), "{got:?}");
    }

    /// Owed events go first: a later `Front` or `Back` replaces an owed one, and input waits
    /// behind them (it is dropped while they still cannot be written, reported once).
    #[test]
    fn owed_events_merge_and_go_first() {
        let mut out = Outbox::default();
        let mut ch = Channels::new();
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        for _ in 0..CAP {
            assert_eq!(out.deliver(7, Event::Shown, &mut send), Delivered::Sent);
        }
        assert_eq!(out.deliver(7, Event::Back, &mut send), Delivered::Owed);
        assert_eq!(out.deliver(7, Event::Front, &mut send), Delivered::Owed);
        assert_eq!(out.deliver(7, Event::Shown, &mut send), Delivered::Owed);
        assert_eq!(out.deliver(7, Event::Shown, &mut send), Delivered::Owed);
        let input = Event::Input(Vec::new());
        assert_eq!(
            out.deliver(7, input.clone(), &mut send),
            Delivered::FirstDrop
        );
        assert_eq!(out.deliver(7, input.clone(), &mut send), Delivered::Dropped);
        assert!(out.owes());
        ch.read(7);
        // Room now: what is owed goes before the input.
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        assert_eq!(out.deliver(7, input.clone(), &mut send), Delivered::Sent);
        assert_eq!(ch.read(7), [Event::Front, Event::Shown, input.clone()]);
        assert!(!out.owes());
        // Full again: still reported only once.
        for _ in 0..CAP {
            let mut send = |c: u64, e: &Event| ch.send(c, e);
            out.deliver(7, input.clone(), &mut send);
        }
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        assert_eq!(out.deliver(7, input.clone(), &mut send), Delivered::Dropped);
        // A gone connection is owed nothing; forgetting clears what it was owed.
        ch.gone.push(8);
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        assert_eq!(out.deliver(8, Event::Shown, &mut send), Delivered::Sent);
        assert!(!out.owes());
        ch.gone.clear();
        for _ in 0..CAP {
            let mut send = |c: u64, e: &Event| ch.send(c, e);
            out.deliver(9, Event::Shown, &mut send);
        }
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        assert_eq!(out.deliver(9, Event::Front, &mut send), Delivered::Owed);
        out.forget(9);
        assert!(!out.owes());
    }

    /// A borrow's control channel (plan 7c Task 7) and a screen's `TakeBack` are kept as
    /// `Shown`, `Front` and `Back` are: a full control channel owes `Presented` (once) and the
    /// latest of `Lost` and `Regained`, a full screen owes `TakeBack`; all are written, in that
    /// order, once there is room.
    #[test]
    fn borrow_events_are_owed_too() {
        let mut out = Outbox::default();
        let mut ch = Channels::new();
        for (conn, filler) in [(20, Event::Presented), (21, Event::Shown)] {
            for _ in 0..CAP {
                let mut send = |c: u64, e: &Event| ch.send(c, e);
                assert_eq!(
                    out.deliver(conn, filler.clone(), &mut send),
                    Delivered::Sent
                );
            }
        }
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        assert_eq!(
            out.deliver(20, Event::Presented, &mut send),
            Delivered::Owed
        );
        assert_eq!(out.deliver(20, Event::Lost, &mut send), Delivered::Owed);
        assert_eq!(out.deliver(20, Event::Regained, &mut send), Delivered::Owed);
        assert_eq!(
            out.deliver(20, Event::Presented, &mut send),
            Delivered::Owed
        );
        assert_eq!(out.deliver(21, Event::TakeBack, &mut send), Delivered::Owed);
        assert_eq!(out.deliver(21, Event::Front, &mut send), Delivered::Owed);
        assert!(out.owes());
        ch.read(20);
        ch.read(21);
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        out.retry(&mut send);
        assert!(!out.owes());
        assert_eq!(ch.read(20), [Event::Regained, Event::Presented]);
        assert_eq!(ch.read(21), [Event::Front, Event::TakeBack]);
    }
}
