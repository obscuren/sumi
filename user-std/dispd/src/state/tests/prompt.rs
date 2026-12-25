//! The admin box (plan 7d Task 5): `dispd` draws it for `privd`, it takes every key until
//! Enter or Esc, shows `■ admin` and the row while shown, over a borrow too, and outlives
//! taking a borrowed screen back.

use super::*;

const IDS: BorrowIds = BorrowIds {
    control: 501,
    input: 502,
};

const KEY_A: u16 = 0x04;
const KEY_B: u16 = 0x05;
const ENTER: u16 = 0x28;
const ESCAPE: u16 = 0x29;

fn asked(action: &str) -> Asked {
    Asked {
        program: "session 4".into(),
        user: "test".into(),
        action: action.into(),
    }
}

fn typed(s: &State, n: u8) -> Option<usize> {
    s.shown_box(n).map(|b| b.typed)
}

fn answers(actions: &[Action]) -> Vec<(u64, Option<Vec<u8>>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Answer { id, answer } => Some((
                *id,
                match answer {
                    Answer::Cancelled => None,
                    Answer::Password(p) => Some(p.as_bytes().to_vec()),
                },
            )),
            _ => None,
        })
        .collect()
}

fn log(actions: &[Action], line: &str) -> bool {
    actions.contains(&Action::Log(line.into()))
}

/// The box is drawn last in a pass that drew anything, after the row.
fn box_last(actions: &[Action], n: u8) -> bool {
    actions.ends_with(&[Action::Row, Action::Box { screen: n }])
}

fn borrowed(log_frames: bool) -> State {
    let mut s = attached(log_frames);
    let req = Borrow {
        width: 320,
        height: 200,
        format: FORMAT_32,
        aspect: ASPECT_SQUARE,
    };
    let (n, g) = s.plan_borrow(101, &req).unwrap();
    s.start_borrow(n, IDS, g);
    s.take();
    s
}

/// A box on the screen in front takes every key that is not `dispd`'s own: characters (by
/// the `us` layout, Shift counts) go into its password, Backspace takes one out, Enter
/// answers with the password, Esc cancels; nothing reaches the screen's program, nor the
/// mouse. The switch keys still work, and the box stays with its screen.
#[test]
fn box_takes_all_keys() {
    let mut s = attached(true);
    // A key held before the box is released to the screen when the box appears.
    s.input(&key(KEY_B, 1));
    s.take();
    assert_eq!(s.prompt(7, &[0; 16], asked("restart the driver i8042")), OK);
    s.has_been_read();
    let a = s.take();
    assert!(log(&a, "prompt on 1"), "{a:?}");
    assert!(log(&a, "screen 1 mark admin"), "{a:?}");
    assert_eq!(keys_to(&a, 101), [(KEY_B, 0)]);
    assert!(box_last(&a, 1), "{a:?}");
    assert_eq!(s.mark(1), Mark::Admin);
    let shown = s.shown_box(1).unwrap();
    assert_eq!(
        (shown.program, shown.user, shown.action),
        ("session 4", "test", "restart the driver i8042")
    );
    s.input(&key(KEY_B, 0));

    chord(&mut s, &[KEY_A]);
    chord(&mut s, &[usage::LEFT_SHIFT, KEY_B]);
    chord(&mut s, &[KEY_B]);
    s.input(&InputEvent {
        time_ns: 7,
        kind: input::BUTTON,
        code: 0x110,
        value: 1,
    });
    assert_eq!(typed(&s, 1), Some(3));
    chord(&mut s, &[usage::BACKSPACE]);
    assert_eq!(typed(&s, 1), Some(2));
    let a = s.take();
    assert!(keys_to(&a, 101).is_empty(), "{a:?}");
    assert!(
        !a.iter()
            .any(|x| matches!(x, Action::Send { conn: 101, .. }))
    );
    assert!(box_last(&a, 1), "every key redraws the box: {a:?}");

    // Away and back: the box waits on 1, keys reach 2, and it is drawn again on the way back.
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1 + 1]);
    assert_eq!(s.front(), 2);
    chord(&mut s, &[KEY_A]);
    let a = s.take();
    assert_eq!(keys_to(&a, 102), [(KEY_A, 1), (KEY_A, 0)]);
    assert!(!a.contains(&Action::Box { screen: 1 }));
    assert_eq!(s.mark(1), Mark::Admin);
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
    let a = s.take();
    assert!(box_last(&a, 1), "{a:?}");
    assert!(
        !a.iter().any(|x| matches!(x, Action::Check { .. })),
        "the framebuffer holds the box: no check: {a:?}"
    );

    // What is typed right after the way back may be for the console.
    chord(&mut s, &[KEY_A, ENTER]);
    assert!(answers(&s.take()).is_empty());
    s.has_been_read();
    chord(&mut s, &[ENTER]);
    let a = s.take();
    assert_eq!(answers(&a), [(7, Some(b"aB".to_vec()))]);
    assert!(log(&a, "screen 1 mark none"), "{a:?}");
    assert!(a.contains(&Action::Copy {
        screen: 1,
        rects: vec![s.whole()]
    }));
    assert!(a.contains(&Action::Row));
    assert!(!a.contains(&Action::Box { screen: 1 }));
    assert_eq!(s.shown_box(1).map(|_| ()), None);
    assert_eq!(s.mark(1), Mark::None);
    // Keys reach the screen again, after a pause: the box dropped a part of a line.
    chord(&mut s, &[KEY_A]);
    assert!(keys_to(&s.take(), 101).is_empty());
    chord_at(&mut s, 1_000_000_000, &[KEY_A]);
    assert_eq!(keys_to(&s.take(), 101), [(KEY_A, 1), (KEY_A, 0)]);
}

