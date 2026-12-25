//! What was typed and clicked for the desktop while `windowd` is behind.
use super::*;
use crate::seat::Presentation;
use sumi_proto::window::{SeatInput, SeatState};

/// The events that may wait, by the ruling and not by the constant.
const ROOM: usize = 1024;
const MS: u64 = 1_000_000;
const L: u16 = 0x0f;

mod boxes;
mod screens;
mod walk;

/// `windowd`'s end: the messages that its channel still takes, and what came.
#[derive(Default)]
struct Wire {
    room: usize,
    got: Vec<Got>,
}
#[derive(Debug, PartialEq)]
enum Got {
    State(SeatState),
    Input(SeatInput),
}

impl Wire {
    fn flush(&mut self, s: &mut State) -> Result<(), &'static str> {
        let mut buf = [0; 2048];
        Presentation::default().flush(
            s,
            &mut buf,
            |b| {
                if self.room == 0 {
                    return Err("full");
                }
                self.room -= 1;
                self.got.push(match SeatState::decode(b) {
                    Ok(state) => Got::State(state),
                    Err(_) => Got::Input(SeatInput::decode(b).unwrap()),
                });
                Ok(())
            },
            || "bad",
        )
    }
    /// Everything that is left goes out.
    fn drain(&mut self, s: &mut State) {
        self.room = usize::MAX;
        self.flush(s).unwrap();
    }
    fn batches(&self) -> Vec<&SeatInput> {
        self.got
            .iter()
            .filter_map(|g| match g {
                Got::Input(i) => Some(i),
                Got::State(_) => None,
            })
            .collect()
    }
    fn events(&self) -> Vec<ScreenInput> {
        self.batches()
            .iter()
            .flat_map(|b| b.input.events.clone())
            .collect()
    }
    fn keys(&self) -> Vec<(u16, i32)> {
        self.events()
            .iter()
            .filter(|e| e.kind == input::KEY)
            .map(|e| (e.code, e.value))
            .collect()
    }
    fn presses(&self) -> Vec<u16> {
        let keys = self.keys();
        keys.iter().filter(|k| k.1 == 1).map(|k| k.0).collect()
    }
}

fn snow() -> sumi_proto::app::consent::Review<'static> {
    sumi_proto::app::consent::Review {
        token: sumi_proto::app::consent::Token {
            session: 1,
            number: 1,
        },
        rights: 0,
        system: false,
        code: [1; 32],
        name: "Snow",
        id: "org.sumi.snow",
        explanation: "check",
    }
}
fn asked() -> Asked {
    Asked {
        program: "test".into(),
        user: "guest".into(),
        action: "check".into(),
    }
}
/// The desktop is in front and knows it.
fn desk() -> State {
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(DESKTOP, 0);
    s.sent_state();
    s.take();
    s
}
fn event(s: &mut State, at: u64, kind: u16, code: u16, value: i32) {
    s.input(&InputEvent {
        time_ns: at * MS,
        kind,
        code,
        value,
    })
}
fn press(s: &mut State, at: u64, code: u16) {
    event(s, at, input::KEY, code, 1)
}
fn release(s: &mut State, at: u64, code: u16) {
    event(s, at, input::KEY, code, 0)
}
fn stroke(s: &mut State, at: u64, code: u16) {
    press(s, at, code);
    release(s, at, code);
}
/// Types `codes`, 20 ms apart, and gives the time after them.
fn line(s: &mut State, mut at: u64, codes: impl IntoIterator<Item = u16>) -> u64 {
    for code in codes {
        stroke(s, at, code);
        at += 20;
    }
    at
}
/// `n` letters, all sorts of them.
fn letters(n: usize) -> impl Iterator<Item = u16> + Clone {
    (0..n).map(|i| 4 + (i % 26) as u16)
}
fn epoch(s: &State) -> u64 {
    s.desktop_state().unwrap().epoch
}
fn logged(s: &mut State) -> Vec<String> {
    let actions = s.take();
    let lines = actions.into_iter().filter_map(|a| match a {
        Action::Log(line) => Some(line),
        _ => None,
    });
    lines.collect()
}
/// One more than can wait, so all of it is lost.
fn overflow(s: &mut State, at: u64) -> u64 {
    let before = epoch(s);
    let at = line(s, at, letters(ROOM / 2 + 1));
    assert!(epoch(s) > before, "nothing was lost");
    at
}

