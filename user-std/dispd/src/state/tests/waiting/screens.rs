//! The rest of a line and Return, after its middle was lost or after what it was typed for
//! went away: on the text consoles, and in whatever comes to the front.
use super::*;
use crate::outbox::{Delivered, Outbox, Unsent};

/// The screens' ends: channels of 64 messages, read only when a test says so. It carries the
/// state's actions out as the program does.
#[derive(Default)]
pub(super) struct Screens {
    out: Outbox,
    queues: BTreeMap<u64, Vec<Event>>,
    pub(super) said: Vec<String>,
}

impl Screens {
    fn send(queues: &mut BTreeMap<u64, Vec<Event>>, conn: u64, e: &Event) -> Result<(), Unsent> {
        let queue = queues.entry(conn).or_default();
        if queue.len() >= 64 {
            return Err(Unsent::Full);
        }
        queue.push(e.clone());
        Ok(())
    }
    pub(super) fn act(&mut self, s: &mut State) {
        let queues = &mut self.queues;
        self.out.retry(&mut |c, e| Self::send(queues, c, e));
        for action in s.take() {
            match action {
                Action::Send { conn, event } => {
                    let mut send = |c, e: &Event| Self::send(queues, c, e);
                    if self.out.deliver(conn, event, &mut send) == Delivered::Lost {
                        s.input_dropped(conn);
                    }
                }
                Action::EmptyRoom { conn } => {
                    if self.out.empty(conn) == Delivered::Lost {
                        s.input_dropped(conn);
                    }
                }
                Action::Log(line) => self.said.push(line),
                _ => {}
            }
        }
    }
    /// No message fits any more.
    pub(super) fn stall(&mut self, conn: u64) {
        let queue = self.queues.entry(conn).or_default();
        queue.resize(64, Event::Presented);
    }
    pub(super) fn read(&mut self, conn: u64) -> Vec<Event> {
        std::mem::take(self.queues.entry(conn).or_default())
    }
    /// The presses that wait outside the channel, by their time.
    pub(super) fn waiting(&mut self, s: &mut State, conn: u64) -> Vec<u64> {
        self.act(s);
        let presses = self.out.waiting(conn);
        let presses = presses.filter(|e| e.kind == input::KEY && e.value == 1);
        presses.map(|e| e.time_ns).collect()
    }
    pub(super) fn gone(&mut self, conn: u64) {
        self.queues.remove(&conn);
        self.out.forget(conn);
    }
    /// The program reads until nothing is left.
    pub(super) fn drain(&mut self, s: &mut State, conn: u64) -> Vec<Event> {
        let mut all = vec![];
        loop {
            self.act(s);
            let got = self.read(conn);
            if got.is_empty() {
                return all;
            }
            all.extend(got);
        }
    }
    fn keys(&mut self, s: &mut State, conn: u64) -> Vec<(u16, i32)> {
        let inputs = inputs(&self.drain(s, conn));
        let keys = inputs.iter().filter(|e| e.kind == input::KEY);
        keys.map(|e| (e.code, e.value)).collect()
    }
    fn presses(&mut self, s: &mut State, conn: u64) -> Vec<u16> {
        let keys = self.keys(s, conn);
        keys.iter().filter(|k| k.1 == 1).map(|k| k.0).collect()
    }
}
pub(super) fn inputs(events: &[Event]) -> Vec<ScreenInput> {
    let batches = events.iter().filter_map(|e| match e {
        Event::Input(batch) => Some(batch),
        _ => None,
    });
    batches.flatten().copied().collect()
}

/// Console 1 is in front, and its program takes no more messages.
fn stalled() -> (State, Screens) {
    let mut s = attached(false);
    s.switch(1, 0);
    let mut screens = Screens::default();
    screens.drain(&mut s, 101);
    screens.stall(101);
    (s, screens)
}

#[test]
fn a_line_typed_while_a_console_is_behind_arrives_whole() {
    let (mut s, mut screens) = stalled();
    let codes: Vec<u16> = letters(200).chain([usage::ENTER]).collect();
    // In several passes, as the device gives it.
    for (i, part) in codes.chunks(7).enumerate() {
        line(&mut s, 1000 + 140 * i as u64, part.iter().copied());
        screens.act(&mut s);
    }
    let got = screens.drain(&mut s, 101);
    let batches = got.iter().filter_map(|e| match e {
        Event::Input(batch) => Some(batch.len()),
        _ => None,
    });
    assert!(batches.max().unwrap() <= MAX_INPUTS);
    let got = inputs(&got);
    let expected: Vec<(u16, i32)> = codes.iter().flat_map(|&c| [(c, 1), (c, 0)]).collect();
    let keys: Vec<(u16, i32)> = got.iter().map(|e| (e.code, e.value)).collect();
    assert_eq!(keys, expected);
    assert!(got.is_sorted_by_key(|e| e.time_ns));
    assert!(screens.said.is_empty());
}