/// One box at a time per screen; the next is shown when the first is answered; Esc cancels;
/// a ticket no screen has is `NOT_FOUND`; past [`BOXES_MAX`] boxes, `BUSY`; a box whose asker
/// went away is dropped without an answer.
#[test]
fn boxes_queue() {
    let mut s = attached(true);
    assert_eq!(s.prompt(1, &ticket(2), asked("one")), OK);
    assert_eq!(s.prompt(2, &ticket(2), asked("two")), OK);
    assert_eq!(s.prompt(3, &[9; 16], asked("three")), NOT_FOUND);
    let a = s.take();
    assert!(log(&a, "prompt on 2"), "{a:?}");
    assert!(!a.contains(&Action::Box { screen: 2 }), "2 is not in front");
    assert_eq!(s.shown_box(2).unwrap().action, "one");
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1 + 1]);
    assert!(box_last(&s.take(), 2));
    s.has_been_read();
    chord(&mut s, &[ESCAPE]);
    let a = s.take();
    assert_eq!(answers(&a), [(1, None)]);
    assert!(log(&a, "prompt on 2"), "the second one: {a:?}");
    assert!(!log(&a, "screen 2 mark none"), "still admin: {a:?}");
    assert!(box_last(&a, 2), "{a:?}");
    // The next box (another size) comes over the screen's picture again, not over the
    // remains of the first one.
    let copy = a
        .iter()
        .position(|x| matches!(x, Action::Copy { screen: 2, .. }));
    let boxed = a.iter().position(|x| *x == Action::Box { screen: 2 });
    assert!(
        copy.is_some() && copy < boxed,
        "picture before the next box: {a:?}"
    );
    assert_eq!(s.shown_box(2).unwrap().action, "two");
    s.prompt_gone(2);
    let a = s.take();
    assert!(answers(&a).is_empty());
    assert!(log(&a, "screen 2 mark none"), "{a:?}");
    assert_eq!(s.mark(2), Mark::None);

    for id in 0..BOXES_MAX as u64 {
        assert_eq!(s.prompt(100 + id, &ticket(3), asked("many")), OK);
    }
    assert_eq!(s.prompt(999, &ticket(3), asked("one more")), BUSY);
}

#[test]
fn first_log_attachment_preserves_a_pending_zero_ticket_prompt() {
    let mut s = state(false);
    s.supervise_desktop(true, 0);
    assert!(s.take_start());
    assert_eq!(s.prompt(7, &[0; 16], asked("restart the driver i8042")), OK);
    s.has_been_read();
    chord(&mut s, &[KEY_A]);
    assert_eq!(s.attach(112, LOG_SCREEN, ticket(LOG_SCREEN)), OK);
    assert_eq!(typed(&s, LOG_SCREEN), Some(1));
    assert_eq!(s.attach(101, 1, ticket(1)), OK);
    s.register_desktop().unwrap();
    assert_eq!(s.poll_start(1), Ok(false));
    assert_eq!(s.front(), LOG_SCREEN);
    assert_eq!(s.mark(LOG_SCREEN), Mark::Admin);
    assert!(box_last(&s.take_for_display(true), LOG_SCREEN));
    chord(&mut s, &[KEY_B]);
    chord(&mut s, &[ENTER]);
    assert_eq!(
        answers(&s.take_for_display(true)),
        [(7, Some(b"ab".to_vec()))]
    );
    assert_eq!(s.poll_start(2), Ok(true));
}