/// The boot at load 80: 64 events wait, and the rest of the line and Return follow.
#[test]
fn a_line_typed_while_the_compositor_is_behind_arrives_whole() {
    let mut s = desk();
    let mut wire = Wire::default();
    let before = epoch(&s);
    let typed: Vec<u16> = letters(32 + 22).chain([usage::ENTER]).collect();
    let at = line(&mut s, 0, typed[..32].iter().copied());
    assert!(wire.flush(&mut s).is_err());
    line(&mut s, at, typed[32..].iter().copied());
    assert!(wire.flush(&mut s).is_err());
    wire.drain(&mut s);
    assert_eq!(wire.presses(), typed);
    assert_eq!(wire.keys().len(), 2 * typed.len());
    assert_eq!(epoch(&s), before);
    assert!(wire.batches().iter().all(|b| b.epoch == before));
}

#[test]
fn a_full_channel_that_gets_room_again_loses_and_repeats_nothing() {
    let mut s = desk();
    let mut wire = Wire::default();
    let mut at = 0;
    let mut typed = vec![];
    for round in 0..40 {
        let codes: Vec<u16> = letters(round % 13 + 5).collect();
        at = line(&mut s, at, codes.iter().copied());
        typed.extend(codes);
        // Room for no message, for one or for two at a time.
        wire.room = round % 3;
        let _ = wire.flush(&mut s);
    }
    wire.drain(&mut s);
    assert_eq!(wire.presses(), typed);
    let times: Vec<u64> = wire.events().iter().map(|e| e.time_ns).collect();
    assert!(times.is_sorted());
}

#[test]
fn as_many_events_wait_as_there_is_room_and_go_in_parts() {
    let mut s = desk();
    let mut wire = Wire::default();
    let before = epoch(&s);
    line(&mut s, 0, letters(ROOM / 2));
    assert_eq!(epoch(&s), before);
    wire.drain(&mut s);
    let sizes: Vec<usize> = wire
        .batches()
        .iter()
        .map(|b| b.input.events.len())
        .collect();
    assert_eq!(sizes, [MAX_INPUTS; ROOM / MAX_INPUTS]);
    assert!(wire.presses().into_iter().eq(letters(ROOM / 2)));
    assert!(logged(&mut s).is_empty());

    // One event more than a message holds.
    let mut wire = Wire::default();
    line(&mut s, 20_000, letters(MAX_INPUTS / 2));
    press(&mut s, 30_000, 4);
    wire.drain(&mut s);
    let sizes: Vec<usize> = wire
        .batches()
        .iter()
        .map(|b| b.input.events.len())
        .collect();
    assert_eq!(sizes, [MAX_INPUTS, 1]);
}

#[test]
fn one_event_too_many_begins_a_new_epoch_and_is_told_once() {
    let mut s = desk();
    let mut wire = Wire::default();
    let before = epoch(&s);
    let at = line(&mut s, 0, letters(ROOM / 2));
    press(&mut s, at, 4);
    assert_eq!(epoch(&s), before + 1);
    line(&mut s, at, letters(9));
    wire.drain(&mut s);
    // The reset, and nothing from before it or right behind it.
    assert_eq!(wire.got.len(), 1);
    assert!(matches!(&wire.got[0], Got::State(state) if state.epoch == before + 1));
    // Not how many: that could be the length of a password.
    assert_eq!(logged(&mut s), ["desktop input lost"]);
    // Another loss before the pause is told as well.
    for i in 0..=ROOM {
        event(&mut s, at, input::REL, 2, 1 - 2 * (i % 2) as i32);
    }
    assert_eq!(logged(&mut s).len(), 1);
}

#[test]
fn the_end_of_a_line_never_runs_its_beginning() {
    let mut s = desk();
    let mut wire = Wire::default();
    // The beginning has gone out.
    let mut at = line(&mut s, 0, letters(8));
    wire.drain(&mut s);
    at = overflow(&mut s, at);
    at = line(&mut s, at, letters(30));
    stroke(&mut s, at, usage::ENTER);
    wire.drain(&mut s);
    assert_eq!(wire.presses().len(), 8);
    // Return goes through after a pause.
    stroke(&mut s, at + 500, usage::ENTER);
    wire.drain(&mut s);
    assert_eq!(wire.keys()[16..], [(usage::ENTER, 1), (usage::ENTER, 0)]);
}