#[test]
fn as_many_events_wait_for_a_console_as_for_the_desktop() {
    for more in [0, 1] {
        let (mut s, mut screens) = stalled();
        let at = line(&mut s, 1000, letters(ROOM / 2));
        for _ in 0..more {
            event(&mut s, at, input::REL, 2, 1);
        }
        screens.act(&mut s);
        let presses = screens.presses(&mut s, 101).len();
        assert_eq!(presses, if more == 0 { ROOM / 2 } else { 0 });
        assert_eq!(screens.said.len(), more);
    }
}

/// Return must not run what is left of a line, however the rest is spread over the passes.
#[test]
fn a_console_that_lost_input_hears_no_key_before_a_pause() {
    for rest_at_once in [true, false] {
        let (mut s, mut screens) = stalled();
        let mut at = line(&mut s, 1000, letters(ROOM / 2 + 1));
        if !rest_at_once {
            screens.act(&mut s);
            screens.read(101);
        }
        // More than one message holds.
        at = line(&mut s, at, letters(100).chain([usage::ENTER]));
        assert!(screens.presses(&mut s, 101).is_empty());
        assert_eq!(screens.said.len(), 1, "{:?}", screens.said);
        assert_eq!(screens.said, ["screen 1 input lost"]);
        // The last key was at `at - 20`.
        stroke(&mut s, at + 479, usage::ENTER);
        assert!(screens.presses(&mut s, 101).is_empty());
        stroke(&mut s, at + 979, 6);
        stroke(&mut s, at + 980, usage::ENTER);
        assert_eq!(screens.presses(&mut s, 101), [6, usage::ENTER]);
        assert_eq!(screens.said.len(), 1);
    }
}

/// Clicks and the wheel cannot run a line.
#[test]
fn a_console_that_lost_input_takes_the_wheel_at_once() {
    let (mut s, mut screens) = stalled();
    let at = line(&mut s, 1000, letters(ROOM / 2 + 1));
    screens.act(&mut s);
    event(&mut s, at, input::REL, 2, 1);
    let got = inputs(&screens.drain(&mut s, 101));
    assert!(got.iter().any(|e| e.kind == input::REL));
}

/// A key that is down as input is lost gets its release, once, and no repeat.
#[test]
fn a_console_that_lost_input_keeps_no_key_down() {
    for in_one_pass in [false, true] {
        let (mut s, mut screens) = stalled();
        screens.read(101);
        press(&mut s, 900, usage::LEFT_SHIFT);
        assert_eq!(screens.keys(&mut s, 101), [(usage::LEFT_SHIFT, 1)]);
        screens.stall(101);
        let mut at = line(&mut s, 1000, letters(ROOM / 2 + 1));
        if in_one_pass {
            at = line(&mut s, at, letters(100));
        } else {
            screens.act(&mut s);
        }
        event(&mut s, at, input::KEY, usage::LEFT_SHIFT, 2);
        release(&mut s, at, usage::LEFT_SHIFT);
        let keys = screens.keys(&mut s, 101);
        assert!(keys.iter().all(|k| k.1 == 0), "{keys:?}");
        let shift = keys.iter().filter(|k| k.0 == usage::LEFT_SHIFT);
        assert_eq!(shift.count(), 1);
    }
}

/// Console 1 is borrowed, with the channels 200 and 201.
fn borrowed(s: &mut State) {
    use sumi_proto::screen::Borrow;
    let request = Borrow {
        width: 320,
        height: 200,
        format: FORMAT_32,
        aspect: ASPECT_SQUARE,
    };
    let (n, g) = s.plan_borrow(101, &request).unwrap();
    let ids = BorrowIds {
        control: 200,
        input: 201,
    };
    s.start_borrow(n, ids, g);
}

/// The program of a borrowed screen is behind, not the console's.
#[test]
fn a_borrower_that_lost_input_hears_no_key_before_a_pause() {
    let mut s = attached(false);
    borrowed(&mut s);
    let mut screens = Screens::default();
    screens.drain(&mut s, 201);
    screens.stall(201);
    let at = line(&mut s, 1000, letters(ROOM / 2 + 1));
    screens.act(&mut s);
    let at = line(&mut s, at, [usage::ENTER]);
    assert!(screens.presses(&mut s, 201).is_empty());
    assert_eq!(screens.said.len(), 1, "{:?}", screens.said);
    line(&mut s, at + 500, [4]);
    assert_eq!(screens.presses(&mut s, 201), [4]);
}

