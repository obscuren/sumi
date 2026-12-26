//! A box, a sheet or a form that comes while the person is typing something else. No key and
//! no click may answer what they cannot have read yet.
use super::screens::shown;
use super::*;
use sumi_proto::app::consent::Choice;
use sumi_proto::app::consent::picker::{Pick, Purpose};
use sumi_proto::screen::login::{CAP, Kind, Message};
use sumi_proto::window::watch::{CAPTURE, ReviewWatch, Watch};

const F6: u16 = usage::F1 + 5;
const O: u16 = 0x12;

/// A review is asked for, and is on the screen from `at` on.
fn review(s: &mut State, at: u64) {
    s.review(snow(), (9, 18)).unwrap();
    s.review_view().unwrap().arm(at * MS);
}
fn choices(s: &mut State) -> Vec<Choice> {
    let actions = s.take().into_iter();
    let choices = actions.filter_map(|a| match a {
        Action::Consent { choice, .. } => Some(choice),
        _ => None,
    });
    choices.collect()
}
/// The passwords and cancellations that prompts got.
fn answers(s: &mut State) -> Vec<Option<Vec<u8>>> {
    let actions = s.take().into_iter();
    let answers = actions.filter_map(|a| match a {
        Action::Answer { answer, .. } => Some(match answer {
            Answer::Cancelled => None,
            Answer::Password(typed) => Some(typed.as_bytes().to_vec()),
        }),
        _ => None,
    });
    answers.collect()
}
/// A desktop, or console 1 in front of one, that says when a prompt can be seen.
fn before(screen: u8) -> State {
    let mut s = desk();
    s.require_visible_prompt();
    s.switch(screen, 0);
    s.sent_state();
    s.take();
    s
}
fn prompt(s: &mut State, id: u64, at: u64) {
    assert_eq!(s.prompt(id, &[0; 16], asked()), OK);
    assert!(s.prompt_displayed(id, at * MS));
}
/// What is behind is on the screen again at `at`.
fn revealed(s: &mut State, at: u64) {
    s.replacement_painted();
    assert!(s.replacement_displayed(at * MS));
}
/// Keys that came to the window or the console in front.
fn behind(s: &mut State) -> Vec<u16> {
    shown(s, 101)
}

/// The sheet comes in the middle of a line, with the letters that answer it in its rest.
#[test]
fn the_rest_of_a_line_does_not_answer_a_review() {
    for code in [O, 0x15, 7, usage::ESCAPE] {
        let mut s = before(DESKTOP);
        line(&mut s, 1000, [4]);
        assert_eq!(behind(&mut s), [4]);
        review(&mut s, 1010);
        line(&mut s, 1020, [code, usage::ENTER, code]);
        // On the screen for longer than half a second, and typed all the time.
        for at in (1100..2500).step_by(400) {
            stroke(&mut s, at, code);
        }
        assert!(s.reviewing());
        assert!(choices(&mut s).is_empty());
        stroke(&mut s, 2799, code);
        assert!(s.reviewing(), "499 ms");
        stroke(&mut s, 3299, code);
        assert_eq!(choices(&mut s).len(), 1);
        // Nothing of it comes later, to anyone. The line has lost it.
        revealed(&mut s, 3300);
        stroke(&mut s, 3799, 5);
        assert!(behind(&mut s).is_empty(), "499 ms");
        stroke(&mut s, 4299, 5);
        assert_eq!(behind(&mut s), [5]);
    }
}

/// No key for a long time, but the review is not half a second on the screen.
#[test]
fn a_review_is_half_a_second_on_the_screen_before_a_key_counts() {
    for (at, counts) in [(5001, false), (5499, false), (5500, true)] {
        let mut s = desk();
        s.review(snow(), (9, 18)).unwrap();
        stroke(&mut s, 100, O);
        s.review_view().unwrap().arm(5000 * MS);
        stroke(&mut s, at, O);
        assert_eq!(!s.reviewing(), counts, "{at} ms");
        assert_eq!(choices(&mut s), [Choice::Once].repeat(counts as usize));
    }
}

/// Every kind of sheet: which file is opened or replaced, and who may watch a window.
#[test]
fn every_review_waits_until_it_can_have_been_read() {
    let pick = |s: &mut State, purpose| {
        let pick = Pick {
            token: snow().token,
            app: "Editor",
            first: "one",
            purpose,
        };
        s.picker(pick, (9, 18)).unwrap();
    };
    let page = |number| Purpose::Page {
        second: Some("two"),
        number,
        count: 3,
    };
    type Sheet<'a> = &'a dyn Fn(&mut State);
    let sheets: [(Sheet, u16); 5] = [
        (&|s| pick(s, page(1)), 0x1e),
        (&|s| pick(s, page(2)), 0x11),
        (&|s| pick(s, Purpose::Create), 0x16),
        (&|s| pick(s, Purpose::Replace), 0x15),
        (
            &|s| {
                let watch = ReviewWatch {
                    session: 33,
                    number: 4,
                    watch: Watch {
                        operation: CAPTURE,
                        generation: 2,
                        owner: 7,
                        target: 8,
                    },
                    requester: "org.sumi.reader".into(),
                    destination: "org.sumi.editor".into(),
                };
                s.review_watch(55, watch, (9, 18)).unwrap();
            },
            O,
        ),
    ];
    for (sheet, code) in sheets {
        let mut s = desk();
        sheet(&mut s);
        s.review_view().unwrap().arm(1000 * MS);
        line(&mut s, 1010, [code, usage::ENTER]);
        assert!(s.reviewing());
        assert!(s.watch().is_none());
        stroke(&mut s, 1530, code);
        assert!(!s.reviewing());
        assert_eq!(choices(&mut s).len(), 1);
    }
}

/// The next page is another question, and N held down does not leaf through all of them.
#[test]
fn an_answer_does_not_answer_the_next_review() {
    let mut s = desk();
    review(&mut s, 1000);
    press(&mut s, 2000, O);
    assert_eq!(choices(&mut s), [Choice::Once]);
    review(&mut s, 2010);
    for at in (2020..4000).step_by(30) {
        event(&mut s, at, input::KEY, O, 2);
    }
    release(&mut s, 4000, O);
    stroke(&mut s, 4010, O);
    assert!(s.reviewing());
    stroke(&mut s, 4510, O);
    assert_eq!(choices(&mut s), [Choice::Once]);
}