#[test]
fn recovery_log_does_not_redirect_private_input() {
    let mut s = attached(false);
    assert_eq!(
        s.prompt(7, &ticket(1), asked("restart the driver i8042")),
        OK
    );
    s.has_been_read();
    chord(&mut s, &[KEY_A]);
    assert_eq!(s.show_recovery_log(1), BUSY);
    assert_eq!(s.front(), 1);
    assert_eq!(typed(&s, 1), Some(1));
    s.prompt_gone(7);
    assert_eq!(
        s.prompt(8, &ticket(LOG_SCREEN), asked("restart the driver i8042")),
        OK
    );
    assert_eq!(s.show_recovery_log(2), BUSY);
    assert_eq!(s.front(), 1);
    s.prompt_gone(8);
    s.require_login();
    s.register_desktop().unwrap();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    assert_eq!(s.front(), DESKTOP);
    assert!(s.protected());
    assert_eq!(s.show_recovery_log(3), BUSY);
    assert_eq!(s.front(), DESKTOP);
}

#[test]
fn automatic_startup_never_redirects_admin_input() {
    for case in 0..6 {
        let mut s = state(false);
        if case < 3 {
            s.supervise_desktop(true, 0);
        } else {
            use sumi_proto::screen::login::{Kind, Message};
            s.require_login();
            s.supervise_login_boot(0);
            assert!(s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
            s.login_service_ready(1);
        }
        assert!(s.take_start());
        let deadline = s.start_deadline().unwrap();
        assert_eq!(s.attach(112, LOG_SCREEN, ticket(LOG_SCREEN)), OK);
        // All three events may be in the same drain, before any draw.
        assert_eq!(s.prompt(7, &[0; 16], asked("restart the driver i8042")), OK);
        s.has_been_read();
        assert_eq!(s.attach(101, 1, ticket(1)), OK);
        assert_eq!(s.front(), LOG_SCREEN);
        s.register_desktop().unwrap();
        assert_eq!(s.poll_start(1), Ok(false));
        assert_eq!(s.front(), LOG_SCREEN);
        chord(&mut s, &[KEY_A]);
        assert_eq!(typed(&s, LOG_SCREEN), Some(1));
        match case % 3 {
            0 => {
                s.prompt_gone(7);
                assert_eq!(s.poll_start(2), Ok(true));
                assert_eq!(s.front(), DESKTOP);
            }
            1 => {
                chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
                assert_eq!(s.poll_start(2), Ok(false));
                assert_eq!(s.front(), 1);
            }
            _ => {
                assert!(s.poll_start(deadline).is_err());
                s.prompt_gone(7);
                assert_eq!(s.poll_start(deadline + 1), Ok(false));
                assert_eq!(s.front(), LOG_SCREEN);
            }
        }
    }
}

#[test]
fn splash_keeps_the_admin_box_above_fresh_log_damage() {
    let mut s = state(false);
    s.supervise_desktop(true, 0);
    assert!(s.take_start());
    assert_eq!(s.attach(112, LOG_SCREEN, ticket(LOG_SCREEN)), OK);
    s.take_for_display(true);
    assert!(s.splash_visible());

    // A zero ticket targets the screen in front, even during startup.
    assert_eq!(s.prompt(7, &[0; 16], asked("restart the driver i8042")), OK);
    assert!(!s.splash_visible());
    assert!(box_last(&s.take_for_display(true), LOG_SCREEN));
    s.damage(112, &[s.whole()]);
    let actions = s.take_for_display(true);
    assert!(sent(&actions, 112, &Event::Shown));
    assert!(actions.contains(&Action::Copy {
        screen: LOG_SCREEN,
        rects: vec![s.whole()],
    }));
    assert_eq!(s.mark(LOG_SCREEN), Mark::Admin);
    assert!(box_last(&actions, LOG_SCREEN), "{actions:?}");

    s.prompt_gone(7);
    assert!(s.splash_visible());
}

/// Over a borrowed screen the box brings the status row back (with `■ admin`) and is drawn
/// after every present; when it goes, the picture is shown again and the row hidden.
#[test]
fn box_brings_row_back_over_borrow() {
    let mut s = borrowed(true);
    assert!(s.row_hidden());
    assert_eq!(s.prompt(5, &ticket(1), asked("run devctl as root")), OK);
    s.has_been_read();
    assert!(!s.row_hidden());
    let a = s.take();
    assert!(box_last(&a, 1), "{a:?}");
    assert_eq!(s.mark(1), Mark::Admin);

    s.present(
        IDS.control,
        0,
        &[Rect {
            x: 0,
            y: 0,
            w: 320,
            h: 200,
        }],
    );
    let a = s.take();
    let at = a
        .iter()
        .position(|x| matches!(x, Action::Present { .. }))
        .expect("the present is copied");
    assert!(at < a.len() - 2 && box_last(&a, 1), "{a:?}");
    // Keys go to the box, not the borrower.
    chord(&mut s, &[KEY_A]);
    assert!(keys_to(&s.take(), IDS.input).is_empty());

    chord(&mut s, &[ESCAPE]);
    let a = s.take();
    assert_eq!(answers(&a), [(5, None)]);
    assert!(s.row_hidden());
    assert!(a.contains(&Action::Bars), "{a:?}");
    assert!(
        a.iter()
            .any(|x| matches!(x, Action::Present { buffer: 0, .. })),
        "{a:?}"
    );
    assert!(!a.contains(&Action::Row));
    assert!(!a.contains(&Action::Box { screen: 1 }));
}

/// Ctrl+Alt+Backspace takes the borrowed screen back from under the box: the borrow ends,
/// the console is shown, and the box stays, drawn over it (with no check of the console's
/// buffer, which the box covers), still answering.
#[test]
fn take_back_leaves_box() {
    let mut s = borrowed(true);
    assert_eq!(s.prompt(5, &[0; 16], asked("run devctl as root")), OK);
    s.has_been_read();
    s.take();
    chord(
        &mut s,
        &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::BACKSPACE],
    );
    let a = s.take();
    assert!(log(&a, "borrow on 1 ended (taken back)"), "{a:?}");
    assert!(log(&a, "box still shown on 1"), "{a:?}");
    assert!(a.contains(&Action::EndBorrow {
        control: IDS.control
    }));
    assert!(sent(&a, 101, &Event::TakeBack));
    assert!(box_last(&a, 1), "{a:?}");
    assert!(s.shown_box(1).is_some());
    assert_eq!(typed(&s, 1), Some(0), "Backspace of the chord is not typed");
    // The console's answer to `Front` is copied, and the box drawn over it, unchecked.
    s.damage(101, &[s.whole()]);
    let a = s.take();
    assert!(
        !a.iter().any(|x| matches!(x, Action::Check { .. })),
        "{a:?}"
    );
    assert!(box_last(&a, 1), "{a:?}");
    chord(&mut s, &[ESCAPE]);
    assert_eq!(answers(&s.take()), [(5, None)]);
}

