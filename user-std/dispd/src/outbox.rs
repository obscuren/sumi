//! What `dispd` still owes each screen (plan 7c Task 4, fix round 1: review I1), with no
//! system calls (host-tested).
//!
//! A screen's channel holds at most 64 messages. When it is full, a write fails
//! (`ShouldWait`), and `dispd` never waits for a screen. Some events can be lost and some
//! cannot:
//!
//! - **`Input` waits**, in order, at most [`crate::room::ROOM`] events for a connection. One
//!   more, and all that waits is lost: [`Outbox::carry_out`] tells the state, which lets no key
//!   press go there until there was a pause (D7v). What this pass still brings for the
//!   connection is from before the state knew, so it goes too.
//! - **A `Front` or `Back` that cannot be written empties the room** as well, and
//!   [`Action::EmptyRoom`] does it for a borrower, whose `Lost` goes another way. If a key was
//!   among what is thrown away, this is a loss like the one above: the person may be back in a
//!   moment, and Return must not run a line without its middle. If not, nothing is missing.
//! - **But a key's release is never lost** (the final fix wave, ruled (c)). The releases in
//!   `Input` that is thrown away (`release_held`'s on a switch among them) are owed, at most
//!   [`HELD_MAX`] keys, and written as `Input` once the connection is clear: after `Front` or
//!   `Back`, before any new input. A screen never keeps a key down that was let go while it
//!   was not reading.
//! - **`Shown`, `Front` and `Back` are owed until written.**
//!   - A screen waits for `Shown` before it draws again (plan 7c Review Focus 2). It answers
//!     `Front` with a whole-screen damage (ruling H6).
//!   - Losing any of them would freeze the screen for good, so a write that fails leaves them
//!     owed: a flag for `Shown`, and the latest of `Front` and `Back` (a later one replaces an
//!     earlier one, since the screen needs only where it is now).
//!   - [`Outbox::retry`] writes what is owed. The program calls it on every pass of its loop,
//!     and on a short timer while anything is owed ([`Outbox::owes`]).
//!   - While a connection owes anything, its new `Input` waits behind it. Input must not fill
//!     the channel that the owed events need, and must not reach the screen ahead of a `Front`
//!     or `Back` it has not had.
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

use sumi_proto::input::KEY;
use sumi_proto::screen::{MAX_INPUTS, ScreenInput};

use crate::room::Waiting;
use crate::state::{Action, Event, HELD_MAX, State};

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
enum Delivered {
    /// Written.
    Sent,
    /// Kept, owed until a retry writes it.
    Owed,
    /// The `Input` that waited was thrown away: there was no room for one more event, or the
    /// person went to another screen. A `Front` or `Back` that did it is owed.
    Lost,
    /// An `Input` right after such a loss.
    Dropped,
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
    /// Key releases in `Input` that was dropped, one per key, oldest first.
    releases: Vec<ScreenInput>,
    /// The `Input` that waits, behind all of the above.
    input: Waiting,
    /// `Input` was lost in this pass. The state has yet to hear of it.
    cut: bool,
}

impl Owed {
    fn any(&self) -> bool {
        self.shown.is_some()
            || self.place.is_some()
            || self.take_back
            || !self.releases.is_empty()
            || !self.input.is_empty()
            || self.cut
    }

    /// Throws away the `Input` that waits, but for the key releases. It is a loss if `full`
    /// (there was no room for all of it) or if a key was typed.
    fn empty_room(&mut self, full: bool) -> Delivered {
        let thrown = std::mem::take(&mut self.input);
        self.keep_releases(thrown.iter());
        if !full && !thrown.typed() {
            return Delivered::Owed;
        }
        self.cut = true;
        Delivered::Lost
    }

    /// Keeps the key releases in `Input` that is thrown away.
    fn keep_releases<'a>(&mut self, events: impl Iterator<Item = &'a ScreenInput>) {
        for e in events.filter(|e| e.kind == KEY && e.value == 0) {
            if self.releases.len() < HELD_MAX && !self.releases.iter().any(|r| r.code == e.code) {
                self.releases.push(*e);
            }
        }
    }
}

/// The events owed to each connection (see the module docs).
#[derive(Debug, Default)]
pub struct Outbox {
    owed: BTreeMap<u64, Owed>,
}