/// A program asks in the middle of a line. No part of the line is taken for the password.
#[test]
fn the_rest_of_a_line_is_no_password() {
    for screen in [1, DESKTOP] {
        let mut s = before(screen);
        line(&mut s, 1000, [4]);
        assert_eq!(behind(&mut s), [4]);
        prompt(&mut s, 9, 1010);
        line(&mut s, 1020, [5, 6, usage::ENTER, usage::ESCAPE, 7]);
        assert_eq!(s.shown_box(screen).unwrap().typed, 0);
        // The last one was at 1100 ms.
        stroke(&mut s, 1599, 5);
        assert_eq!(s.shown_box(screen).unwrap().typed, 0, "499 ms");
        // From the first one that counts, all do.
        let end = line(&mut s, 2099, [4, 5, 6, usage::ENTER]);
        assert_eq!(answers(&mut s), [Some(b"abc".to_vec())]);
        revealed(&mut s, end);
        stroke(&mut s, end + 499, 8);
        assert!(behind(&mut s).is_empty(), "screen {screen}");
        stroke(&mut s, end + 999, 8);
        assert_eq!(behind(&mut s), [8], "screen {screen}");
    }
}

/// A capital letter begins with Shift.
#[test]
fn the_first_letter_of_a_password_can_be_a_capital() {
    let mut s = before(1);
    prompt(&mut s, 9, 1000);
    press(&mut s, 1500, usage::LEFT_SHIFT);
    stroke(&mut s, 1560, 4);
    release(&mut s, 1600, usage::LEFT_SHIFT);
    line(&mut s, 1620, [5, usage::ENTER]);
    assert_eq!(answers(&mut s), [Some(b"Ab".to_vec())]);
}

#[test]
fn a_prompt_is_half_a_second_on_the_screen_before_a_key_counts() {
    for (at, typed) in [(5001, 0), (5499, 0), (5500, 1)] {
        let mut s = before(1);
        prompt(&mut s, 9, 5000);
        stroke(&mut s, at, 4);
        assert_eq!(s.shown_box(1).unwrap().typed, typed, "{at} ms");
    }
}

/// Several programs ask. Each question is a new one, also if the person answered the one
/// before it.
#[test]
fn an_answer_does_not_run_into_the_next_prompt() {
    let mut s = before(1);
    prompt(&mut s, 9, 1000);
    assert_eq!(s.prompt(10, &[0; 16], asked()), OK);
    line(&mut s, 2000, [4, usage::ENTER]);
    assert_eq!(answers(&mut s).len(), 1);
    revealed(&mut s, 2030);
    assert!(s.prompt_displayed(10, 2030 * MS));
    line(&mut s, 2040, [5, usage::ENTER, usage::ESCAPE]);
    assert_eq!(s.shown_box(1).unwrap().typed, 0);
    assert!(answers(&mut s).is_empty());
    line(&mut s, 2600, [6, usage::ENTER]);
    assert_eq!(answers(&mut s), [Some(b"c".to_vec())]);
}

/// The person asked for the screen, and not for the prompt on it.
#[test]
fn a_prompt_behind_a_switch_waits_too() {
    let mut s = before(DESKTOP);
    assert_eq!(s.prompt(9, &ticket(1), asked()), OK);
    chord_at(
        &mut s,
        1000 * MS,
        &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1],
    );
    assert_eq!(s.front(), 1);
    assert!(s.prompt_displayed(9, 1010 * MS));
    line(&mut s, 1020, [4, usage::ENTER]);
    assert_eq!(s.shown_box(1).unwrap().typed, 0);
    line(&mut s, 1540, [5]);
    assert_eq!(s.shown_box(1).unwrap().typed, 1);
}

/// The keyboard loses events in the middle of a password. Its end alone is not sent.
#[test]
fn a_password_that_lost_its_middle_is_not_sent() {
    let mut s = before(1);
    prompt(&mut s, 9, 0);
    line(&mut s, 1000, [4, 5]);
    s.device_closed(false, 1050 * MS);
    s.device_opened(false, 1060 * MS);
    line(&mut s, 1070, [6, usage::ENTER]);
    assert!(answers(&mut s).is_empty());
    assert_eq!(s.shown_box(1).unwrap().typed, 2);
    line(&mut s, 1590, [6]);
    assert_eq!(s.shown_box(1).unwrap().typed, 3);
}