/// Ruling T5-I1: when the asker goes away (`privd` cancels a box whose requester left), the
/// box comes down at once (`box on N withdrawn`), its screen's own mark comes back, and the
/// keys typed after it answer nothing: after a pause they are the screen's again.
#[test]
fn withdrawn_box_answers_nothing() {
    let mut s = attached(true);
    assert_eq!(s.prompt(9, &[0; 16], asked("run devctl as root")), OK);
    chord(&mut s, &[KEY_A]);
    s.take();
    s.prompt_gone(9);
    let a = s.take();
    assert!(log(&a, "box on 1 withdrawn"), "{a:?}");
    assert!(log(&a, "screen 1 mark none"), "{a:?}");
    assert!(answers(&a).is_empty(), "{a:?}");
    assert_eq!(s.shown_box(1), None);
    assert_ne!(s.mark(1), Mark::Admin);
    // The rest of what was typed to the box.
    chord(&mut s, &[KEY_B]);
    chord(&mut s, &[ENTER]);
    let a = s.take();
    assert!(answers(&a).is_empty() && keys_to(&a, 101).is_empty());
    chord_at(&mut s, LATER, &[KEY_B]);
    chord_at(&mut s, LATER, &[ENTER]);
    let a = s.take();
    assert!(answers(&a).is_empty(), "{a:?}");
    assert_eq!(
        keys_to(&a, 101),
        [(KEY_B, 1), (KEY_B, 0), (ENTER, 1), (ENTER, 0)]
    );
}