#[test]
fn a_loss_ends_only_with_a_pause_of_half_a_second() {
    let mut s = desk();
    let mut wire = Wire::default();
    // The time of the last press.
    let mut at = overflow(&mut s, 0) - 20;
    // Keys that keep coming make it longer, however long it takes.
    for _ in 0..40 {
        at += 499;
        stroke(&mut s, at, 4);
    }
    // So does a key that repeats: it is still pressed.
    press(&mut s, at + 400, usage::BACKSPACE);
    for i in 1..30 {
        event(&mut s, at + 400 + 100 * i, input::KEY, usage::BACKSPACE, 2);
    }
    at += 400 + 100 * 29;
    release(&mut s, at, usage::BACKSPACE);
    stroke(&mut s, at + 499, usage::ENTER);
    at += 499;
    wire.drain(&mut s);
    assert!(wire.events().is_empty());
    // From the last press, and not from its release.
    stroke(&mut s, at + 500, 5);
    stroke(&mut s, at + 501, 6);
    wire.drain(&mut s);
    assert_eq!(wire.keys(), [(5, 1), (5, 0), (6, 1), (6, 0)]);
}

#[test]
fn a_repeat_of_a_key_from_before_the_loss_is_no_pause() {
    let mut s = desk();
    let mut wire = Wire::default();
    press(&mut s, 0, usage::BACKSPACE);
    wire.drain(&mut s);
    let at = 100;
    s.device_closed(true, at * MS);
    event(&mut s, at + 600, input::KEY, usage::BACKSPACE, 2);
    release(&mut s, at + 700, usage::BACKSPACE);
    stroke(&mut s, at + 800, usage::ENTER);
    wire.drain(&mut s);
    assert_eq!(wire.keys(), [(usage::BACKSPACE, 1)]);
}

/// `windowd` would not hear of the end of a chord whose beginning it was not told.
#[test]
fn a_key_held_since_the_loss_keeps_later_ones_back() {
    let mut s = desk();
    let mut wire = Wire::default();
    let at = overflow(&mut s, 0);
    press(&mut s, at, usage::LEFT_SUPER);
    stroke(&mut s, at + 900, usage::TAB);
    release(&mut s, at + 1000, usage::LEFT_SUPER);
    wire.drain(&mut s);
    assert!(wire.events().is_empty());
    press(&mut s, at + 1400, usage::LEFT_SUPER);
    stroke(&mut s, at + 1410, usage::TAB);
    release(&mut s, at + 1420, usage::LEFT_SUPER);
    wire.drain(&mut s);
    assert_eq!(
        wire.keys(),
        [
            (usage::LEFT_SUPER, 1),
            (usage::TAB, 1),
            (usage::TAB, 0),
            (usage::LEFT_SUPER, 0)
        ]
    );
}

#[test]
fn no_release_goes_alone_around_a_loss() {
    let mut s = desk();
    let mut wire = Wire::default();
    // Its press has gone out, and the loss takes its release.
    press(&mut s, 0, 40);
    event(&mut s, 0, input::BUTTON, 1, 1);
    wire.drain(&mut s);
    wire.got.clear();
    // Its press is lost with the room.
    press(&mut s, 0, 41);
    event(&mut s, 0, input::BUTTON, 2, 1);
    let at = overflow(&mut s, 0);
    // Its press comes too early after the loss.
    press(&mut s, at, 42);
    for code in 40..=42 {
        event(&mut s, at + 600, input::KEY, code, 2);
        release(&mut s, at + 600, code);
    }
    for button in [1, 2] {
        event(&mut s, at + 600, input::BUTTON, button, 0);
    }
    wire.drain(&mut s);
    assert!(wire.events().is_empty(), "{:?}", wire.events());
    // The press that is one too many has no release either.
    let at = line(&mut s, at + 2000, letters(ROOM / 2));
    press(&mut s, at, 43);
    release(&mut s, at + 600, 43);
    wire.drain(&mut s);
    assert!(wire.events().is_empty(), "{:?}", wire.events());
}

#[test]
fn a_click_goes_through_right_after_a_loss() {
    let mut s = desk();
    let mut wire = Wire::default();
    let at = overflow(&mut s, 0);
    event(&mut s, at, input::REL, 0, 3);
    event(&mut s, at, input::BUTTON, 1, 1);
    event(&mut s, at, input::BUTTON, 1, 0);
    assert!(s.take_input().is_none(), "ahead of the reset");
    wire.drain(&mut s);
    let got: Vec<_> = wire.events().iter().map(|e| (e.kind, e.value)).collect();
    assert_eq!(
        got,
        [(input::REL, 3), (input::BUTTON, 1), (input::BUTTON, 0)]
    );
}