/// The keyboard had no room for the end of a line, Return and what let Shift and a key go
/// among it. Its driver starts anew, so a key that is pressed again is a press.
#[test]
fn whatever_is_in_front_waits_after_the_driver_lost_keys() {
    type Hears = fn(&mut State) -> usize;
    type Front = (&'static str, fn() -> State, Hears);
    let window: Hears = |s| behind(s).len();
    let fronts: [Front; 5] = [
        ("console", || before(1), window),
        ("desktop", || before(DESKTOP), window),
        (
            "prompt",
            || {
                let mut s = before(1);
                prompt(&mut s, 9, 0);
                s
            },
            |s| s.shown_box(1).map_or(0, |b| b.typed),
        ),
        ("login form", greeted, |s| s.greeter().unwrap().name.len()),
        (
            "review",
            || {
                let mut s = before(DESKTOP);
                review(&mut s, 0);
                s
            },
            window,
        ),
    ];
    for (name, front, hears) in fronts {
        for (after, counts) in [(2, false), (499, false), (600, true)] {
            let mut s = front();
            if name != "review" {
                press(&mut s, 1000, usage::LEFT_SHIFT);
                press(&mut s, 1010, 4);
            }
            s.clock(1100 * MS);
            let reset = input::InputReset { generation: 1 };
            s.device_message(input::DeviceMessage::Reset(reset), false);
            match name {
                "login form" => displayed(&mut s, 1101),
                // It ends, and the window behind it waits.
                "review" => {
                    assert!(!s.reviewing());
                    revealed(&mut s, 1101);
                }
                _ => (),
            }
            s.sent_state();
            let had = hears(&mut s);
            stroke(&mut s, 1100 + after, 4);
            assert_eq!(s.mods.bits(), 0, "{name}: Shift hangs");
            let has = hears(&mut s);
            let got = if matches!(name, "prompt" | "login form") {
                has - had
            } else {
                has
            };
            assert_eq!(got, usize::from(counts), "{name} {after} ms");
        }
    }
}

/// Another program asks on another console. That is not the question in front.
#[test]
fn a_prompt_on_another_screen_does_not_stop_a_password() {
    let mut s = before(1);
    prompt(&mut s, 9, 0);
    line(&mut s, 1000, [4, 5]);
    assert_eq!(s.prompt(10, &ticket(2), asked()), OK);
    line(&mut s, 1040, [6, usage::ENTER]);
    assert_eq!(answers(&mut s), [Some(b"abc".to_vec())]);
}

/// The repeat of a key from before the keyboard closed is told as a press. It goes nowhere,
/// but the person is typing.
#[test]
fn an_old_key_is_no_pause_for_a_box() {
    let mut s = before(1);
    press(&mut s, 900, 4);
    prompt(&mut s, 9, 950);
    s.device_closed(false, 1000 * MS);
    s.device_opened(false, 1010 * MS);
    press(&mut s, 1600, 4);
    assert_eq!(s.shown_box(1).unwrap().typed, 0);
    // It is still down.
    stroke(&mut s, 2200, usage::ENTER);
    release(&mut s, 2300, 4);
    stroke(&mut s, 2799, usage::ENTER);
    assert!(answers(&mut s).is_empty(), "499 ms");
    stroke(&mut s, 3299, usage::ENTER);
    assert_eq!(answers(&mut s), [Some(Vec::new())]);
}

/// A key that the box did not hear is let go after the box went away.
#[test]
fn a_key_that_a_box_dropped_has_no_release() {
    for screen in [1, DESKTOP] {
        let mut s = before(screen);
        prompt(&mut s, 9, 1000);
        press(&mut s, 1010, 4);
        s.clock(1020 * MS);
        s.prompt_gone(9);
        revealed(&mut s, 1030);
        s.sent_state();
        s.take();
        release(&mut s, 1040, 4);
        assert!(keys_to(&s.take(), 101).is_empty());
        assert!(s.desktop.input.is_empty());
    }
}

/// The mouse takes no letter with it.
#[test]
fn a_lost_mouse_does_not_stop_a_password() {
    let mut s = before(1);
    prompt(&mut s, 9, 0);
    line(&mut s, 1000, [4, 5]);
    s.device_closed(true, 1050 * MS);
    s.device_opened(true, 1060 * MS);
    line(&mut s, 1070, [6, usage::ENTER]);
    assert_eq!(answers(&mut s), [Some(b"abc".to_vec())]);
}

/// Nobody knows what was pressed and let go while the keyboard was away.
#[test]
fn a_keyboard_that_was_away_begins_with_a_pause() {
    for (at, counts) in [(1509, false), (1510, true)] {
        let mut s = before(1);
        press(&mut s, 900, 4);
        prompt(&mut s, 9, 950);
        s.device_closed(false, 1000 * MS);
        s.device_opened(false, 1010 * MS);
        stroke(&mut s, at, usage::ENTER);
        assert_eq!(answers(&mut s).len(), usize::from(counts), "{at} ms");
    }
}

/// The driver lost events, and still knows that a key is down.
#[test]
fn a_repeat_after_a_loss_is_a_key_that_is_down() {
    let mut s = before(1);
    press(&mut s, 900, 4);
    prompt(&mut s, 9, 950);
    s.reset_reader(false);
    event(&mut s, 1000, input::KEY, 4, 2);
    stroke(&mut s, 1600, usage::ENTER);
    release(&mut s, 1700, 4);
    assert!(answers(&mut s).is_empty());
    stroke(&mut s, 2200, usage::ENTER);
    assert_eq!(answers(&mut s).len(), 1);
}

/// A key held down says nothing for half a second, or never does, on some keyboards.
#[test]
fn a_held_key_keeps_the_others_back() {
    let mut s = before(1);
    press(&mut s, 900, 4);
    prompt(&mut s, 9, 1000);
    stroke(&mut s, 3000, usage::ENTER);
    release(&mut s, 3900, 4);
    stroke(&mut s, 4399, usage::ENTER);
    assert!(answers(&mut s).is_empty());
    stroke(&mut s, 4899, usage::ENTER);
    assert_eq!(answers(&mut s), [Some(Vec::new())]);
}

/// A key that hangs and repeats for ever, or that a broken keyboard never lets go. After
/// ten seconds it no longer counts, and the other keys answer.
#[test]
fn a_hanging_key_does_not_keep_a_box_shut() {
    for repeats in [true, false] {
        for sheet in [true, false] {
            let mut s = before(DESKTOP);
            press(&mut s, 1000, 4);
            match sheet {
                true => review(&mut s, 2000),
                false => prompt(&mut s, 9, 2000),
            }
            let done = |s: &mut State| match sheet {
                true => choices(s) == [Choice::Cancel],
                false => answers(s) == [None],
            };
            let hang = |s: &mut State, from: u64, to: u64| {
                for at in (from..to).step_by(30).filter(|_| repeats) {
                    event(s, at, input::KEY, 4, 2);
                }
            };
            hang(&mut s, 1500, 10_900);
            stroke(&mut s, 10_950, usage::ESCAPE);
            assert!(!done(&mut s));
            hang(&mut s, 10_990, 11_500);
            stroke(&mut s, 11_500, usage::ESCAPE);
            assert!(done(&mut s), "repeats {repeats}, sheet {sheet}");
        }
    }
}

#[test]
fn a_key_hangs_after_ten_seconds_and_no_sooner() {
    for (at, counts) in [(10_999, false), (11_000, true)] {
        let mut s = before(1);
        press(&mut s, 1000, 4);
        prompt(&mut s, 9, 2000);
        stroke(&mut s, at, usage::ENTER);
        assert_eq!(answers(&mut s).len(), usize::from(counts), "{at} ms");
    }
}

/// A release that never came is known at the next press of the key.
#[test]
fn a_lost_release_does_not_keep_a_box_shut() {
    let mut s = before(1);
    press(&mut s, 1000, 4);
    prompt(&mut s, 9, 1100);
    line(&mut s, 2000, [4]);
    assert_eq!(s.shown_box(1).unwrap().typed, 1);
}

/// `dispd`'s own keys work at once, whatever is on the screen.
#[test]
fn own_keys_do_not_wait_for_a_box() {
    let own = |s: &mut State, at: u64, code| {
        chord_at(s, at * MS, &[usage::LEFT_CTRL, usage::LEFT_ALT, code]);
    };
    let mut s = before(DESKTOP);
    review(&mut s, 1000);
    stroke(&mut s, 1001, 4);
    own(&mut s, 1002, usage::F1);
    assert_eq!(s.front(), 1);
    prompt(&mut s, 9, 1003);
    stroke(&mut s, 1004, 4);
    own(&mut s, 1005, F6);
    assert_eq!(s.front(), DESKTOP);

    let mut s = signed_in();
    review(&mut s, 5000);
    stroke(&mut s, 5001, 4);
    own(&mut s, 5002, 0x0f);
    assert_eq!(phase(&s), Phase::Locking);
}

fn phase(s: &State) -> Phase {
    s.greeter().unwrap().phase
}
fn dots(s: &State) -> usize {
    s.greeter().unwrap().dots
}
/// The form is painted and on the screen at `at`.
fn displayed(s: &mut State, at: u64) {
    s.replacement_painted();
    s.replacement_displayed(at * MS);
    let phase = phase(s);
    s.login_drawn();
    assert!(s.login_displayed(phase, at * MS));
}
/// `logind` says `kind`, in answer to whatever it was asked last.
fn reply(s: &mut State, kind: Kind) {
    let answers = |serial| {
        let mut message = Message::signal(kind, serial);
        if kind == Kind::Accepted {
            message.name = "a";
            message.ticket = [9; 16];
        }
        s.login_reply(message).unwrap()
    };
    assert!((0..9).any(answers));
    s.login_message(&mut [0; CAP]).unwrap();
}
/// The login form came by itself after the start, and is on the screen at 100 ms.
fn greeted() -> State {
    let mut s = attached(false);
    s.require_visible_prompt();
    s.require_login();
    s.register_desktop().unwrap();
    s.login_reply(Message::signal(Kind::Ready, 0)).unwrap();
    s.switch(DESKTOP, 0);
    displayed(&mut s, 100);
    s.take();
    s
}
/// User `a` is at work since 2000 ms.
fn signed_in() -> State {
    let mut s = greeted();
    line(&mut s, 1000, [4, usage::ENTER, 5, usage::ENTER]);
    assert_eq!(phase(&s), Phase::Checking);
    s.login_message(&mut [0; CAP]).unwrap();
    reply(&mut s, Kind::Accepted);
    assert!(!s.protected());
    revealed(&mut s, 2000);
    s.sent_state();
    s.take();
    s
}

/// The rest of a line is no name and no password at the form that comes at the start.
#[test]
fn a_login_form_that_comes_by_itself_waits() {
    for f6 in [false, true] {
        let mut s = attached(false);
        s.require_visible_prompt();
        s.require_login();
        s.register_desktop().unwrap();
        s.login_reply(Message::signal(Kind::Ready, 0)).unwrap();
        if f6 {
            let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, F6];
            chord_at(&mut s, 1000 * MS, &keys);
        } else {
            s.switch(DESKTOP, 0);
        }
        displayed(&mut s, 1010);
        line(&mut s, 1020, [4, usage::ENTER, 5, usage::ENTER]);
        assert_eq!(s.greeter().unwrap().name, "");
        assert_eq!(phase(&s), Phase::Entry);
        line(&mut s, 1580, [4, usage::ENTER, 5]);
        assert_eq!(s.greeter().unwrap().name, "a");
        assert_eq!(dots(&s), 1);
    }
}