/// Eight letters are gone, and Return would run the line without them. The person may be back
/// before `dispd` carries out the first switch.
#[test]
fn what_a_switch_throws_away_is_a_loss_for_the_console() {
    for in_one_pass in [false, true] {
        let (mut s, mut screens) = stalled();
        screens.drain(&mut s, 102);
        let at = line(&mut s, 1000, letters(8));
        if !in_one_pass {
            screens.act(&mut s);
        }
        chord_at(&mut s, at * MS, &[usage::LEFT_SUPER, usage::F1 + 1]);
        stroke(&mut s, at + 10, 5);
        if !in_one_pass {
            assert_eq!(screens.presses(&mut s, 102), [5]);
        }
        chord_at(&mut s, (at + 20) * MS, &[usage::LEFT_SUPER, usage::F1]);
        line(&mut s, at + 30, [6, usage::ENTER]);
        let got = screens.drain(&mut s, 101);
        assert!(got[64..].contains(&Event::Front));
        // The letters that were down are let go, and that is all.
        let keys = inputs(&got);
        assert!(keys.iter().any(|e| e.code == 4));
        assert!(keys.iter().all(|e| e.value == 0), "{keys:?}");
        screens.act(&mut s);
        assert_eq!(screens.said, ["screen 1 input lost"]);
        stroke(&mut s, at + 549, usage::ENTER);
        assert!(screens.presses(&mut s, 101).is_empty(), "499 ms");
        stroke(&mut s, at + 1049, 7);
        assert_eq!(screens.presses(&mut s, 101), [7]);
        assert_eq!(screens.said.len(), 1);
    }
}

#[test]
fn what_a_switch_throws_away_is_a_loss_for_the_desktop() {
    let mut s = desk();
    let at = line(&mut s, 1000, letters(8));
    chord_at(&mut s, at * MS, &[usage::LEFT_SUPER, usage::F1]);
    stroke(&mut s, at + 10, 5);
    let actions = s.take();
    assert!(keys_to(&actions, 101).contains(&(5, 1)));
    let lost = "desktop input lost";
    assert!(actions.contains(&Action::Log(lost.into())));
    chord_at(&mut s, (at + 20) * MS, &[usage::LEFT_SUPER, usage::F1 + 5]);
    s.sent_state();
    line(&mut s, at + 30, [6, usage::ENTER]);
    stroke(&mut s, at + 549, usage::ENTER);
    assert!(shown(&mut s, 101).is_empty());
    stroke(&mut s, at + 1049, 7);
    assert_eq!(shown(&mut s, 101), [7]);
}

/// The person ends a watch by its key while the desktop is behind.
#[test]
fn what_the_end_of_a_watch_throws_away_is_a_loss() {
    use sumi_proto::window::watch::{CAPTURE, Watch};
    for typed in [true, false] {
        let mut s = desk();
        let watch = Watch {
            operation: CAPTURE,
            generation: 2,
            owner: 7,
            target: 8,
        };
        s.begin_watch(55, watch);
        if typed {
            line(&mut s, 1000, [21, 16]);
        }
        let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, usage::ESCAPE];
        chord_at(&mut s, 1040 * MS, &keys);
        assert!(s.watch().is_none());
        s.sent_state();
        stroke(&mut s, 1050, usage::ENTER);
        assert_eq!(shown(&mut s, 101).is_empty(), typed);
    }
}

/// A key held down types with every repeat.
#[test]
fn repeats_that_a_switch_throws_away_are_a_loss() {
    let mut s = desk();
    press(&mut s, 1000, 4);
    assert_eq!(shown(&mut s, 101), [4]);
    for at in (1500..1600).step_by(30) {
        event(&mut s, at, input::KEY, 4, 2);
    }
    release(&mut s, 1600, 4);
    chord_at(&mut s, 1610 * MS, &[usage::LEFT_SUPER, usage::F1]);
    chord_at(&mut s, 1620 * MS, &[usage::LEFT_SUPER, usage::F1 + 5]);
    s.sent_state();
    stroke(&mut s, 1630, usage::ENTER);
    assert!(shown(&mut s, 101).is_empty());
}

/// What typed nothing is no loss: the mouse, and the modifier that begins the switch itself.
#[test]
fn a_switch_that_throws_no_letter_away_costs_no_pause() {
    for front in [1, DESKTOP] {
        let (mut s, mut screens) = stalled();
        s.register_desktop().unwrap();
        s.switch(front, 0);
        s.sent_state();
        event(&mut s, 1000, input::REL, 0, 1);
        event(&mut s, 1000, input::BUTTON, 1, 1);
        event(&mut s, 1000, input::BUTTON, 1, 0);
        screens.act(&mut s);
        chord_at(&mut s, 1001 * MS, &[usage::LEFT_SUPER, usage::F1 + 1]);
        screens.act(&mut s);
        let back = usage::F1 + u16::from(front) - 1;
        chord_at(&mut s, 1003 * MS, &[usage::LEFT_SUPER, back]);
        screens.drain(&mut s, 101);
        s.sent_state();
        stroke(&mut s, 1004, 6);
        assert_eq!(s.front(), front);
        let got = match front {
            1 => screens.presses(&mut s, 101),
            _ => shown(&mut s, 101),
        };
        assert_eq!(got, [6]);
        assert!(screens.said.is_empty(), "{:?}", screens.said);
    }
}