#[test]
fn a_new_epoch_takes_what_has_not_gone_out() {
    let mut s = desk();
    let mut wire = Wire {
        room: 2,
        ..Default::default()
    };
    let old = epoch(&s);
    line(&mut s, 0, letters(100));
    assert!(wire.flush(&mut s).is_err());
    assert_eq!(wire.events().len(), 2 * MAX_INPUTS);
    s.switch(1, 0);
    s.switch(DESKTOP, 0);
    stroke(&mut s, 5000, usage::ENTER);
    wire.drain(&mut s);
    // The reset comes first, and nothing of the old epoch after it.
    assert!(matches!(&wire.got[2], Got::State(state) if state.epoch == old + 2));
    assert_eq!(wire.got.len(), 4);
    let last = wire.batches()[2];
    assert_eq!((last.epoch, last.input.events.len()), (old + 2, 2));
    assert_eq!(last.input.events[0].code, usage::ENTER);
}

#[test]
fn whatever_covers_the_desktop_empties_the_room_at_once() {
    use sumi_proto::screen::login::{Kind, Message};
    let secret = [0x1e, 0x1f, 0x20];
    let ctrl_alt = |s: &mut State, code| chord(s, &[usage::LEFT_CTRL, usage::LEFT_ALT, code]);
    type Case<'a> = (&'a str, &'a dyn Fn(&mut State));
    let cases: [Case; 8] = [
        ("console", &|s| ctrl_alt(s, usage::F1)),
        ("log", &|s| ctrl_alt(s, usage::F12)),
        ("lock", &|s| ctrl_alt(s, L)),
        ("log out", &|s| ctrl_alt(s, 0x14)),
        ("link", &|s| ctrl_alt(s, 0x0a)),
        ("review", &|s| s.review(snow(), (9, 18)).unwrap()),
        ("admin box", &|s| {
            assert_eq!(s.prompt(9, &[0; 16], asked()), OK)
        }),
        ("lost output", &|s| s.output_lost()),
    ];
    // 800 events wait, or there was a loss just before.
    for ((name, cover), strokes) in cases
        .iter()
        .flat_map(|case| [(case, 400), (case, ROOM / 2 + 1)])
    {
        // A session that is open, so that it can be locked.
        let mut s = attached(false);
        s.require_login();
        s.register_desktop().unwrap();
        s.login_reply(Message::signal(Kind::Ready, 0)).unwrap();
        ctrl_alt(&mut s, usage::F6);
        s.login_painted();
        for code in [4, usage::ENTER, 5, usage::ENTER] {
            chord(&mut s, &[code]);
        }
        s.login_message(&mut [0; sumi_proto::screen::login::CAP])
            .unwrap();
        let mut accepted = Message::signal(Kind::Accepted, 1);
        accepted.name = "a";
        accepted.ticket = [101; 16];
        assert!(s.login_reply(accepted).unwrap());
        s.sent_state();
        assert!(s.desktop_state().unwrap().enabled);

        line(&mut s, 0, letters(strokes));
        logged(&mut s);
        let before = epoch(&s);
        cover(&mut s);
        let expected = Vec::from_iter((strokes == 400).then_some("desktop input lost"));
        assert_eq!(logged(&mut s), expected, "{name}");
        assert!(s.pauses.holds(DESKTOP), "{name}");
        // It did not wait behind them.
        assert!(!s.desktop_state().unwrap().enabled, "{name}");
        assert!(epoch(&s) > before, "{name}");
        for code in secret {
            stroke(&mut s, 60_000, code);
        }
        let mut wire = Wire::default();
        wire.drain(&mut s);
        assert!(wire.events().is_empty(), "{name}: {:?}", wire.keys());
        assert!(matches!(&wire.got[..], [Got::State(state)] if !state.enabled));
        s.prompt_gone(9);
        s.cancel_review();
        wire.drain(&mut s);
        assert!(wire.events().is_empty(), "{name}: {:?}", wire.keys());
    }
}

#[test]
fn own_keys_work_with_a_full_room_and_right_after_a_loss() {
    for lost in [false, true] {
        let mut s = desk();
        line(&mut s, 0, letters(ROOM / 2 + usize::from(lost)));
        s.take();
        chord(&mut s, &[usage::LEFT_SUPER, usage::F1 + 1]);
        assert_eq!(s.front(), 2, "lost: {lost}");
        // What is typed for a console waits for no pause.
        chord(&mut s, &[4]);
        assert!(keys_to(&s.take(), 102).contains(&(4, 1)));
    }
}