/// Ctrl+Alt+L is nothing but the wish to lock: whoever is back at once types the password.
/// A lock that a program asked for comes in the middle of a word.
#[test]
fn a_lock_takes_the_password_at_once_if_the_person_asked_for_it() {
    for asked in [true, false] {
        let mut s = signed_in();
        line(&mut s, 5000, [4]);
        if asked {
            let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f];
            chord_at(&mut s, 5010 * MS, &keys);
        } else {
            reply(&mut s, Kind::RequestLock);
        }
        assert_eq!(phase(&s), Phase::Locking);
        s.login_message(&mut [0; CAP]).unwrap();
        displayed(&mut s, 5020);
        reply(&mut s, Kind::Locked);
        displayed(&mut s, 5030);
        line(&mut s, 5040, [5, 6]);
        assert_eq!(dots(&s), if asked { 2 } else { 0 });
        line(&mut s, 5560, [5, 6, usage::ENTER]);
        assert_eq!(phase(&s), Phase::Checking);
    }
}

/// Two programs ask on the desktop. The chord takes both boxes away, and the form that comes
/// is what the person asked for.
#[test]
fn a_form_hears_at_once_after_the_boxes_it_takes_away() {
    for (code, asked_for) in [
        (0x0f, Phase::Locking),
        (0x14, Phase::Confirm),
        (0x0a, Phase::Link),
    ] {
        let mut s = signed_in();
        prompt(&mut s, 9, 5000);
        assert_eq!(s.prompt(10, &[0; 16], asked()), OK);
        line(&mut s, 5010, [4]);
        let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, code];
        chord_at(&mut s, 5030 * MS, &keys);
        assert_eq!(answers(&mut s), [None, None]);
        assert_eq!(phase(&s), asked_for);
        s.login_message(&mut [0; CAP]).unwrap();
        displayed(&mut s, 5040);
        if code == 0x0f {
            reply(&mut s, Kind::Locked);
            displayed(&mut s, 5040);
            line(&mut s, 5050, [5, 6]);
            assert_eq!(dots(&s), 2);
        } else {
            line(&mut s, 5050, [usage::ESCAPE]);
            assert!(!s.protected());
        }
    }
}

/// `logind` is asked for the link, and the person types on. The answer opens the desktop in
/// the middle of it.
#[test]
fn a_line_typed_while_a_console_is_linked_does_not_go_on_in_the_desktop() {
    let mut s = signed_in();
    let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x0a];
    chord_at(&mut s, 5000 * MS, &keys);
    displayed(&mut s, 5010);
    line(&mut s, 5020, [0x27]);
    assert_eq!(phase(&s), Phase::Linking);
    s.login_message(&mut [0; CAP]).unwrap();
    line(&mut s, 5040, [21, 16]);
    reply(&mut s, Kind::Linked);
    assert!(!s.protected());
    revealed(&mut s, 5080);
    line(&mut s, 5090, [4, usage::ENTER]);
    assert!(behind(&mut s).is_empty());
    line(&mut s, 5610, [5]);
    assert_eq!(behind(&mut s), [5]);
}

/// The screen was gone for a moment, and that locks. Nobody asked for it.
#[test]
fn a_lock_after_a_lost_screen_waits() {
    let mut s = signed_in();
    line(&mut s, 5000, [4]);
    s.output_lost();
    s.login_message(&mut [0; CAP]).unwrap();
    s.output_restored();
    displayed(&mut s, 5010);
    reply(&mut s, Kind::Locked);
    displayed(&mut s, 5020);
    line(&mut s, 5030, [5, usage::ENTER]);
    assert_eq!(phase(&s), Phase::Entry);
    assert_eq!(dots(&s), 0);
    line(&mut s, 5550, [5]);
    assert_eq!(dots(&s), 1);
}

/// The desktop is locked, or its shutdown called off, while the person types a password at a
/// console. No letter of it is lost.
#[test]
fn a_form_behind_a_console_does_not_stop_a_password() {
    let events: [fn(&mut State); 2] = [
        |s| reply(s, Kind::RequestLock),
        |s| {
            reply(s, Kind::Shutdown);
            s.device_closed(true, 6050 * MS);
        },
    ];
    for event in events {
        let mut s = signed_in();
        s.switch(1, 5000 * MS);
        prompt(&mut s, 9, 5010);
        line(&mut s, 6000, [4, 5]);
        event(&mut s);
        line(&mut s, 6060, [6, usage::ENTER]);
        assert_eq!(answers(&mut s), [Some(b"abc".to_vec())]);
    }
}

/// Return must not end the session because a program put the question under it.
#[test]
fn a_logout_waits_if_a_program_asks_for_it() {
    for asked in [true, false] {
        let mut s = signed_in();
        line(&mut s, 5000, [4]);
        if asked {
            let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x14];
            chord_at(&mut s, 5010 * MS, &keys);
        } else {
            reply(&mut s, Kind::RequestLogout);
        }
        assert_eq!(phase(&s), Phase::Confirm);
        displayed(&mut s, 5020);
        line(&mut s, 5030, [usage::ENTER]);
        let now = if asked { Phase::Ending } else { Phase::Confirm };
        assert_eq!(phase(&s), now);
        line(&mut s, 5540, [usage::ENTER]);
        assert_eq!(phase(&s), Phase::Ending);
    }
}