/// A game that is behind must not get, on the way back, what was typed before the switch.
#[test]
fn a_switch_empties_the_room_of_a_borrower_too() {
    for typed in [true, false] {
        let mut s = attached(false);
        borrowed(&mut s);
        let mut screens = Screens::default();
        screens.drain(&mut s, 201);
        screens.stall(201);
        if typed {
            line(&mut s, 1000, letters(8));
        } else {
            event(&mut s, 1000, input::REL, 2, 1);
        }
        screens.act(&mut s);
        chord_at(&mut s, 1200 * MS, &[usage::LEFT_SUPER, usage::F1 + 1]);
        screens.act(&mut s);
        assert!(screens.read(200).contains(&Event::Lost));
        chord_at(&mut s, 1210 * MS, &[usage::LEFT_SUPER, usage::F1]);
        line(&mut s, 1220, [usage::ENTER]);
        let got = inputs(&screens.drain(&mut s, 201));
        assert!(got.iter().all(|e| e.kind == input::KEY), "{got:?}");
        assert!(got.iter().any(|e| e.code == usage::LEFT_SUPER));
        let presses = got.iter().filter(|e| e.value == 1).count();
        assert_eq!(presses, usize::from(!typed));
        screens.act(&mut s);
        let lost = "screen 1 input lost";
        let said: &[&str] = if typed { &[lost] } else { &[] };
        assert_eq!(screens.said, said);
        stroke(&mut s, 1720, 7);
        assert_eq!(screens.presses(&mut s, 201), [7]);
    }
}

/// The wheel alone filled the room, so no release is left to tell of the loss.
#[test]
fn a_key_in_the_pass_of_a_loss_goes_with_it() {
    let (mut s, mut screens) = stalled();
    for _ in 0..ROOM + MAX_INPUTS {
        event(&mut s, 1000, input::REL, 2, 1);
    }
    // In a message of its own.
    stroke(&mut s, 1001, usage::ENTER);
    assert!(screens.presses(&mut s, 101).is_empty());
    screens.act(&mut s);
    assert_eq!(screens.said, ["screen 1 input lost"]);
}

/// A key that hangs, with or without its repeats, is no line that goes on.
#[test]
fn a_hanging_letter_does_not_silence_a_screen() {
    for (screen, repeats) in [(1, false), (1, true), (DESKTOP, false), (DESKTOP, true)] {
        for (after, counts) in [(9_999, false), (10_000, true)] {
            let mut s = desk();
            s.switch(screen, 0);
            s.sent_state();
            press(&mut s, 1000, 4);
            s.device_closed(true, 1100 * MS);
            // The last repeat that counts comes half a second before.
            for at in (1400..10_500).step_by(100).filter(|_| repeats) {
                event(&mut s, at, input::KEY, 4, 2);
            }
            s.take();
            s.sent_state();
            stroke(&mut s, 1000 + after, 5);
            let expected: &[u16] = if counts { &[5] } else { &[] };
            assert_eq!(shown(&mut s, 101), expected, "{screen} {repeats} {after}");
            // It goes on for ever, and so does the person.
            for at in (11_000..13_000).step_by(100).filter(|_| repeats) {
                event(&mut s, at, input::KEY, 4, 2);
            }
            stroke(&mut s, 13_000, usage::ENTER);
            assert_eq!(shown(&mut s, 101), [usage::ENTER]);
        }
    }
}

/// Backspace is down for 12 seconds, and the screen heard only the first two of them. The
/// person lets go and presses Return at once.
#[test]
fn letting_go_of_a_hanging_letter_begins_the_wait_anew() {
    for screen in [1, DESKTOP] {
        for (after, counts) in [(40, false), (499, false), (500, true)] {
            let mut s = desk();
            s.switch(screen, 0);
            s.sent_state();
            press(&mut s, 1000, usage::BACKSPACE);
            for at in (1400..13_000).step_by(100) {
                if at == 3000 {
                    s.device_closed(true, at * MS);
                }
                event(&mut s, at, input::KEY, usage::BACKSPACE, 2);
            }
            s.take();
            s.sent_state();
            shown(&mut s, 101);
            release(&mut s, 13_000, usage::BACKSPACE);
            stroke(&mut s, 13_000 + after, usage::ENTER);
            let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
            assert_eq!(shown(&mut s, 101), expected, "{screen} {after}");
        }
    }
}