/// Where a pointer comes to rest that `windowd` stops at the edges after each event.
fn places(events: &[ScreenInput], mut at: (i64, i64)) -> Vec<(i64, i64)> {
    let mut stops = vec![];
    for e in events {
        match (e.kind, e.code) {
            (input::REL, 0) => at.0 = (at.0 + i64::from(e.value)).clamp(0, 1919),
            (input::REL, 1) => at.1 = (at.1 + i64::from(e.value)).clamp(0, 1199),
            _ => stops.push(at),
        }
    }
    stops.push(at);
    stops
}

#[test]
fn joined_movements_keep_the_last_place_and_the_order() {
    let mut seed = 0x9e37_79b9_u32;
    let mut next = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    for _ in 0..200 {
        let mut s = desk();
        let (mut button, mut key) = (false, false);
        let mut plain = vec![];
        for at in 0..300 {
            let (kind, code, value) = match next(40) {
                0 => (input::BUTTON, 1, 1),
                1 => (input::BUTTON, 1, 0),
                2 => (input::KEY, 4, 1),
                3 => (input::KEY, 4, 0),
                4 => (input::REL, 2, 1),
                // Far enough to hit the edges.
                n => (input::REL, (n % 2) as u16, next(1601) as i32 - 800),
            };
            event(&mut s, at, kind, code, value);
            // A release without a press goes nowhere, nor does a second press of a button.
            let goes = match kind {
                input::BUTTON => std::mem::replace(&mut button, value == 1) != (value == 1),
                input::KEY => std::mem::replace(&mut key, value == 1) || value == 1,
                _ => true,
            };
            if goes {
                plain.push(ScreenInput {
                    time_ns: at * MS,
                    kind,
                    code,
                    value,
                    mods: 0,
                });
            }
        }
        let mut wire = Wire::default();
        wire.drain(&mut s);
        let got = wire.events();
        assert!(got.len() < plain.len());
        assert!(got.iter().map(|e| e.time_ns).is_sorted());
        let others = |events: &[ScreenInput]| -> Vec<ScreenInput> {
            let moves = |e: &&ScreenInput| e.kind != input::REL || e.code > 1;
            events.iter().filter(moves).copied().collect()
        };
        assert_eq!(others(&got), others(&plain));
        for start in [(0, 0), (960, 600), (1919, 3)] {
            assert_eq!(places(&got, start), places(&plain, start));
        }
    }
}

#[test]
fn a_moving_mouse_does_not_fill_the_room() {
    let mut s = desk();
    let before = epoch(&s);
    let mut at = line(&mut s, 0, letters(20));
    // A minute at 1,000 a second: around in circles, and with a tremble.
    for i in 0..60_000u64 {
        let turn = i as f64 / 300.0;
        let tremble = (i % 2) as i32 * 2 - 1;
        event(
            &mut s,
            at,
            input::REL,
            0,
            (9.0 * turn.cos()) as i32 + tremble,
        );
        event(
            &mut s,
            at,
            input::REL,
            1,
            (9.0 * turn.sin()) as i32 - tremble,
        );
        at += 1;
    }
    line(&mut s, at, letters(20));
    assert_eq!(epoch(&s), before);
    let mut wire = Wire::default();
    wire.drain(&mut s);
    assert_eq!(wire.presses().len(), 40);
    assert!(wire.events().len() < 200, "{}", wire.events().len());
}

#[test]
fn movements_too_large_to_add_stay_apart() {
    for (values, last) in [
        (&[i32::MAX, 1][..], 1919),
        (&[i32::MIN, -1], 0),
        (&[i32::MAX, -1, i32::MAX], 1919),
        (&[i32::MIN, 1, i32::MIN], 0),
        (&[i32::MIN, i32::MAX, 0, i32::MIN], 0),
    ] {
        let mut s = desk();
        for &value in values {
            event(&mut s, 0, input::REL, 0, value);
        }
        let mut wire = Wire::default();
        wire.drain(&mut s);
        assert_eq!(places(&wire.events(), (5, 5)), [(last, 5)], "{values:?}");
    }
}

/// Such as Ctrl pressed in the pause after a loss, which the desktop is not told.
#[test]
fn movements_with_other_keys_held_stay_apart() {
    let mut s = desk();
    let at = overflow(&mut s, 0);
    event(&mut s, at, input::REL, 0, 1);
    press(&mut s, at, usage::LEFT_CTRL);
    event(&mut s, at, input::REL, 0, 1);
    let mut wire = Wire::default();
    wire.drain(&mut s);
    let held: Vec<u16> = wire.events().iter().map(|e| e.mods).collect();
    assert_eq!(held, [0, mods::CTRL]);
}