/// F and Return would lose what an app has not saved.
#[test]
fn the_question_of_an_app_that_waits_is_read_first() {
    let mut s = signed_in();
    reply(&mut s, Kind::Shutdown);
    displayed(&mut s, 5000);
    line(&mut s, 5010, [4]);
    reply(&mut s, Kind::Waiting);
    displayed(&mut s, 5020);
    line(&mut s, 5030, [9, usage::ENTER, usage::ESCAPE]);
    assert_eq!(phase(&s), Phase::Waiting);
    stroke(&mut s, 5570, 9);
    assert_eq!(phase(&s), Phase::ForceConfirm);
    // F asked for this one.
    displayed(&mut s, 5580);
    stroke(&mut s, 5590, usage::ENTER);
    assert_eq!(phase(&s), Phase::Ending);
}

/// The shutdown was called off, and the box with a name and a password is there again.
#[test]
fn a_shutdown_that_is_called_off_waits_too() {
    let mut s = greeted();
    // Through the name and the password to the button, and the administrator's own.
    line(&mut s, 1000, [usage::TAB, usage::TAB, usage::ENTER]);
    displayed(&mut s, 1100);
    line(&mut s, 1110, [4, usage::ENTER, 5, usage::ENTER]);
    assert_eq!(phase(&s), Phase::PowerChecking);
    let (txid, _) = s.power_message(&mut [0; 1024]).unwrap();
    assert!(s.power_reply(txid, OK, 1200 * MS));
    displayed(&mut s, 1200);
    line(&mut s, 1210, [5]);
    s.power_notice(true, 1220 * MS);
    displayed(&mut s, 1230);
    line(&mut s, 1240, [6, usage::ENTER]);
    assert_eq!(phase(&s), Phase::PowerUnavailable);
    line(&mut s, 1760, [6]);
    assert_eq!(dots(&s), 1);
}

/// What a form says to the person's own key is no new question.
#[test]
fn the_answer_in_a_form_takes_a_key_at_once() {
    // A wrong password.
    let mut s = greeted();
    line(&mut s, 1000, [4, usage::ENTER, 5, usage::ENTER]);
    s.login_message(&mut [0; CAP]).unwrap();
    reply(&mut s, Kind::Refused);
    displayed(&mut s, 1100);
    line(&mut s, 1110, [4]);
    assert_eq!(s.greeter().unwrap().name, "a");

    // A console that cannot be linked.
    let mut s = signed_in();
    let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x0a];
    chord_at(&mut s, 5000 * MS, &keys);
    displayed(&mut s, 5010);
    line(&mut s, 5020, [0x27]);
    assert_eq!(phase(&s), Phase::Linking);
    s.login_message(&mut [0; CAP]).unwrap();
    reply(&mut s, Kind::Refused);
    assert_eq!(phase(&s), Phase::LinkFailed);
    displayed(&mut s, 5030);
    line(&mut s, 5040, [usage::ESCAPE]);
    assert!(!s.protected());

    // A shutdown that they called off at the lock screen.
    let mut s = signed_in();
    let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f];
    chord_at(&mut s, 5000 * MS, &keys);
    s.login_message(&mut [0; CAP]).unwrap();
    reply(&mut s, Kind::Locked);
    displayed(&mut s, 5010);
    line(&mut s, 5020, [usage::TAB, usage::ENTER]);
    displayed(&mut s, 5050);
    line(&mut s, 5060, [4, usage::ENTER, 5, usage::ENTER]);
    let (txid, _) = s.power_message(&mut [0; 1024]).unwrap();
    assert!(s.power_reply(txid, OK, 5130 * MS));
    reply(&mut s, Kind::Waiting);
    displayed(&mut s, 5200);
    line(&mut s, 5210, [usage::ESCAPE]);
    assert_eq!(phase(&s), Phase::PowerWaiting);
    line(&mut s, 5710, [usage::ESCAPE]);
    assert_eq!(phase(&s), Phase::PowerCancelling);
    s.login_message(&mut [0; CAP]).unwrap();
    reply(&mut s, Kind::Refused);
    displayed(&mut s, 5720);
    line(&mut s, 5730, [4]);
    assert_eq!(dots(&s), 1);
}

/// The keys that a form does not take are a loss for the desktop, which can come at any
/// moment.
#[test]
fn a_line_that_a_shutdown_interrupts_does_not_go_on_in_the_desktop() {
    let mut s = signed_in();
    line(&mut s, 5000, [4]);
    behind(&mut s);
    reply(&mut s, Kind::Shutdown);
    displayed(&mut s, 5010);
    s.clock(5020 * MS);
    line(&mut s, 5030, [5, 6]);
    reply(&mut s, Kind::Refused);
    assert!(!s.protected());
    revealed(&mut s, 5060);
    line(&mut s, 5530, [7, usage::ENTER]);
    assert!(behind(&mut s).is_empty());
}

/// A line on the desktop loses its middle with the mouse, or loses nothing. Then something
/// covers it, and the person answers that. Gives the time when the desktop is seen again.
type Cover = fn(&mut State) -> u64;
const COVERS: [(&str, Cover); 6] = [
    ("password", |s| {
        prompt(s, 9, 5200);
        line(s, 6000, [4, usage::ENTER]);
        revealed(s, 6020);
        6020
    }),
    ("prompt cancelled", |s| {
        prompt(s, 9, 5200);
        line(s, 6000, [usage::ESCAPE]);
        revealed(s, 6000);
        6000
    }),
    ("two prompts", |s| {
        prompt(s, 9, 5200);
        assert_eq!(s.prompt(10, &[0; 16], asked()), OK);
        line(s, 6000, [4, usage::ENTER]);
        revealed(s, 6030);
        assert!(s.prompt_displayed(10, 6030 * MS));
        line(s, 6600, [4, usage::ENTER]);
        assert_eq!(answers(s).len(), 2);
        revealed(s, 6620);
        6620
    }),
    ("review", |s| {
        review(s, 5200);
        stroke(s, 6000, O);
        revealed(s, 6000);
        6000
    }),
    ("lock", |s| {
        let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f];
        chord_at(s, 5300 * MS, &keys);
        s.login_message(&mut [0; CAP]).unwrap();
        displayed(s, 5310);
        reply(s, Kind::Locked);
        displayed(s, 5320);
        line(s, 5900, [4, 5, usage::ENTER]);
        assert_eq!(phase(s), Phase::Checking);
        s.login_message(&mut [0; CAP]).unwrap();
        reply(s, Kind::Accepted);
        revealed(s, 6500);
        6500
    }),
    ("link", |s| {
        let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x0a];
        chord_at(s, 5300 * MS, &keys);
        displayed(s, 5310);
        line(s, 5900, [usage::ESCAPE]);
        revealed(s, 5900);
        5900
    }),
];