/// Its repeats alone fill the room of a console, after 34 seconds.
#[test]
fn a_letter_that_filled_the_room_is_let_go() {
    for (after, counts) in [(40, false), (499, false), (500, true)] {
        let (mut s, mut screens) = stalled();
        press(&mut s, 1000, usage::BACKSPACE);
        let mut at = 1400;
        while screens.said.is_empty() && at < 40_000 {
            event(&mut s, at, input::KEY, usage::BACKSPACE, 2);
            screens.act(&mut s);
            at += 33;
        }
        assert!((34_000..36_000).contains(&at), "{at}");
        screens.drain(&mut s, 101);
        release(&mut s, at + 1000, usage::BACKSPACE);
        stroke(&mut s, at + 1000 + after, usage::ENTER);
        let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
        assert_eq!(screens.presses(&mut s, 101), expected, "{after}");
    }
}

/// Only the press and the repeats of any other key type something.
#[test]
fn letting_go_of_a_letter_in_time_begins_no_new_wait() {
    for screen in [1, DESKTOP] {
        let mut s = desk();
        s.switch(screen, 0);
        s.sent_state();
        s.device_closed(true, 900 * MS);
        s.take();
        s.sent_state();
        press(&mut s, 1000, 4);
        release(&mut s, 1390, 4);
        stroke(&mut s, 1500, 5);
        assert_eq!(shown(&mut s, 101), [5]);
    }
}

/// With Ctrl down, a letter is a command. The screen was not told of Ctrl, so it hears
/// nothing for as long as it takes.
#[test]
fn a_hanging_modifier_keeps_a_screen_silent() {
    for screen in [1, DESKTOP] {
        let mut s = desk();
        s.switch(screen, 0);
        s.sent_state();
        press(&mut s, 1000, usage::LEFT_CTRL);
        s.device_closed(true, 1100 * MS);
        s.take();
        s.sent_state();
        stroke(&mut s, 60_000, 6);
        assert!(shown(&mut s, 101).is_empty());
        release(&mut s, 60_100, usage::LEFT_CTRL);
        stroke(&mut s, 60_500, 6);
        assert_eq!(shown(&mut s, 101), [6]);
    }
}

/// After a lost keyboard `dispd` hears of Shift only by its repeats.
#[test]
fn a_modifier_that_repeats_keeps_a_screen_silent() {
    let mut s = desk();
    press(&mut s, 0, usage::LEFT_SHIFT);
    s.reset_reader(false);
    s.sent_state();
    for at in (500..20_000).step_by(100) {
        event(&mut s, at, input::KEY, usage::LEFT_SHIFT, 2);
    }
    stroke(&mut s, 20_000, 4);
    assert!(shown(&mut s, 101).is_empty());
}

/// Its release was lost, and a new press tells that it was up.
#[test]
fn a_lost_release_does_not_silence_a_screen() {
    let mut s = desk();
    press(&mut s, 1000, 4);
    s.device_closed(true, 1100 * MS);
    s.sent_state();
    stroke(&mut s, 2000, 4);
    assert_eq!(shown(&mut s, 101), [4]);
}

/// Another program's end, where the person is not.
#[test]
fn a_program_that_ends_behind_costs_the_front_no_pause() {
    let mut s = attached(false);
    s.switch(1, 0);
    s.take();
    stroke(&mut s, 1000, 4);
    assert_eq!(s.detach(102), Some(2));
    stroke(&mut s, 1001, 5);
    assert_eq!(shown(&mut s, 101), [4, 5]);
}

/// The person goes away from a review by a key. That cancels it, and is no answer to miss.
#[test]
fn a_switch_cancels_a_review_and_costs_no_pause() {
    let mut s = desk();
    s.review(snow(), (9, 18)).unwrap();
    s.review_view().unwrap().arm(1000 * MS);
    chord_at(&mut s, 1001 * MS, &[usage::LEFT_SUPER, usage::F1]);
    assert!(!s.reviewing());
    stroke(&mut s, 1002, 4);
    let actions = s.take();
    let cancelled = |a: &Action| {
        let choice = sumi_proto::app::consent::Choice::Cancel;
        matches!(a, Action::Consent { choice: c, .. } if *c == choice)
    };
    assert_eq!(actions.iter().filter(|a| cancelled(a)).count(), 1);
    assert!(keys_to(&actions, 101).contains(&(4, 1)));
    chord_at(&mut s, 1003 * MS, &[usage::LEFT_SUPER, usage::F1 + 5]);
    s.sent_state();
    stroke(&mut s, 1004, 5);
    assert_eq!(shown(&mut s, 101), [5]);
}

/// A key that no screen heard in the pause has no release there either.
#[test]
fn a_dropped_key_has_no_release() {
    for screen in [1, DESKTOP] {
        let mut s = desk();
        s.switch(screen, 0);
        s.sent_state();
        s.device_closed(true, 1000 * MS);
        s.take();
        s.sent_state();
        press(&mut s, 1100, 4);
        event(&mut s, 1700, input::KEY, 4, 2);
        release(&mut s, 1800, 4);
        let got = match screen {
            1 => keys_to(&s.take(), 101),
            _ => {
                let mut wire = Wire::default();
                wire.drain(&mut s);
                wire.keys()
            }
        };
        assert!(got.is_empty(), "{got:?}");
    }
}