/// The driver does not say when it lost its events, so the time is that of the loop.
#[test]
fn a_lost_device_ends_with_a_pause_too() {
    let cases: [fn(&mut State); 4] = [
        |s| s.reset_reader(false),
        |s| s.reset_reader(true),
        |s| s.disconnected(),
        |s| s.device_lost(),
    ];
    for lose in cases {
        let mut s = desk();
        let mut wire = Wire::default();
        line(&mut s, 0, letters(3));
        s.clock(9000 * MS);
        lose(&mut s);
        assert_eq!(logged(&mut s), ["desktop input lost"]);
        // It opens again: still the same loss.
        s.device_lost();
        assert!(logged(&mut s).is_empty());
        // Pressed before the loss was seen, and right after it.
        stroke(&mut s, 8000, 5);
        stroke(&mut s, 9100, usage::ENTER);
        wire.drain(&mut s);
        assert!(wire.events().is_empty());
        stroke(&mut s, 9600, 6);
        wire.drain(&mut s);
        assert_eq!(wire.keys(), [(6, 1), (6, 0)]);
    }
}

/// The keys pressed while the output is away are gone as well.
#[test]
fn a_restored_output_waits_for_a_pause() {
    let mut s = desk();
    let mut wire = Wire::default();
    line(&mut s, 0, letters(3));
    s.clock(100 * MS);
    s.output_lost();
    line(&mut s, 200, letters(3));
    s.clock(3000 * MS);
    assert!(s.output_restored());
    s.replacement_painted();
    s.replacement_displayed(3000 * MS);
    stroke(&mut s, 3400, usage::ENTER);
    wire.drain(&mut s);
    assert!(wire.events().is_empty());
    stroke(&mut s, 3900, 6);
    wire.drain(&mut s);
    assert_eq!(wire.presses(), [6]);
    assert_eq!(logged(&mut s).len(), 1);
}

/// The driver starts again with no key down, and the repeats still come.
#[test]
fn a_repeat_after_a_lost_keyboard_is_no_pause() {
    let mut s = desk();
    let mut wire = Wire::default();
    press(&mut s, 0, usage::BACKSPACE);
    s.reset_reader(false);
    event(&mut s, 600, input::KEY, usage::BACKSPACE, 2);
    release(&mut s, 700, usage::BACKSPACE);
    stroke(&mut s, 800, usage::ENTER);
    wire.drain(&mut s);
    assert!(wire.events().is_empty());
}

/// A new decoder can tell the repeat of a key that is still down as a press.
#[test]
fn a_key_down_since_before_a_disconnect_is_no_pause() {
    let mut s = desk();
    let mut wire = Wire::default();
    press(&mut s, 0, 4);
    wire.drain(&mut s);
    wire.got.clear();
    s.disconnected();
    press(&mut s, 500, 4);
    stroke(&mut s, 700, usage::ENTER);
    wire.drain(&mut s);
    assert!(wire.events().is_empty());
}

#[test]
fn a_device_lost_on_a_console_costs_the_desktop_no_pause() {
    let mut s = desk();
    s.switch(1, 0);
    s.disconnected();
    s.switch(DESKTOP, 0);
    s.take();
    let mut wire = Wire::default();
    stroke(&mut s, 1, 4);
    wire.drain(&mut s);
    assert_eq!(wire.presses(), [4]);
}

/// Nor under a prompt that takes the keys already, if the person closes it. A review ends with
/// the device. That is no loss of the desktop's, but nobody closed it.
#[test]
fn a_device_lost_under_a_box_is_not_told_as_a_loss_of_the_desktop() {
    let covers: [fn(&mut State); 2] = [
        |s| {
            s.prompt(9, &[0; 16], asked());
        },
        |s| {
            s.review(snow(), (9, 18)).unwrap();
        },
    ];
    for (cover, mouse) in covers.into_iter().flat_map(|c| [(c, false), (c, true)]) {
        let mut s = desk();
        press(&mut s, 1, 5);
        // It does not wait, so the cover throws nothing away.
        Wire::default().drain(&mut s);
        cover(&mut s);
        assert!(!s.desktop_state().unwrap().enabled);
        logged(&mut s);
        let at_prompt = s.boxed(DESKTOP);
        release(&mut s, 2, 5);
        if at_prompt {
            press(&mut s, 600, 5);
            assert_eq!(s.shown_box(DESKTOP).unwrap().typed, 1);
            s.device_closed(mouse, 700 * MS);
            s.device_opened(mouse, 700 * MS);
            if !mouse {
                // It is still down, and that is not the desktop's.
                press(&mut s, 700, 5);
            }
            release(&mut s, 700, 5);
            stroke(&mut s, 1200, usage::ESCAPE);
        } else {
            s.device_closed(mouse, 100 * MS);
            stroke(&mut s, 101, usage::ENTER);
        }
        assert!(!s.reviewing() && !s.boxed(DESKTOP));
        assert!(logged(&mut s).iter().all(|l| !l.contains("input lost")));
        let mut wire = Wire::default();
        stroke(&mut s, 1201, 4);
        // Without a keyboard, `dispd` cannot tell what was meant for the prompt.
        let waits = !mouse && at_prompt;
        stroke(&mut s, 1701, 6);
        wire.drain(&mut s);
        let expected: &[u16] = if waits { &[6] } else { &[4, 6] };
        assert_eq!(wire.presses(), expected);
    }
}