/// Whatever is over the line hides it. So Return waits until the person could look at it,
/// but only if a part was lost.
#[test]
fn the_wait_begins_anew_when_nothing_covers_the_line() {
    for (name, cover) in COVERS {
        for lost in [true, false] {
            for after in [60, 499, 500] {
                let mut s = signed_in();
                line(&mut s, 5000, [21, 16]);
                assert_eq!(behind(&mut s), [21, 16]);
                if lost {
                    s.device_closed(true, 5100 * MS);
                }
                let at = cover(&mut s);
                assert!(!s.protected() && !s.boxed(DESKTOP) && !s.reviewing());
                stroke(&mut s, at + after, usage::ENTER);
                let counts = !lost || after == 500;
                let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
                assert_eq!(behind(&mut s), expected, "{name} {lost} {after}");
            }
        }
    }
}

/// Something that comes by itself at 5020, in the middle of a line, and how the person closes
/// it after a pause. Gives the time when the line can be seen again.
type Comes = fn(&mut State);
const COMING: [(&str, Comes, Cover); 4] = [
    (
        "prompt",
        |s| prompt(s, 9, 5020),
        |s| {
            line(s, 6000, [4, usage::ENTER]);
            revealed(s, 6020);
            6020
        },
    ),
    (
        "two prompts",
        |s| {
            prompt(s, 9, 5020);
            assert_eq!(s.prompt(10, &[0; 16], asked()), OK);
        },
        |s| {
            line(s, 6000, [usage::ESCAPE]);
            revealed(s, 6000);
            assert!(s.prompt_displayed(10, 6000 * MS));
            line(s, 6600, [usage::ESCAPE]);
            revealed(s, 6600);
            6600
        },
    ),
    (
        "review",
        |s| review(s, 5020),
        |s| {
            stroke(s, 6000, O);
            revealed(s, 6000);
            6000
        },
    ),
    (
        "lock",
        |s| {
            reply(s, Kind::RequestLock);
            displayed(s, 5020);
            reply(s, Kind::Locked);
            displayed(s, 5020);
        },
        |s| {
            line(s, 6000, [4, 5, usage::ENTER]);
            s.login_message(&mut [0; CAP]).unwrap();
            reply(s, Kind::Accepted);
            revealed(s, 6100);
            6100
        },
    ),
];
/// Return comes `after` the line can be seen again. Whether it runs the line.
fn runs(s: &mut State, close: Cover, after: u64) -> bool {
    behind(s);
    let at = close(s);
    assert!(!s.protected() && !s.boxed(s.front()) && !s.reviewing());
    behind(s);
    stroke(s, at + after, usage::ENTER);
    behind(s) == [usage::ENTER]
}

/// The box does not take the rest of the line, so the line has lost it.
#[test]
fn what_a_box_did_not_hear_is_missing_in_the_line() {
    let typed: [(&str, bool, Comes); 5] = [
        ("nothing", false, |_| ()),
        ("Shift", false, |s| stroke(s, 5030, usage::LEFT_SHIFT)),
        ("letters", true, |s| {
            line(s, 5030, [5, 6]);
        }),
        // It was erasing the line.
        ("a held key", true, |s| {
            for at in (5400..5500).step_by(33) {
                event(s, at, input::KEY, usage::BACKSPACE, 2);
            }
        }),
        ("a lost keyboard", true, |s| {
            s.clock(5400 * MS);
            s.reset_reader(false);
            if s.greeter().is_some() {
                displayed(s, 5400);
            }
        }),
    ];
    for screen in [1, DESKTOP] {
        for (name, comes, close) in COMING {
            if screen == 1 && !name.contains("prompt") {
                continue;
            }
            for (what, lost, typed) in typed {
                if (name, what) == ("review", "a lost keyboard") {
                    // That ends it.
                    continue;
                }
                for after in [60, 499, 500] {
                    let mut s = signed_in();
                    s.switch(screen, 3000 * MS);
                    s.sent_state();
                    line(&mut s, 4000, [21, 16]);
                    press(&mut s, 5000, usage::BACKSPACE);
                    assert_eq!(behind(&mut s), [21, 16, usage::BACKSPACE]);
                    comes(&mut s);
                    typed(&mut s);
                    release(&mut s, 5500, usage::BACKSPACE);
                    let counts = !lost || after == 500;
                    let runs = runs(&mut s, close, after);
                    assert_eq!(runs, counts, "{screen} {name} {what} {after}");
                }
            }
        }
    }
}

/// The person asked for the form, so it takes what they type at once. Only what they type
/// before it is there goes nowhere.
#[test]
fn a_form_that_the_person_asked_for_costs_a_pause_only_for_keys_it_missed() {
    let forms: [(u16, Cover); 3] = [
        (0x0f, |s| {
            reply(s, Kind::Locked);
            displayed(s, 5040);
            line(s, 5050, [4, 5, usage::ENTER]);
            s.login_message(&mut [0; CAP]).unwrap();
            reply(s, Kind::Accepted);
            revealed(s, 5100);
            5100
        }),
        (0x14, |s| {
            line(s, 5050, [usage::ESCAPE]);
            revealed(s, 5050);
            5050
        }),
        (0x0a, |s| {
            line(s, 5050, [usage::ESCAPE]);
            revealed(s, 5050);
            5050
        }),
    ];
    for (code, close) in forms {
        let early: [(&str, Cover); 4] = [
            ("nothing", |_| 0),
            ("before it is painted", |s| {
                stroke(s, 5010, 4);
                displayed(s, 5020);
                0
            }),
            ("read after it is there", |s| {
                displayed(s, 5020);
                stroke(s, 5015, 4);
                0
            }),
            // It only says that it waits for `logind`.
            ("at a form that takes no keys", |s| {
                displayed(s, 5020);
                if phase(s) == Phase::Locking {
                    stroke(s, 5030, 4);
                }
                0
            }),
        ];
        for (what, early) in early {
            let mut s = signed_in();
            line(&mut s, 4000, [21, 16]);
            behind(&mut s);
            let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, code];
            chord_at(&mut s, 5000 * MS, &keys);
            s.login_message(&mut [0; CAP]).unwrap();
            early(&mut s);
            displayed(&mut s, 5020);
            let waits = phase(&s) == Phase::Locking;
            let hears = what == "nothing" || what.contains("takes no") && !waits;
            assert_eq!(runs(&mut s, close, 60), hears, "{code} {what}");
        }
    }
}