#[test]
fn a_moving_mouse_does_not_fill_a_consoles_room() {
    let (mut s, mut screens) = stalled();
    for i in 0..5000 {
        event(&mut s, i, input::REL, (i % 2) as u16, 1);
        screens.act(&mut s);
    }
    stroke(&mut s, 5000, 4);
    let got = inputs(&screens.drain(&mut s, 101));
    let by: i32 = got
        .iter()
        .filter(|e| e.kind == input::REL)
        .map(|e| e.value)
        .sum();
    assert_eq!(by, 5000);
    assert_eq!(
        (got.last().unwrap().code, got.last().unwrap().value),
        (4, 0)
    );
    assert!(screens.said.is_empty());
}

/// The keyboard, the mouse or the output is lost on a console, in the middle of a line.
#[test]
fn a_lost_device_on_a_console_ends_with_a_pause_too() {
    let losses: [fn(&mut State); 4] = [
        |s| {
            s.device_closed(false, 1100 * MS);
            s.device_opened(false, 1100 * MS);
        },
        |s| s.device_closed(true, 1100 * MS),
        |s| {
            s.clock(1100 * MS);
            s.reset_reader(false);
        },
        |s| {
            s.clock(1100 * MS);
            s.output_lost();
            assert!(s.output_restored());
            s.replacement_painted();
            assert!(s.replacement_displayed(1100 * MS));
        },
    ];
    for lose in losses {
        let mut s = attached(false);
        let mut screens = Screens::default();
        // 600 ms before the loss, so that is no pause after it.
        line(&mut s, 500, [4]);
        lose(&mut s);
        s.switch(1, 1100 * MS);
        screens.drain(&mut s, 101);
        stroke(&mut s, 1101, usage::ENTER);
        assert!(screens.presses(&mut s, 101).is_empty());
        stroke(&mut s, 1601, 5);
        assert_eq!(screens.presses(&mut s, 101), [5]);
    }
}

/// What is on the screen now, with the keys for it.
pub(super) fn shown(s: &mut State, conn: u64) -> Vec<u16> {
    if s.front() == DESKTOP {
        let mut wire = Wire::default();
        wire.drain(s);
        wire.presses()
    } else {
        Screens::default().presses(s, conn)
    }
}

/// A prompt that is withdrawn in the middle of a password. The time counts from there: the
/// person may have thought about the next letter for a while.
#[test]
fn the_rest_of_a_password_does_not_go_to_what_was_behind_the_prompt() {
    for screen in [1, DESKTOP] {
        let mut s = desk();
        s.switch(screen, 0);
        s.sent_state();
        s.prompt(9, &[0; 16], asked());
        s.take();
        line(&mut s, 1000, [4, 5]);
        s.clock(1900 * MS);
        s.prompt_gone(9);
        line(&mut s, 1901, [6, usage::ENTER]);
        assert!(shown(&mut s, 101).is_empty(), "screen {screen}");
        stroke(&mut s, 2420, usage::ENTER);
        assert!(shown(&mut s, 101).is_empty(), "499 ms");
        stroke(&mut s, 2920, 7);
        assert_eq!(shown(&mut s, 101), [7]);
    }
}

/// What the person closed is closed, and the next key is for the window.
#[test]
fn a_prompt_closed_by_a_key_costs_no_pause() {
    for screen in [1, DESKTOP] {
        for close in [usage::ESCAPE, usage::ENTER] {
            let mut s = desk();
            s.switch(screen, 0);
            s.sent_state();
            s.prompt(9, &[0; 16], asked());
            line(&mut s, 1000, [4, close, 6]);
            assert_eq!(shown(&mut s, 101), [6]);
        }
    }
}

/// The next prompt was waiting behind the one that went. It must not be answered either.
#[test]
fn the_rest_of_a_password_does_not_answer_the_next_prompt() {
    let mut s = desk();
    s.prompt(9, &[0; 16], asked());
    s.prompt(10, &[0; 16], asked());
    line(&mut s, 1000, [4, 5]);
    s.prompt_gone(9);
    line(&mut s, 1040, [6, usage::ENTER]);
    assert!(s.boxed(DESKTOP));
    assert_eq!(s.shown_box(DESKTOP).unwrap().typed, 0);
    line(&mut s, 2000, [7]);
    assert_eq!(s.shown_box(DESKTOP).unwrap().typed, 1);
}

/// One that nobody saw goes without any harm: a prompt behind the shown one, or on a screen
/// that is not in front.
#[test]
fn a_prompt_that_was_not_shown_costs_no_pause() {
    let mut s = desk();
    s.prompt(9, &[0; 16], asked());
    s.prompt(10, &[0; 16], asked());
    s.prompt_gone(10);
    line(&mut s, 1000, [usage::ESCAPE, 4]);
    assert_eq!(shown(&mut s, 101), [4]);
    s.prompt(11, &[0; 16], asked());
    s.switch(1, 0);
    s.prompt_gone(11);
    line(&mut s, 1100, [5]);
    assert_eq!(shown(&mut s, 101), [5]);
}