impl Outbox {
    /// Does `action` if it is about what a screen is sent, and tells `state` if that lost input. Any
    /// other action comes back, for the caller to do.
    pub fn carry_out(
        &mut self,
        state: &mut State,
        action: Action,
        send: &mut dyn FnMut(u64, &Event) -> Result<(), Unsent>,
    ) -> Option<Action> {
        let (conn, done) = match action {
            Action::Send { conn, event } => (conn, self.deliver(conn, event, send)),
            Action::EmptyRoom { conn } => (conn, self.empty(conn)),
            other => return Some(other),
        };
        if done == Delivered::Lost {
            state.input_dropped(conn);
        }
        None
    }

    /// Delivers `event` to `conn` through `send`, or keeps it owed, or drops it (see the
    /// module docs). What `conn` is owed already is written first.
    fn deliver(
        &mut self,
        conn: u64,
        event: Event,
        send: &mut dyn FnMut(u64, &Event) -> Result<(), Unsent>,
    ) -> Delivered {
        let owed = self.owed.entry(conn).or_default();
        let clear = flush(conn, owed, send);
        let result = match event {
            Event::Input(ref events) => {
                if owed.cut {
                    owed.keep_releases(events.iter());
                    Delivered::Dropped
                } else if clear && send(conn, &event) != Err(Unsent::Full) {
                    Delivered::Sent
                } else {
                    let mut room = true;
                    for &e in events {
                        room &= owed.input.add(e);
                    }
                    if room {
                        Delivered::Owed
                    } else {
                        owed.empty_room(true)
                    }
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
                    owed.empty_room(false)
                }
            }
        };
        if !owed.any() {
            self.owed.remove(&conn);
        }
        result
    }

    /// The person went away from the screen that `conn` takes `Input` for, and what waits is
    /// thrown away (see the module docs).
    fn empty(&mut self, conn: u64) -> Delivered {
        match self.owed.get_mut(&conn) {
            Some(owed) => owed.empty_room(false),
            None => Delivered::Sent,
        }
    }

    /// Tries again to write everything owed: for each connection, `Front` or `Back` first,
    /// then `Shown`. The program calls it once at the start of a pass.
    pub fn retry(&mut self, send: &mut dyn FnMut(u64, &Event) -> Result<(), Unsent>) {
        for (&conn, owed) in self.owed.iter_mut() {
            owed.cut = false;
            flush(conn, owed, send);
        }
        self.owed.retain(|_, owed| owed.any());
    }

    /// Whether anything is owed to anyone.
    pub fn owes(&self) -> bool {
        self.owed.values().any(Owed::any)
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self, conn: u64) -> impl Iterator<Item = &ScreenInput> {
        self.owed
            .get(&conn)
            .into_iter()
            .flat_map(|o| o.input.iter())
    }

    /// `conn` is gone: it is owed nothing.
    pub fn forget(&mut self, conn: u64) {
        self.owed.remove(&conn);
    }
}