/// While `logind` answers, the form takes no key. What is pressed or lost then can be the
/// beginning of a line for the desktop.
#[test]
fn what_is_lost_while_logind_answers_is_missing_in_the_line() {
    let losses: [(&str, Comes); 4] = [
        ("nothing", |_| ()),
        ("a letter", |s| stroke(s, 6000, 4)),
        ("the mouse", |s| {
            s.clock(6000 * MS);
            s.reset_reader(true);
        }),
        ("the keyboard", |s| {
            s.clock(6000 * MS);
            s.reset_reader(false);
        }),
    ];
    let asked = |s: &mut State| s.login_message(&mut [0; CAP]).unwrap().unwrap();
    for waits in [Phase::Locking, Phase::Checking, Phase::Linking] {
        for (what, loss) in losses {
            for after in [60, 499, 500] {
                let mut s = signed_in();
                line(&mut s, 4000, [21, 16]);
                behind(&mut s);
                let key = if waits == Phase::Linking { 0x0a } else { 0x0f };
                chord_at(&mut s, 5000 * MS, &[usage::LEFT_CTRL, usage::LEFT_ALT, key]);
                if waits == Phase::Linking {
                    displayed(&mut s, 5020);
                    stroke(&mut s, 5600, 0x27);
                }
                asked(&mut s);
                displayed(&mut s, 5610);
                if waits == Phase::Checking {
                    reply(&mut s, Kind::Locked);
                    displayed(&mut s, 5620);
                    line(&mut s, 5700, [4, 5, usage::ENTER]);
                    asked(&mut s);
                    displayed(&mut s, 5800);
                }
                assert_eq!(phase(&s), waits);
                loss(&mut s);
                displayed(&mut s, 6010);
                let close: Cover = |s| {
                    if phase(s) == Phase::Linking {
                        reply(s, Kind::Linked);
                    } else {
                        if phase(s) == Phase::Locking {
                            reply(s, Kind::Locked);
                            displayed(s, 7000);
                        }
                        if phase(s) == Phase::Entry {
                            // A lost device calls a login off, so the password comes again.
                            line(s, 7600, [4, 5, usage::ENTER]);
                            s.login_message(&mut [0; CAP]).unwrap();
                        }
                        reply(s, Kind::Accepted);
                    }
                    revealed(s, 8000);
                    8000
                };
                let counts = what == "nothing" || after == 500;
                let runs = runs(&mut s, close, after);
                assert_eq!(runs, counts, "{waits:?} {what} {after}");
            }
        }
    }
}

/// The login form behind a console does not matter for it.
#[test]
fn a_form_on_another_screen_costs_a_console_no_pause() {
    let mut s = greeted();
    s.switch(1, 1000 * MS);
    revealed(&mut s, 1000);
    prompt(&mut s, 9, 1000);
    line(&mut s, 2000, [4]);
    assert_eq!(s.shown_box(1).unwrap().typed, 1);
    s.clock(2100 * MS);
    s.reset_reader(true);
    stroke(&mut s, 2200, usage::ESCAPE);
    revealed(&mut s, 2200);
    stroke(&mut s, 2260, usage::ENTER);
    assert_eq!(behind(&mut s), [usage::ENTER]);
}

/// Ctrl+O is not the letter that allows.
#[test]
fn a_chord_does_not_answer_a_review() {
    for modifier in [usage::LEFT_CTRL, usage::LEFT_SUPER, usage::LEFT_SHIFT] {
        let mut s = before(DESKTOP);
        review(&mut s, 1000);
        s.sent_state();
        press(&mut s, 2000, modifier);
        stroke(&mut s, 2010, O);
        assert!(s.reviewing(), "{modifier}");
        assert!(choices(&mut s).is_empty());
        release(&mut s, 2020, modifier);
        stroke(&mut s, 2030, O);
        assert_eq!(choices(&mut s), [Choice::Once]);
    }
}

/// F8 changes the layout, and the form takes no key until it shows that.
#[test]
fn a_key_before_the_new_layout_is_shown_is_missing_in_the_line() {
    for early in [None, Some(5055), Some(5065)] {
        let mut s = signed_in();
        line(&mut s, 4000, [21, 16]);
        behind(&mut s);
        let keys = [usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f];
        chord_at(&mut s, 5000 * MS, &keys);
        s.login_message(&mut [0; CAP]).unwrap();
        displayed(&mut s, 5020);
        reply(&mut s, Kind::Locked);
        displayed(&mut s, 5040);
        stroke(&mut s, 5050, usage::F1 + 7);
        if early == Some(5055) {
            stroke(&mut s, 5055, 4);
        }
        displayed(&mut s, 5070);
        if early == Some(5065) {
            // Pressed before, and read only now.
            stroke(&mut s, 5065, 4);
        }
        assert_eq!(dots(&s), 0);
        let unlock: Cover = |s| {
            line(s, 5080, [4, 5, usage::ENTER]);
            s.login_message(&mut [0; CAP]).unwrap();
            reply(s, Kind::Accepted);
            revealed(s, 5200);
            5200
        };
        assert_eq!(runs(&mut s, unlock, 60), early.is_none(), "{early:?}");
    }
}

/// Super+F6 asks for a desktop that is not there yet. What is typed meanwhile goes nowhere,
/// and its rest must not run on the console, nor in the desktop if that comes after all.
#[test]
fn what_is_typed_while_the_desktop_starts_is_missing_after_it() {
    for comes in [false, true] {
        for typed in [false, true] {
            for after in [60, 499, 500] {
                let mut s = attached(false);
                s.switch(1, 0);
                s.supervise_desktop(false, 0);
                chord_at(&mut s, 1000 * MS, &[usage::LEFT_SUPER, F6]);
                assert!(s.start_deadline().is_some());
                stroke(&mut s, 1050, usage::LEFT_SHIFT);
                if typed {
                    line(&mut s, 1100, [21, 16]);
                }
                if comes {
                    s.register_desktop().unwrap();
                    assert_eq!(s.poll_start(1200 * MS), Ok(true));
                    s.sent_state();
                } else {
                    s.clock(1200 * MS);
                    assert!(s.poll_start(20_000 * MS).is_err());
                    s.uncovered(1200 * MS);
                }
                s.take();
                stroke(&mut s, 1200 + after, usage::ENTER);
                let counts = !typed || after == 500;
                let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
                assert_eq!(behind(&mut s), expected, "{comes} {typed} {after}");
            }
        }
    }
}

/// What repeats under a box that takes keys is the box's, and what hangs is nobody's.
#[test]
fn not_every_repeat_under_a_box_is_missing_in_the_line() {
    for hangs in [false, true] {
        let mut s = before(1);
        let pressed = if hangs { 1000 } else { 13_000 };
        if hangs {
            press(&mut s, pressed, 4);
        }
        prompt(&mut s, 9, 12_000);
        if !hangs {
            press(&mut s, pressed, 4);
            assert_eq!(s.shown_box(1).unwrap().typed, 1);
        }
        for at in (13_400..13_600).step_by(33) {
            event(&mut s, at, input::KEY, 4, 2);
        }
        stroke(&mut s, 13_600, usage::ESCAPE);
        assert_eq!(answers(&mut s), [None]);
        revealed(&mut s, 13_600);
        behind(&mut s);
        stroke(&mut s, 13_660, usage::ENTER);
        assert_eq!(behind(&mut s), [usage::ENTER], "hangs: {hangs}");
    }
}