#[test]
fn withdrawal_does_not_send_password_keys_to_the_revealed_console_or_borrower() {
    for mut s in [attached(true), borrowed(true)] {
        s.require_visible_prompt();
        assert_eq!(s.prompt(7, &[0; 16], asked("test")), OK);
        s.has_been_read();
        s.take();
        assert!(s.prompt_displayed(7, 1));
        chord(&mut s, &[KEY_A]);
        assert_eq!(typed(&s, 1), Some(1));
        s.take();
        s.prompt_gone(7);
        let input = |a: &Action| {
            matches!(
                a,
                Action::Send {
                    event: Event::Input(_),
                    ..
                }
            )
        };
        assert!(!s.replacement_displayed(5)); // Finishes the last dot, before the redraw.
        chord(&mut s, &[KEY_B]);
        assert!(!s.take().iter().any(input));
        s.replacement_painted();
        chord(&mut s, &[KEY_B]);
        assert!(!s.take().iter().any(input));
        assert!(s.replacement_displayed(9));
        chord(&mut s, &[KEY_B]); // Device timestamps precede the acknowledgement.
        assert!(!s.take().iter().any(input));
        chord_at(&mut s, 10, &[KEY_B]);
        assert!(!s.take().iter().any(input), "no pause yet");
        chord_at(&mut s, LATER, &[KEY_B]);
        assert!(s.take().iter().any(input));
    }
}

#[test]
fn display_loss_cancels_console_password_including_partial_text() {
    let mut s = attached(true);
    s.require_visible_prompt();
    assert_eq!(s.prompt(7, &[0; 16], asked("test")), OK);
    s.has_been_read();
    s.take();
    assert!(s.prompt_displayed(7, 1));
    chord(&mut s, &[KEY_A]);
    assert_eq!(typed(&s, 1), Some(1));
    s.output_lost();
    assert!(s.output_restored());
    assert_eq!(typed(&s, 1), None);
    assert_eq!(answers(&s.take()), vec![(7, None)]);
}

#[test]
fn replacing_a_console_cancels_the_old_boxes_and_fences_password_input() {
    let mut s = attached(true);
    s.require_visible_prompt();
    for id in [7, 8] {
        assert_eq!(s.prompt(id, &[0; 16], asked("test")), OK);
        s.has_been_read();
    }
    s.take();
    assert!(s.prompt_displayed(7, 1));
    chord(&mut s, &[KEY_A]);
    assert_eq!(typed(&s, 1), Some(1));
    s.take();
    assert_eq!(s.detach(101), Some(1));
    assert_eq!(s.attach(201, 1, [81; 16]), OK);
    s.replacement_displayed(5);
    chord(&mut s, &[KEY_B]);
    let actions = s.take();
    assert!(keys_to(&actions, 201).is_empty());
    assert_eq!(answers(&actions), vec![(7, None), (8, None)]);
    s.replacement_painted();
    s.replacement_displayed(9);
    chord(&mut s, &[KEY_B]);
    assert!(keys_to(&s.take(), 201).is_empty());
    chord_at(&mut s, 10, &[KEY_B]);
    assert!(keys_to(&s.take(), 201).is_empty(), "no pause yet");
    chord_at(&mut s, LATER, &[KEY_B]);
    assert_eq!(keys_to(&s.take(), 201), vec![(KEY_B, 1), (KEY_B, 0)]);
}