#[test]
fn a_loss_with_nothing_waiting_is_told_too() {
    let mut s = desk();
    s.device_closed(false, 100 * MS);
    s.device_opened(false, 200 * MS);
    assert_eq!(logged(&mut s), ["desktop input lost"]);
}

/// Super is down while the room overflows. Tab must not go without it.
#[test]
fn a_key_held_through_a_full_room_stays_known() {
    let mut s = desk();
    let mut wire = Wire::default();
    press(&mut s, 0, usage::LEFT_SUPER);
    let at = overflow(&mut s, 1);
    press(&mut s, at + 1000, usage::TAB);
    wire.drain(&mut s);
    assert!(wire.events().is_empty());
}

/// The desktop is given up when `windowd` reads nothing for ten seconds, and not when
/// it is slow and a lot waits.
#[test]
fn a_compositor_that_reads_slowly_is_not_blocked() {
    use crate::seat::blocked_since;
    const LIMIT: u64 = 10_000 * MS;
    assert_eq!(blocked_since(None, false, 7), Some(7));
    assert_eq!(blocked_since(Some(7), false, 9), Some(7));
    assert_eq!(blocked_since(Some(7), true, 9), Some(9));
    assert_eq!(blocked_since(Some(7), false, 6 + LIMIT), Some(7));
    assert_eq!(blocked_since(Some(7), false, 7 + LIMIT), None);
    // `dispd` itself stood still, and now something fits.
    assert_eq!(blocked_since(Some(7), true, 9 + LIMIT), Some(9 + LIMIT));
}

/// It is given up only after a write that did not fit, so the limit is known only where
/// that is judged. The program runs only on Sumi, so this reads its text.
#[test]
fn a_write_is_tried_before_the_desktop_is_given_up() {
    let program = include_str!("../../program/desktop.rs");
    assert!(!program.contains("BLOCKED_NS"));
    let judged = "seat.blocked = blocked_since(seat.blocked, sent, now);";
    let parts: Vec<&str> = program.split(judged).collect();
    assert_eq!(parts.len(), 3);
    for (before, after) in parts.iter().zip(&parts[1..]) {
        let failed = "Err(Error::ShouldWait | Error::NoMemory) => {";
        assert!(before.trim_end().ends_with(failed));
        let next = after.trim_start();
        assert!(next.starts_with("if seat.blocked.is_none() {"));
    }
}

/// The keyboard dies with `r` and Return down. Both are let go before it is back.
#[test]
fn a_key_let_go_while_the_keyboard_was_away_counts_again() {
    for (console, rest, whole) in [
        (false, 3000, true),
        (true, 3000, true),
        // So soon it could be a repeat of the old press. The rest waits for a pause.
        (false, 600, false),
        (true, 600, false),
    ] {
        let mut s = desk();
        let mut wire = Wire::default();
        if console {
            s.switch(1, 0);
        }
        press(&mut s, 0, 21);
        press(&mut s, 0, usage::ENTER);
        s.device_closed(false, 100 * MS);
        s.device_opened(false, 5100 * MS);
        s.switch(DESKTOP, 0);
        wire.drain(&mut s);
        wire.got.clear();
        line(&mut s, 5100 + rest, [21, 16, 4, usage::ENTER]);
        wire.drain(&mut s);
        let expected: &[u16] = if whole {
            &[21, 16, 4, usage::ENTER]
        } else {
            &[]
        };
        assert_eq!(wire.presses(), expected, "console: {console}, {rest} ms");
        line(&mut s, 12_000, [21, usage::ENTER]);
        wire.drain(&mut s);
        assert_eq!(wire.presses().len(), expected.len() + 2);
    }
}