/// The review runs out of time, or its caller goes.
#[test]
fn a_review_that_goes_by_itself_ends_with_a_pause() {
    let ends: [fn(&mut State); 3] = [State::cancel_review, State::review_caller_gone, |s| {
        stroke(s, 1500, usage::ESCAPE)
    }];
    for (end, by_person) in ends.into_iter().zip([false, false, true]) {
        let mut s = desk();
        s.review(snow(), (9, 18)).unwrap();
        s.review_view().unwrap().arm(1);
        s.clock(1500 * MS);
        end(&mut s);
        assert!(!s.reviewing());
        line(&mut s, 1501, [4, usage::ENTER]);
        let expected: &[u16] = if by_person { &[4, usage::ENTER] } else { &[] };
        assert_eq!(shown(&mut s, 101), expected);
        line(&mut s, 2100, [5]);
        assert_eq!(shown(&mut s, 101), [5]);
    }
}

/// `cancel_review` is called at any time, also when there is none.
#[test]
fn no_review_to_cancel_costs_no_pause() {
    let mut s = desk();
    s.cancel_review();
    stroke(&mut s, 0, 4);
    assert_eq!(shown(&mut s, 101), [4]);
}

/// `windowd` dies, or takes nothing for ten seconds, in the middle of a line. A console
/// comes to the front, and it must not run the rest.
#[test]
fn the_rest_of_a_line_for_a_lost_desktop_does_not_run_on_a_console() {
    let mut s = desk();
    s.take();
    line(&mut s, 1000, [21, 16, 0x2c]);
    s.clock(1900 * MS);
    s.retire_desktop();
    assert_eq!(s.front(), 1);
    line(&mut s, 1901, [4, usage::ENTER]);
    assert!(shown(&mut s, 101).is_empty());
    line(&mut s, 2421, [5, usage::ENTER]);
    assert_eq!(shown(&mut s, 101), [5, usage::ENTER]);
}

/// The person had gone to a console before.
#[test]
fn a_desktop_lost_behind_a_console_costs_no_pause() {
    let mut s = desk();
    s.switch(1, 0);
    s.retire_desktop();
    stroke(&mut s, 0, 4);
    assert_eq!(shown(&mut s, 101), [4]);
}

/// The next desktop does not wait for the loss of the one before.
#[test]
fn a_new_desktop_begins_without_a_pause() {
    let mut s = desk();
    s.device_closed(true, 0);
    s.retire_desktop();
    s.register_desktop().unwrap();
    s.switch(DESKTOP, 0);
    s.sent_state();
    stroke(&mut s, 0, 4);
    assert_eq!(shown(&mut s, 101), [4]);
}

/// A console's program ends in the middle of a line, and the next one takes its place.
#[test]
fn a_new_program_on_a_console_gets_no_line_without_its_beginning() {
    for paused in [false, true] {
        let mut s = attached(false);
        line(&mut s, 1000, [21, 16]);
        assert_eq!(s.detach(101), Some(1));
        let mut at = 1040;
        if paused {
            // Then a whole line begins, but nobody is there to take it.
            at = line(&mut s, 2000, [21, 16, 4]);
        }
        assert_eq!(s.attach(201, 1, ticket(9)), OK);
        at = line(&mut s, at, [5, usage::ENTER]);
        assert!(shown(&mut s, 201).is_empty());
        line(&mut s, at + 480, [6]);
        assert_eq!(shown(&mut s, 201), [6]);
    }
}

/// The picture under a prompt is not on the screen yet, so a key goes nowhere. If the
/// person closed the prompt and types on, the line has lost its beginning.
#[test]
fn a_line_begun_before_the_window_is_seen_again_does_not_run() {
    for screen in [1, DESKTOP] {
        let mut s = desk();
        s.switch(screen, 0);
        s.sent_state();
        s.require_visible_prompt();
        s.prompt(9, &[0; 16], asked());
        s.take();
        assert!(s.prompt_displayed(9, 500 * MS));
        let at = line(&mut s, 1000, [usage::ESCAPE, 21]);
        s.replacement_painted();
        assert!(s.replacement_displayed((at - 1) * MS));
        let at = line(&mut s, at, [16, usage::ENTER]);
        assert!(shown(&mut s, 101).is_empty());
        line(&mut s, at + 480, [4]);
        assert_eq!(shown(&mut s, 101), [4]);
    }
}