/// Writes what `owed` holds for `conn`, `Front` or `Back` (or `Lost` or `Regained`) first,
/// then the key releases, then `TakeBack`, then `Shown` (or `Presented`), then the input that
/// waits, until a write finds the channel full. Whether nothing is owed now.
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
    while !owed.releases.is_empty() {
        let n = owed.releases.len().min(MAX_INPUTS);
        let batch = Event::Input(owed.releases[..n].to_vec());
        if send(conn, &batch) == Err(Unsent::Full) {
            return false;
        }
        owed.releases.drain(..n);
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
    while !owed.input.is_empty() {
        let batch = Event::Input(owed.input.take_part());
        if send(conn, &batch) == Err(Unsent::Full) {
            if let Event::Input(part) = batch {
                owed.input.put_back(part);
            }
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::usage;
    use crate::state::Config;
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

    /// Carries out the state's sends through `out`, as the program does; the lines logged.
    fn run(s: &mut State, out: &mut Outbox, ch: &mut Channels) -> Vec<String> {
        let mut said = Vec::new();
        out.retry(&mut |c, e| ch.send(c, e));
        for action in s.take() {
            if let Some(Action::Log(line)) = out.carry_out(s, action, &mut |c, e| ch.send(c, e)) {
                said.push(line);
            }
        }
        said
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
    /// reads again, the next pass gives it `Back`, the release of the key it lost (ruled (c))
    /// and `Shown`, and no input after them. Switching back gives it `Front`.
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
        // More motion waits.
        s.input(&motion());
        assert!(run(&mut s, &mut out, &mut ch).is_empty());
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
        // With the release of Super, held on 1 when the switch began (ruled (c)).
        let got = ch.read(101);
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!((&got[0], &got[2]), (&Event::Back, &Event::Shown), "{got:?}");
        assert_eq!(releases(&got[1..2]), [usage::LEFT_SUPER], "{got:?}");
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

    fn releases(events: &[Event]) -> Vec<u16> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Input(v) => Some(v),
                _ => None,
            })
            .flatten()
            .filter(|i| i.kind == input::KEY && i.value == 0)
            .map(|i| i.code)
            .collect()
    }

    /// Ruled (c): key releases dropped while a screen's channel is full are owed, not lost.
    /// Screen 1's channel is full when Shift is pressed (dropped) and when the switch to 2
    /// sends 1 the release of every key held there: once 1 reads again it gets `Back`, then
    /// those releases, before any new input. A plain release dropped while the screen in front
    /// stalls is owed the same way.
    #[test]
    fn dropped_releases_are_owed() {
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
        // `A` is pressed and reaches 1; then 1 stops reading and its channel fills.
        s.input(&key(0x04, 1));
        run(&mut s, &mut out, &mut ch);
        for _ in 0..64 * 64 {
            s.input(&motion());
        }
        run(&mut s, &mut out, &mut ch);
        assert_eq!(ch.queues[&101].len(), CAP);
        // Shift is pressed (dropped), then Super+F2: 1's releases (Shift, `A`, Super) are
        // dropped with its `Back` owed.
        s.input(&key(usage::LEFT_SHIFT, 1));
        for (code, value) in [(usage::LEFT_SUPER, 1), (0x3B, 1)] {
            s.input(&key(code, value));
        }
        run(&mut s, &mut out, &mut ch);
        assert_eq!(s.front(), 2);
        for (code, value) in [(0x3B, 0), (usage::LEFT_SUPER, 0), (usage::LEFT_SHIFT, 0)] {
            s.input(&key(code, value));
        }
        s.input(&key(0x05, 1));
        run(&mut s, &mut out, &mut ch);
        assert!(out.owes());
        // 1 reads: `Back`, then the releases it lost, and no input after them.
        let old = ch.read(101);
        assert!(old.iter().all(is_input), "{old:?}");
        run(&mut s, &mut out, &mut ch);
        let got = ch.read(101);
        assert_eq!(got.first(), Some(&Event::Back), "{got:?}");
        let mut released = releases(&got[1..]);
        released.sort_unstable();
        assert_eq!(
            released,
            [0x04, usage::LEFT_SHIFT, usage::LEFT_SUPER],
            "{got:?}"
        );
        assert!(got[1..].iter().all(is_input), "{got:?}");
        assert!(!out.owes());
        // Back on 1, it stalls again while `B` is held there: the release is owed, and comes
        // before the next input once 1 reads.
        for (code, value) in [
            (usage::LEFT_SUPER, 1),
            (0x3A, 1),
            (0x3A, 0),
            (usage::LEFT_SUPER, 0),
        ] {
            s.input(&key(code, value));
        }
        run(&mut s, &mut out, &mut ch);
        assert_eq!(s.front(), 1);
        s.input(&key(0x05, 0));
        s.input(&key(0x06, 1));
        run(&mut s, &mut out, &mut ch);
        ch.read(101);
        for _ in 0..64 * 64 {
            s.input(&motion());
        }
        run(&mut s, &mut out, &mut ch);
        s.input(&key(0x06, 0));
        run(&mut s, &mut out, &mut ch);
        ch.read(101);
        s.input(&key(0x07, 1));
        run(&mut s, &mut out, &mut ch);
        let got = ch.read(101);
        assert_eq!(releases(&got[..1]), [0x06], "{got:?}");
        assert_eq!(releases(&got[1..]), Vec::<u16>::new(), "{got:?}");
        assert!(got.len() >= 2, "the new press follows: {got:?}");
    }

    /// Owed events go first: a later `Front` or `Back` replaces an owed one, and input waits
    /// behind them.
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
        let input = |code| {
            Event::Input(vec![ScreenInput {
                time_ns: 1,
                kind: KEY,
                code,
                value: 1,
                mods: 0,
            }])
        };
        assert_eq!(out.deliver(7, input(4), &mut send), Delivered::Owed);
        assert!(out.owes());
        ch.read(7);
        // Room now: what is owed goes before the input.
        let mut send = |c: u64, e: &Event| ch.send(c, e);
        assert_eq!(out.deliver(7, input(5), &mut send), Delivered::Sent);
        assert_eq!(ch.read(7), [Event::Front, Event::Shown, input(4), input(5)]);
        assert!(!out.owes());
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