/// The keyboard waits up to a second before the first repeat, so for two seconds a press
/// can be the repeat of an old one. No longer.
#[test]
fn an_old_key_counts_again_two_seconds_after_the_opening() {
    for (after, counts) in [(1999, false), (2000, true)] {
        let mut s = desk();
        let mut wire = Wire::default();
        press(&mut s, 0, usage::ENTER);
        s.device_closed(false, 100 * MS);
        s.device_opened(false, 200 * MS);
        wire.drain(&mut s);
        wire.got.clear();
        press(&mut s, 200 + after, usage::ENTER);
        wire.drain(&mut s);
        assert_eq!(wire.presses().len(), usize::from(counts), "{after} ms");
    }
}

/// An old key goes nowhere, so it is a loss, but for the console that is in front.
#[test]
fn an_old_key_on_a_console_is_no_loss_for_the_desktop() {
    let mut s = desk();
    s.switch(1, 0);
    press(&mut s, 0, 4);
    s.device_closed(false, 100 * MS);
    s.device_opened(false, 200 * MS);
    // The loss on the console is over.
    stroke(&mut s, 800, 5);
    press(&mut s, 900, 4);
    s.take();
    stroke(&mut s, 901, usage::ENTER);
    assert!(keys_to(&s.take(), 101).is_empty());
    release(&mut s, 902, 4);
    s.switch(DESKTOP, 0);
    s.take();
    let mut wire = Wire::default();
    stroke(&mut s, 903, 6);
    wire.drain(&mut s);
    assert_eq!(wire.presses(), [6]);
}

/// The last key came 600 ms before the keyboard closed. That is no pause after the loss.
#[test]
fn a_closed_device_is_lost_at_the_time_of_the_closing() {
    for mouse in [false, true] {
        let mut s = desk();
        let mut wire = Wire::default();
        stroke(&mut s, 400, 4);
        wire.drain(&mut s);
        wire.got.clear();
        s.device_closed(mouse, 1000 * MS);
        // Queued in the driver before it closed, and read late.
        stroke(&mut s, 1001, usage::ENTER);
        wire.drain(&mut s);
        assert!(wire.presses().is_empty());
    }
}

/// The driver never stopped, so it knows the old key and repeats it as one.
#[test]
fn an_old_key_that_repeats_long_after_is_still_down() {
    let mut s = desk();
    let mut wire = Wire::default();
    press(&mut s, 0, 4);
    s.device_closed(false, 100 * MS);
    s.device_opened(false, 200 * MS);
    event(&mut s, 3000, input::KEY, 4, 2);
    stroke(&mut s, 3600, usage::ENTER);
    wire.drain(&mut s);
    assert!(wire.presses().is_empty());
    release(&mut s, 3700, 4);
    stroke(&mut s, 4200, 5);
    wire.drain(&mut s);
    assert_eq!(wire.keys(), [(5, 1), (5, 0)]);
}

/// The keyboard does not know about the mouse.
#[test]
fn a_lost_mouse_or_output_keeps_what_the_keyboard_holds() {
    let losses: [fn(&mut State); 4] = [
        |s| s.device_closed(true, 100 * MS),
        |s| s.device_opened(true, 100 * MS),
        |s| s.reset_reader(true),
        |s| {
            s.clock(100 * MS);
            s.output_lost();
            assert!(s.output_restored());
            s.replacement_painted();
            assert!(s.replacement_displayed(200 * MS));
        },
    ];
    for lose in losses {
        let mut s = desk();
        let mut wire = Wire::default();
        press(&mut s, 0, usage::LEFT_SHIFT);
        wire.drain(&mut s);
        wire.got.clear();
        lose(&mut s);
        // Not as a small letter.
        stroke(&mut s, 800, 4);
        wire.drain(&mut s);
        assert!(wire.events().is_empty());
        release(&mut s, 900, usage::LEFT_SHIFT);
        press(&mut s, 1500, usage::LEFT_SHIFT);
        press(&mut s, 1510, 4);
        wire.drain(&mut s);
        let held: Vec<u16> = wire.events().iter().map(|e| e.mods).collect();
        assert_eq!(held, [mods::SHIFT; 2]);
    }
}

/// To open a device can take a second, so the time is asked for after that. The
/// program runs only on Sumi, so this reads its text.
#[test]
fn a_device_is_open_again_at_the_time_after_the_opening() {
    let program = include_str!("../../program/devices.rs");
    let open = program.find("match ns::open(self.view").unwrap();
    let told = program
        .find("self.state.device_opened(mouse, clock_get());")
        .unwrap();
    assert!(open < told);
    assert!(program.contains("self.state.device_closed(mouse, clock_get());"));
}