/// The same for Super and Ctrl. The screen was not told that they are down, so it would not
/// hear of their end either: a switcher that Super+Tab opens would stay open.
#[test]
fn no_chord_goes_without_its_modifier_after_a_box() {
    for screen in [1, DESKTOP] {
        for modifier in [usage::LEFT_SUPER, usage::LEFT_CTRL] {
            for at in [1030, 1700] {
                let mut s = desk();
                s.switch(screen, 0);
                s.sent_state();
                s.require_visible_prompt();
                s.prompt(9, &[0; 16], asked());
                s.take();
                assert!(s.prompt_displayed(9, 400 * MS));
                stroke(&mut s, 1000, usage::ESCAPE);
                press(&mut s, 1010, modifier);
                s.replacement_painted();
                assert!(s.replacement_displayed(1020 * MS));
                stroke(&mut s, at, usage::TAB);
                assert!(shown(&mut s, 101).is_empty(), "{screen} {modifier} {at}");
                release(&mut s, at + 10, modifier);
                stroke(&mut s, at + 510, usage::TAB);
                assert_eq!(shown(&mut s, 101), [usage::TAB]);
            }
        }
    }
}

/// Shift alone types nothing, so the next program lacks nothing.
#[test]
fn a_modifier_on_a_console_without_a_program_costs_no_pause() {
    for (code, counts) in [(usage::LEFT_SHIFT, true), (5, false)] {
        let mut s = state(false);
        s.switch(3, 0);
        stroke(&mut s, 1000, code);
        assert_eq!(s.attach(201, 3, ticket(9)), OK);
        stroke(&mut s, 1010, 4);
        assert_eq!(!shown(&mut s, 201).is_empty(), counts, "{code}");
    }
}

/// A pause belongs to one screen. A person who went to another by a key types there at once.
#[test]
fn a_pause_on_one_screen_does_not_hold_another() {
    let mut s = desk();
    s.device_closed(true, 1000 * MS);
    chord_at(&mut s, 1001 * MS, &[usage::LEFT_SUPER, usage::F1]);
    stroke(&mut s, 1002, 4);
    assert_eq!(shown(&mut s, 101), [4]);
    chord_at(&mut s, 1003 * MS, &[usage::LEFT_SUPER, usage::F6]);
    s.sent_state();
    stroke(&mut s, 1004, usage::ENTER);
    assert!(shown(&mut s, 101).is_empty());
}

/// The line on a screen that lost a part of it cannot be looked at from another one. So the
/// time counts from when the person is back, whatever they did there.
#[test]
fn the_wait_begins_anew_when_the_person_is_back() {
    for (screen, key) in [(1, usage::F1), (DESKTOP, usage::F6)] {
        for (after, counts) in [(20, false), (499, false), (500, true)] {
            let mut s = desk();
            s.switch(screen, 0);
            s.sent_state();
            s.device_closed(true, 1000 * MS);
            chord_at(&mut s, 1001 * MS, &[usage::LEFT_SUPER, usage::F1 + 1]);
            s.take();
            // After a rest of more than half a second there too.
            stroke(&mut s, 1002, 4);
            stroke(&mut s, 1600, 5);
            assert_eq!(shown(&mut s, 102), [4, 5]);
            chord_at(&mut s, 2500 * MS, &[usage::LEFT_SUPER, key]);
            assert_eq!(s.front(), screen);
            s.sent_state();
            stroke(&mut s, 2500 + after, usage::ENTER);
            let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
            assert_eq!(shown(&mut s, 101), expected, "{screen} {after}");
        }
    }
}

/// `dispd` changes the screen itself, or is late with what a key asked for.
#[test]
fn the_wait_begins_anew_however_the_screen_comes_back() {
    for screen in [1, DESKTOP] {
        for (after, counts) in [(499, false), (500, true)] {
            for (clock, time) in [(0, 5000), (5000, 0), (5000, 4000)] {
                let mut s = desk();
                s.switch(screen, 0);
                s.sent_state();
                s.device_closed(true, 1000 * MS);
                s.switch(2, 1001 * MS);
                s.clock(clock * MS);
                s.switch(screen, time * MS);
                s.take();
                s.sent_state();
                stroke(&mut s, 5000 + after, usage::ENTER);
                let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
                assert_eq!(shown(&mut s, 101), expected, "{screen} {after}");
            }
        }
    }
}

/// The time is asked for before anything that can go by itself is looked at. The program
/// runs only on Sumi, so this reads its text.
#[test]
fn what_goes_by_itself_goes_now() {
    let after = |text: &str, first: &str, then: &str| {
        let (_, rest) = text.split_once(then).unwrap();
        assert!(!rest.contains(then), "{then}");
        let before = &text[..text.len() - rest.len() - then.len()];
        let at = before.rfind(first).unwrap();
        assert!(before[at..].lines().count() < 6, "{then}");
    };
    let clock = "state.clock(clock_get());";
    let program = include_str!("../../../program.rs");
    after(program, clock, "d.state.cancel_review();");
    after(program, clock, "if server.owns(packet.key) {");
    let desktop = include_str!("../../../program/desktop.rs");
    after(desktop, clock, "self.state.retire_desktop();");
}