#[test]
fn admin_box_rejects_shortcuts_without_releasing_the_next_key() {
    let mut s = attached(true);
    assert_eq!(s.prompt(7, &[0; 16], asked("list processes")), OK);
    s.has_been_read();
    chord(&mut s, &[KEY_A]);
    s.take();
    for modifier in [usage::LEFT_SUPER, usage::LEFT_CTRL, usage::LEFT_ALT] {
        for code in [ENTER, usage::KP_ENTER, ESCAPE, usage::BACKSPACE] {
            chord(&mut s, &[modifier, code]);
            let actions = s.take();
            assert!(answers(&actions).is_empty(), "{modifier} {code}");
            assert!(keys_to(&actions, 101).is_empty());
            assert_eq!(typed(&s, 1), Some(1));
        }
    }
    // Releasing Super first must not turn a rejected press into deletion.
    s.input(&key(usage::LEFT_SUPER, 1));
    s.input(&key(usage::BACKSPACE, 1));
    s.input(&key(usage::LEFT_SUPER, 0));
    s.input(&key(usage::BACKSPACE, 2));
    s.input(&key(usage::BACKSPACE, 0));
    assert_eq!(typed(&s, 1), Some(1));
    chord(&mut s, &[KEY_B]);
    chord(&mut s, &[ENTER]);
    let actions = s.take();
    assert_eq!(answers(&actions), [(7, Some(b"ab".to_vec()))]);
    assert!(keys_to(&actions, 101).is_empty());
}

/// Phase 9.11 K1 (decision 3, A7, D7j): on F6 the box is repainted whole over the desktop's
/// frame (a `Clear` before the row and the box), inside the rim; compositor input and
/// presentation stay blocked; keys type into the box, the mouse does nothing to it and
/// reaches no one; the mark stays `■ admin`. When it closes, the rim goes. K1d: the dialog is
/// up on F6 (its frozen backdrop kept) from the first box to the last one's close, also
/// while a console is in front.
#[test]
fn f6_box_over_the_last_frame_takes_keys_only() {
    let mut s = attached(false);
    s.register_desktop().unwrap();
    s.switch(6, 1);
    s.sent_state();
    s.take();
    assert!(!s.rimmed() && !s.desktop_dialog());
    assert_eq!(s.prompt(7, &[0; 16], asked("restart the driver i8042")), OK);
    s.has_been_read();
    let a = s.take();
    let clear = a
        .iter()
        .position(|x| *x == Action::Clear)
        .expect("repainted whole");
    assert!(box_last(&a, 6));
    assert!(
        clear < a.len() - 2,
        "the backdrop first, then the row and the box"
    );
    assert!(s.rimmed() && s.desktop_dialog());
    assert_eq!(s.mark(6), Mark::Admin);
    let state = s.pending_state().unwrap();
    assert!(!state.enabled, "presentation blocked");
    s.sent_state();
    // The mouse: no input for the compositor, nothing redrawn, nothing typed.
    for (kind, code, value) in [
        (sumi_proto::input::REL, 0, 40),
        (sumi_proto::input::REL, 1, -25),
        (sumi_proto::input::BUTTON, 1, 1),
        (sumi_proto::input::BUTTON, 1, 0),
    ] {
        s.input(&InputEvent {
            time_ns: 3,
            kind,
            code,
            value,
        });
    }
    assert!(s.take_input().is_none());
    let a = s.take();
    assert!(!a.contains(&Action::Box { screen: 6 }), "{a:?}");
    assert!(answers(&a).is_empty());
    assert_eq!(typed(&s, 6), Some(0));
    // Keys: into the box only.
    s.input(&key(KEY_A, 1));
    s.input(&key(KEY_A, 0));
    assert_eq!(typed(&s, 6), Some(1));
    assert!(s.take_input().is_none());
    assert!(s.take().contains(&Action::Box { screen: 6 }));
    // A second box follows the first one repainted whole too; the last one's close ends the
    // rim.
    assert_eq!(s.prompt(8, &[0; 16], asked("list every process")), OK);
    s.input(&key(ESCAPE, 1));
    let a = s.take();
    assert_eq!(answers(&a), [(7, None)]);
    assert!(a.contains(&Action::Clear) && box_last(&a, 6), "{a:?}");
    assert!(s.rimmed() && s.desktop_dialog());
    s.input(&key(ESCAPE, 0));
    s.has_been_read();
    s.input(&key(ESCAPE, 1));
    assert_eq!(answers(&s.take()), [(8, None)]);
    assert!(!s.rimmed() && !s.desktop_dialog());
    assert!(s.pending_state().unwrap().enabled);
    s.sent_state();
    // A box on F6 with a console in front: no rim there, but the dialog is still up on F6.
    assert_eq!(s.prompt(9, &[0; 16], asked("list every process")), OK);
    s.take();
    s.switch(1, 5);
    s.take();
    assert_eq!(s.front(), 1);
    assert!(!s.rimmed() && s.desktop_dialog());
}