/// `dispd` keeps no more keys in mind than this, and does not pass on one more.
#[test]
fn a_key_too_many_is_missing_in_the_line() {
    for more in [0, 1] {
        let mut s = before(1);
        let codes = 300..300 + HELD_MAX as u16 + more;
        for code in codes.clone() {
            press(&mut s, 1000, code);
        }
        assert_eq!(behind(&mut s).len(), HELD_MAX);
        for code in codes {
            release(&mut s, 1100, code);
        }
        stroke(&mut s, 1200, usage::ENTER);
        let expected: &[u16] = if more == 0 { &[usage::ENTER] } else { &[] };
        assert_eq!(behind(&mut s), expected);
        stroke(&mut s, 1700, usage::ENTER);
        assert_eq!(behind(&mut s), [usage::ENTER]);
    }
}

/// The same on a console, where only prompts come.
#[test]
fn a_prompt_over_a_console_hides_its_line_too() {
    for (name, cover) in &COVERS[..3] {
        for (lost, after) in [(true, 60), (true, 499), (true, 500), (false, 60)] {
            let mut s = before(1);
            if lost {
                s.device_closed(true, 5100 * MS);
            }
            let at = cover(&mut s);
            behind(&mut s);
            stroke(&mut s, at + after, usage::ENTER);
            let counts = !lost || after == 500;
            let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
            assert_eq!(behind(&mut s), expected, "{name} {lost} {after}");
        }
    }
}

/// The prompt is answered, but its picture is on the screen for some time yet.
#[test]
fn a_line_is_covered_until_the_box_is_gone_from_the_screen() {
    for (at, counts) in [(6521, false), (6899, false), (6900, true)] {
        let mut s = before(DESKTOP);
        s.device_closed(true, 5100 * MS);
        prompt(&mut s, 9, 5200);
        line(&mut s, 6000, [4, usage::ENTER]);
        revealed(&mut s, 6400);
        stroke(&mut s, at, usage::ENTER);
        let expected: &[u16] = if counts { &[usage::ENTER] } else { &[] };
        assert_eq!(behind(&mut s), expected, "{at}");
    }
}

/// The rest of a password after the form began anew is not the password.
#[test]
fn a_form_that_begins_anew_waits() {
    let mut s = greeted();
    line(&mut s, 1000, [4, usage::ENTER, 5]);
    s.device_closed(true, 1060 * MS);
    displayed(&mut s, 1070);
    line(&mut s, 1080, [6, usage::ENTER, 7]);
    let form = s.greeter().unwrap();
    assert!(form.name.is_empty() && !form.password);
}

/// The person's click on Shut down… asks for the box, and nothing else does.
#[test]
fn a_click_on_the_form_counts_after_half_a_second() {
    for (down, counts) in [(599, false), (600, true)] {
        let mut s = greeted();
        let (left, top) = crate::login::origin(W, FULL_H);
        let (x, y, w, h) = crate::login::SHUTDOWN_BUTTON;
        let to = (left + x + w / 2, top + y + h / 2);
        event(&mut s, 200, input::REL, 0, to.0 as i32 - (W / 2) as i32);
        event(
            &mut s,
            201,
            input::REL,
            1,
            to.1 as i32 - (FULL_H / 2) as i32,
        );
        event(&mut s, down, input::BUTTON, 1, 1);
        event(&mut s, down + 1, input::BUTTON, 1, 0);
        assert_eq!(s.power_box(), counts, "{down} ms");
        if counts {
            displayed(&mut s, 610);
            stroke(&mut s, 620, 4);
            assert_eq!(s.greeter().unwrap().power.unwrap().admin, "a");
        }
    }
}

/// Prompts and reviews come at any moment in what a person types, and are on the screen a
/// little later. Every answer is all that was typed since a pause, and after that box could
/// be read.
#[test]
fn no_walk_finds_an_answer_that_was_typed_for_something_else() {
    let mut seed = 0x9e37_79b1_u32;
    let mut next = |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        u64::from(seed % n)
    };
    let (mut passwords, mut chosen, mut nowhere) = (0, 0, 0);
    let mut s = before(DESKTOP);
    let (mut now, mut last) = (1000, 0);
    // What the box should have by now, and since when it can be seen.
    let mut typed: Option<Vec<u8>> = None;
    let mut seen = None;
    for id in 0..20_000 {
        let covered = s.boxed(DESKTOP) || s.reviewing();
        now += match next(12) {
            0 => 499,
            1 => 500,
            2 => 700,
            _ => 5 + next(60),
        };
        match next(10) {
            0 if !covered => {
                if next(2) == 0 {
                    s.review(snow(), (9, 18)).unwrap();
                } else {
                    assert_eq!(s.prompt(id, &[0; 16], asked()), OK);
                }
                (typed, seen) = (None, None);
            }
            1..4 if covered && seen.is_none() => {
                seen = Some(now);
                if let Some(id) = s.prompt_id() {
                    assert!(s.prompt_displayed(id, now * MS));
                } else {
                    s.review_view().unwrap().arm(now * MS);
                }
            }
            _ => {
                let code = [4, 5, O, usage::ENTER][next(4) as usize];
                stroke(&mut s, now, code);
                let read = seen.is_some_and(|seen| now >= seen + 500);
                if typed.is_none() && read && now >= last + 500 {
                    typed = Some(Vec::new());
                }
                last = now;
                let actions = s.take();
                let (mut choice, mut answer) = (None, None);
                for action in actions {
                    match action {
                        Action::Consent { choice: c, .. } => choice = Some(c),
                        Action::Answer { answer: a, .. } => answer = Some(a),
                        _ => {}
                    }
                }
                match &mut typed {
                    _ if !covered => assert!(choice.is_none() && answer.is_none()),
                    None => {
                        nowhere += 1;
                        assert!(choice.is_none() && answer.is_none());
                        assert!(s.reviewing() || s.shown_box(DESKTOP).unwrap().typed == 0);
                    }
                    Some(typed) if code == usage::ENTER => {
                        assert!(choice.is_none());
                        if let Some(Answer::Password(p)) = answer {
                            assert_eq!(p.as_bytes(), typed);
                            passwords += 1;
                        } else {
                            assert!(answer.is_none() && s.reviewing());
                        }
                    }
                    Some(typed) => {
                        assert!(answer.is_none());
                        typed.push(match code {
                            4 => b'a',
                            5 => b'b',
                            _ => b'o',
                        });
                        chosen += usize::from(choice.is_some());
                        assert!(choice.is_none_or(|c| c == Choice::Once && code == O));
                    }
                }
                if covered && !s.boxed(DESKTOP) && !s.reviewing() {
                    (typed, seen) = (None, None);
                    revealed(&mut s, now);
                }
            }
        }
        assert!(typed.is_none() || typed.as_ref().is_some_and(|t| t.len() < 250));
    }
    assert!(passwords > 100 && chosen > 100, "{passwords} {chosen}");
    assert!(nowhere > 1000, "{nowhere} keys went nowhere");
}
