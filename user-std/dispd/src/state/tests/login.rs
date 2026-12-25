use super::*;
use sumi_proto::screen::login::{CAP, Kind, Message};

fn login() -> State {
    let mut s = attached(false);
    s.require_login();
    s.register_desktop().unwrap();
    s.login_reply(Message::signal(Kind::Ready, 0)).unwrap();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    s.take();
    assert_eq!(s.mark(6), Mark::Login);
    assert!(!s.desktop_state().unwrap().enabled);
    assert!(s.form().is_some());
    s
}
/// A one-shot trial changes the explanation, never the authentication
/// state. A late signal cannot turn an ordinary or setup login into one.
#[test]
fn trial_ready_is_only_an_initial_login_notice() {
    let mut s = attached(false);
    s.require_login();
    s.register_desktop().unwrap();
    let trial = || Message::signal(Kind::TrialReady, 0);
    assert!(s.login_reply(trial()).unwrap());
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    assert_eq!(s.form().unwrap().phase, Phase::Entry);
    assert!(s.form().unwrap().trial_boot);
    assert!(s.protected());
    assert_eq!(s.mark(6), Mark::Login);
    assert_eq!(s.login_message(&mut [0; CAP]), Ok(None));
    assert!(!s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
    s.require_login();
    assert!(s.login_reply(Message::signal(Kind::Setup, 0)).unwrap());
    assert!(!s.login_reply(trial()).unwrap());
    assert_eq!(s.form().unwrap().phase, Phase::Setup);
    assert!(s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
    assert!(!s.login_reply(trial()).unwrap());
    assert!(!s.form().unwrap().trial_boot);
}

fn type_in(s: &mut State, codes: &[u16]) {
    for c in codes {
        chord(s, &[*c]);
    }
}
fn accept(s: &mut State, serial: u64, name: &str) -> bool {
    let mut m = Message::signal(Kind::Accepted, serial);
    m.name = name;
    m.ticket = [100 + serial as u8; 16];
    s.login_reply(m).unwrap()
}

fn splash() -> State {
    let mut s = state(false);
    s.require_login();
    s.supervise_login_boot(0);
    assert!(s.take_start());
    assert!(!s.take_start());
    assert!(s.splash_visible());
    s
}

#[test]
fn slow_login_boot_accepts_both_orders_without_renewing_the_seat_deadline() {
    const READY: u64 = 24_000_000_000;
    for seat_first in [true, false] {
        let mut s = splash();
        assert_eq!(s.start_deadline(), Some(30_000_000_000));
        if seat_first {
            s.register_desktop().unwrap();
        }
        assert_eq!(s.poll_start(READY - 1), Ok(false));
        assert_eq!(s.front(), LOG_SCREEN);
        assert!(s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
        s.login_service_ready(READY);
        s.login_service_ready(READY + 1);
        assert_eq!(s.start_deadline(), Some(READY + 10_000_000_000));
        if !seat_first {
            assert_eq!(s.poll_start(READY + 2), Ok(false));
            s.register_desktop().unwrap();
        }
        assert_eq!(s.poll_start(READY + 3), Ok(true));
        assert_eq!(s.front(), DESKTOP);
        assert!(s.protected());
        assert!(!s.desktop_state().unwrap().enabled);
        assert_eq!(s.start_deadline(), None);
    }
}

#[test]
fn expired_or_cancelled_login_boot_never_selects_a_late_seat() {
    for case in 0..9 {
        let mut s = splash();
        match case {
            0 => {
                let t = s.start_deadline().unwrap();
                s.login_service_ready(t);
                assert!(s.poll_start(t).is_err());
            }
            1 => {
                s.login_service_ready(4);
                let t = s.start_deadline().unwrap();
                s.login_service_ready(t);
                assert!(s.poll_start(t).is_err());
            }
            2 => chord(&mut s, &[usage::ESCAPE]),
            3 => chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]),
            4 => s.device_lost(),
            5 => s.going_down(1),
            6 => s.cancel_start(), // no system
            7 => s.login_service_gone(),
            _ => {
                s.login_service_ready(4);
                s.login_service_gone();
            }
        }
        s.login_service_ready(31_000_000_000);
        s.register_desktop().unwrap();
        assert_eq!(s.start_deadline(), None);
        assert_eq!(s.poll_start(31_000_000_001), Ok(false));
        assert_ne!(s.front(), DESKTOP);
    }
}

#[test]
fn no_typing_before_paint_and_no_event_or_secret_survives_loss() {
    for case in 0..4 {
        let mut s = login();
        type_in(&mut s, &[4, usage::ENTER, 5]);
        assert_eq!(s.form().unwrap().dots, 0);
        s.login_painted();
        type_in(&mut s, &[4, usage::ENTER, 5]);
        assert_eq!(s.form().unwrap().dots, 1);
        assert!(s.take_input().is_none());
        match case {
            0 => s.disconnected(),
            1 => {
                let t = s.login_deadline().unwrap();
                s.poll_login(t);
            }
            2 => type_in(&mut s, &[usage::ESCAPE]),
            _ => {
                chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x3a]);
                chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
            }
        }
        assert_eq!(s.form().unwrap().dots, 0);
        assert_eq!(s.form().unwrap().name, "");
        assert_eq!(s.login_message(&mut [0; CAP]), Ok(None));
    }
}

#[test]
fn console_link_needs_paint_and_same_user_and_carries_only_console_ticket() {
    let mut s = login();
    let mut b = [0; CAP];
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    s.login_message(&mut b).unwrap().unwrap();
    assert!(accept(&mut s, 1, "a"));
    for (user, key) in [("b", 0x1e), ("a", 0x1e), ("a", 0x27)] {
        s.set_user(&ticket(1), user);
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0a]);
        type_in(&mut s, &[key]);
        assert_eq!(s.login_message(&mut b), Ok(None));
        assert!(s.protected());
        s.login_painted();
        type_in(&mut s, &[key]);
        if user == "b" {
            assert_eq!(s.login_message(&mut b), Ok(None));
            s.login_painted();
            type_in(&mut s, &[usage::ESCAPE]);
        } else {
            let n = s.login_message(&mut b).unwrap().unwrap();
            let m = Message::decode(&b[..n], 0).unwrap();
            assert_eq!(m.kind, Kind::Link);
            assert!(m.secret.is_empty());
            assert_eq!(m.ticket, if key == 0x27 { [0; 16] } else { ticket(1) });
            assert!(
                s.login_reply(Message::signal(Kind::Linked, m.serial))
                    .unwrap()
            );
        }
        assert!(!s.protected());
    }
}
#[test]
fn escape_during_registration_reaches_log_but_never_forwards_a_partial_login() {
    let mut s = login();
    type_in(&mut s, &[usage::ESCAPE]);
    assert_eq!(s.front(), 12);
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ESCAPE]);
    assert_eq!(s.front(), 6);
    assert_eq!(s.form().unwrap().dots, 0);
    assert!(s.protected());
}
#[test]
fn late_reply_cannot_unlock_after_a_switch() {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    let mut b = [0; CAP];
    let len = s.login_message(&mut b).unwrap().unwrap();
    let m = Message::decode(&b[..len], 0).unwrap();
    assert_eq!(m.name, "a");
    assert_eq!(m.secret.len(), 1);
    assert_eq!(s.form().unwrap().dots, 0);
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F12]);
    let len = s.login_message(&mut b).unwrap().unwrap();
    assert_eq!(Message::decode(&b[..len], 0).unwrap().kind, Kind::Cancel);
    assert!(!accept(&mut s, 1, "a"));
    assert!(s.protected());
}

#[test]
fn force_needs_a_painted_confirmation_for_the_current_attempt() {
    for force in [true, false] {
        let mut s = login();
        let mut b = [0; CAP];
        s.login_painted();
        type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
        s.login_message(&mut b).unwrap().unwrap();
        assert!(accept(&mut s, 1, "a"));
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x14]);
        s.login_painted();
        type_in(&mut s, &[usage::ENTER]);
        let n = s.login_message(&mut b).unwrap().unwrap();
        assert_eq!(Message::decode(&b[..n], 0).unwrap().kind, Kind::Logout);
        assert!(!s.login_reply(Message::signal(Kind::Waiting, 1)).unwrap());
        assert!(s.login_reply(Message::signal(Kind::Waiting, 2)).unwrap());
        s.login_painted();
        type_in(&mut s, &[0x09, usage::ENTER]);
        assert_eq!(s.login_message(&mut b), Ok(None));
        s.login_painted();
        if force {
            type_in(&mut s, &[usage::ENTER])
        } else {
            type_in(&mut s, &[usage::ESCAPE]);
            s.login_painted();
            type_in(&mut s, &[usage::ESCAPE])
        }
        let n = s.login_message(&mut b).unwrap().unwrap();
        let m = Message::decode(&b[..n], 0).unwrap();
        assert_eq!(m.serial, 2);
        assert_eq!(m.kind, if force { Kind::Force } else { Kind::Abort });
        assert!(
            s.login_reply(Message::signal(
                if force { Kind::Ended } else { Kind::Refused },
                2
            ))
            .unwrap()
        );
        assert_eq!(s.protected(), force);
    }
}
#[test]
fn lock_resets_the_epoch_and_only_the_same_account_can_return() {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    let mut b = [0; CAP];
    assert!(s.login_message(&mut b).unwrap().is_some());
    assert!(accept(&mut s, 1, "a"));
    let a = s.desktop_state().unwrap();
    assert!(a.enabled);
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f]);
    let l = s.desktop_state().unwrap();
    assert!(l.epoch > a.epoch && !l.enabled);
    assert!(s.login_message(&mut b).unwrap().is_some());
    assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
    assert!(s.form().unwrap().locked);
    s.login_painted();
    type_in(&mut s, &[5, usage::ENTER]);
    assert!(s.login_message(&mut b).unwrap().is_some());
    assert!(!accept(&mut s, 1, "a"));
    assert!(!accept(&mut s, 3, "b"));
    assert!(accept(&mut s, 3, "a"));
    assert_eq!(s.user(6), "a");
    assert!(s.desktop_state().unwrap().enabled);
    let ask = || Asked {
        program: "session 1".into(),
        user: "a".into(),
        action: "list processes".into(),
    };
    assert_eq!(s.prompt(41, &[101; 16], ask()), NOT_FOUND);
    assert_eq!(s.prompt(42, &[103; 16], ask()), OK);
    assert!(!s.desktop_state().unwrap().enabled);
    assert!(s.shown_box(6).is_some());
    s.prompt_gone(42);
    assert!(s.desktop_state().unwrap().enabled);
}

#[test]
fn password_upload_cannot_arm_a_reset_name_field() {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5]);
    let phase = s.form().unwrap().phase;
    let sent = s.desktop_state().unwrap().epoch;
    assert_eq!(s.form().unwrap().dots, 1);
    s.login_drawn();
    type_in(&mut s, &[usage::ESCAPE]);
    assert_eq!(s.desktop_state().unwrap().epoch, sent);
    assert_eq!(s.form().unwrap().phase, phase);
    assert!(!s.form().unwrap().password);
    assert!(!s.login_displayed(phase, 1));
    type_in(&mut s, &[6]);
    assert_eq!(s.form().unwrap().name, "");
    s.login_drawn();
    assert!(s.login_displayed(phase, 2));
    type_in(&mut s, &[7]);
    assert_eq!(s.form().unwrap().name, "d");
}

#[test]
fn login_completion_does_not_consume_newer_input_or_queued_typing() {
    let mut s = login();
    let phase = s.form().unwrap().phase;
    s.login_drawn();
    assert!(s.login_displayed(phase, 5));
    s.has_been_read();
    s.input(&InputEvent {
        time_ns: 4,
        ..key(4, 1)
    });
    s.input(&InputEvent {
        time_ns: 5,
        ..key(4, 0)
    });
    assert!(s.form().is_none());
    type_in(&mut s, &[4]);
    assert_eq!(s.form().unwrap().name, "a");
    s.login_drawn();
    type_in(&mut s, &[5]);
    assert!(s.login_displayed(phase, 9));
    assert_eq!(s.form().unwrap().name, "ab");
    s.output_lost();
    assert!(!s.login_displayed(phase, 10));
    assert!(!s.desktop_state().unwrap().enabled);
    assert_eq!(s.form().unwrap().name, "");
    assert!(s.output_restored());
    assert!(!s.output_restored());
    assert!(!s.desktop_state().unwrap().enabled);
}

#[test]
fn display_loss_locks_an_authenticated_session_before_reconnect() {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    s.login_message(&mut [0; CAP]).unwrap().unwrap();
    assert!(accept(&mut s, 1, "a"));
    assert!(s.desktop_state().unwrap().enabled);
    let prompt = Asked {
        program: "session 1".into(),
        user: "a".into(),
        action: "list processes".into(),
    };
    assert_eq!(s.prompt(9, &[101; 16], prompt), OK);
    s.has_been_read();
    type_in(&mut s, &[4]);
    assert_eq!(s.shown_box(6).unwrap().typed, 1);
    s.output_lost();
    assert!(s.shown_box(6).is_none());
    assert!(s.protected());
    assert!(!s.desktop_state().unwrap().enabled);
    type_in(&mut s, &[6]);
    assert!(s.take_input().is_none());
    let mut b = [0; CAP];
    let n = s.login_message(&mut b).unwrap().unwrap();
    assert_eq!(Message::decode(&b[..n], 0).unwrap().kind, Kind::Lock);
    assert!(s.output_restored());
    assert!(!s.desktop_state().unwrap().enabled);
}

#[test]
fn late_link_and_logout_replies_cannot_unlock_after_display_loss() {
    for restored_first in [false, true] {
        for (key, answer) in [
            (0x0a, Kind::Linked),
            (0x0a, Kind::Refused),
            (0x14, Kind::Refused),
        ] {
            let mut s = login();
            let mut b = [0; CAP];
            s.login_painted();
            type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
            s.login_message(&mut b).unwrap().unwrap();
            assert!(accept(&mut s, 1, "a"));
            chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, key]);
            s.login_painted();
            type_in(&mut s, &[if key == 0x0a { 0x27 } else { usage::ENTER }]);
            s.login_message(&mut b).unwrap().unwrap();
            s.output_lost();
            if restored_first {
                assert!(s.output_restored())
            }
            assert!(s.login_reply(Message::signal(answer, 2)).unwrap());
            if !restored_first {
                assert!(s.output_restored())
            }
            assert!(s.protected());
            assert!(!s.desktop_state().unwrap().enabled);
            let n = s.login_message(&mut b).unwrap().unwrap();
            assert_eq!(Message::decode(&b[..n], 0).unwrap().kind, Kind::Lock);
            assert!(s.login_reply(Message::signal(Kind::Locked, 3)).unwrap());
            assert!(s.protected());
        }
    }
}

#[test]
fn mouse_release_on_lock_form_clears_the_previous_owners_press() {
    let mut s = login();
    let mut b = [0; CAP];
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    s.login_message(&mut b).unwrap().unwrap();
    assert!(accept(&mut s, 1, "a"));
    s.input(&mouse(1));
    s.output_lost();
    s.login_message(&mut b).unwrap().unwrap();
    assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
    assert!(s.output_restored());
    s.login_painted();
    s.replacement_painted();
    s.replacement_displayed(5);
    s.input(&mouse(0));
    type_in(&mut s, &[5, usage::ENTER]);
    s.login_message(&mut b).unwrap().unwrap();
    assert!(accept(&mut s, 3, "a"));
    s.sent_state();
    s.replacement_painted();
    s.replacement_displayed(9);
    s.input(&mouse(1));
    s.input(&mouse(0));
    assert_eq!(s.take_input().unwrap().input.events.len(), 2);
}

#[test]
fn server_transitions_cancel_private_forms_before_reset() {
    use sumi_proto::app::consent::{Choice, GEOMETRY, Review, Token};
    for kind in [
        Kind::RequestLogout,
        Kind::RequestLock,
        Kind::Shutdown,
        Kind::Ended,
    ] {
        for review in [true, false] {
            let mut s = login();
            s.login_painted();
            type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
            s.login_message(&mut [0; CAP]).unwrap().unwrap();
            assert!(accept(&mut s, 1, "a"));
            let expected = if review {
                let token = Token {
                    session: 33,
                    number: 4,
                };
                s.review(
                    Review {
                        token,
                        rights: GEOMETRY,
                        system: false,
                        code: [1; 32],
                        name: "Test",
                        id: "org.sumi.test",
                        explanation: "Follow the active window",
                    },
                    (8, 16),
                )
                .unwrap();
                s.review_view().unwrap().arm(5);
                assert_eq!(s.interaction_deadline(50, Some(10)), 10);
                Action::Consent {
                    token,
                    choice: Choice::Cancel,
                }
            } else {
                let ask = Asked {
                    program: "session 1".into(),
                    user: "a".into(),
                    action: "list processes".into(),
                };
                assert_eq!(s.prompt(9, &[101; 16], ask), OK);
                s.has_been_read();
                type_in(&mut s, &[4]);
                assert_eq!(s.shown_box(6).unwrap().typed, 1);
                Action::Answer {
                    id: 9,
                    answer: Answer::Cancelled,
                }
            };
            s.take();
            assert!(s.login_reply(Message::signal(kind, 1)).unwrap());
            // The old consent reply is still queued while a private
            // upload owns the framebuffer. Its expired timer must not
            // cause repeated port polls ahead of the display deadline.
            assert_eq!(s.interaction_deadline(50, Some(10)), 50);
            assert_eq!(s.take().iter().filter(|a| **a == expected).count(), 1);
            assert!(s.review_view().is_none() && s.shown_box(6).is_none());
            if kind == Kind::RequestLogout {
                s.login_painted();
                type_in(&mut s, &[usage::ESCAPE]);
                assert!(s.desktop_state().unwrap().enabled);
            } else if kind == Kind::RequestLock {
                s.login_message(&mut [0; CAP]).unwrap().unwrap();
                assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
                s.login_painted();
                type_in(&mut s, &[5, usage::ENTER]);
                s.login_message(&mut [0; CAP]).unwrap().unwrap();
                assert!(accept(&mut s, 3, "a"));
                assert!(s.desktop_state().unwrap().enabled);
                type_in(&mut s, &[0x12]);
                assert!(!s.take().iter().any(|a| matches!(a, Action::Consent { .. })));
            }
        }
    }
}

#[test]
fn expired_link_reveals_a_new_desktop_epoch() {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    s.login_message(&mut [0; CAP]).unwrap().unwrap();
    assert!(accept(&mut s, 1, "a"));
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0a]);
    let hidden = s.pending_state().unwrap();
    assert!(!hidden.enabled);
    s.sent_state();
    s.login_painted();
    s.take();
    s.poll_login(s.login_deadline().unwrap());
    assert!(!s.protected());
    let restored = s.pending_state().unwrap();
    assert!(restored.enabled && restored.epoch > hidden.epoch);
    assert!(s.take().contains(&Action::Clear));
}

#[test]
fn reader_loss_cannot_forward_typing_through_a_visible_logout_or_link_form() {
    const KEY_A: u16 = 4;
    let losses: [fn(&mut State); 3] = [
        State::disconnected,
        |s| s.reset_reader(true),
        |s| s.reset_reader(false),
    ];
    for loss in losses {
        for (code, refused) in [(0x14, false), (0x0a, false), (0x0a, true)] {
            let mut s = login();
            s.login_painted();
            type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
            s.login_message(&mut [0; CAP]).unwrap().unwrap();
            assert!(accept(&mut s, 1, "a"));
            s.require_visible_prompt();
            chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, code]);
            s.login_painted();
            s.replacement_painted();
            assert!(s.replacement_displayed(1));
            if refused {
                type_in(&mut s, &[0x27]);
                s.login_message(&mut [0; CAP]).unwrap().unwrap();
                assert!(s.login_reply(Message::signal(Kind::Refused, 2)).unwrap());
                s.login_painted();
                s.replacement_painted();
                assert!(s.replacement_displayed(2));
            }
            assert!(s.protected());
            s.take();
            s.sent_state();
            loss(&mut s);
            assert!(s.pending_state().unwrap().enabled);
            s.sent_state();
            chord(&mut s, &[KEY_A]);
            assert!(s.take_input().is_none());
            assert!(s.take().contains(&Action::Clear));
            assert!(!s.replacement_displayed(8));
            s.replacement_painted();
            assert!(s.replacement_displayed(9));
            chord(&mut s, &[KEY_A]);
            assert!(s.take_input().is_none());
            chord_at(&mut s, 10, &[KEY_A]);
            assert!(s.take_input().is_none(), "no pause yet");
            chord_at(&mut s, LATER, &[KEY_A]);
            assert_eq!(s.take_input().unwrap().input.events.len(), 2);
        }
    }
}

/// Signs in as `a`, and opens the form of the own key `code` at `at`.
fn form(at: u64, code: u16) -> State {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    s.login_message(&mut [0; CAP]).unwrap().unwrap();
    assert!(accept(&mut s, 1, "a"));
    chord_at(&mut s, at, &[usage::LEFT_CTRL, usage::LEFT_ALT, code]);
    s.login_painted();
    assert!(s.protected());
    s
}
/// The presses that go to the desktop.
fn heard(s: &mut State) -> Vec<u16> {
    s.sent_state();
    let events = s.take_input().map_or(vec![], |i| i.input.events);
    let presses = events
        .iter()
        .filter(|e| e.kind == input::KEY && e.value == 1);
    presses.map(|e| e.code).collect()
}

/// The form that asks about the logout goes: refused by a program, called off by Escape, or
/// closed by Escape. Only the first is not the person's.
#[test]
fn a_logout_that_is_refused_ends_with_a_pause() {
    const MS: u64 = 1_000_000;
    for (called_off, typed_on) in [(false, false), (true, false), (true, true)] {
        let mut s = form(1000 * MS, 0x14);
        chord_at(&mut s, 1001 * MS, &[usage::ENTER]);
        s.login_message(&mut [0; CAP]).unwrap().unwrap();
        assert!(s.login_reply(Message::signal(Kind::Waiting, 2)).unwrap());
        s.login_painted();
        if called_off {
            chord_at(&mut s, 1500 * MS, &[usage::ESCAPE]);
            assert_eq!(s.form().unwrap().phase, Phase::Ending);
            s.login_message(&mut [0; CAP]).unwrap().unwrap();
        }
        if typed_on {
            // Before the answer, so it goes nowhere and the line has a gap.
            chord_at(&mut s, 1501 * MS, &[4]);
        }
        s.clock(1900 * MS);
        assert!(s.login_reply(Message::signal(Kind::Refused, 2)).unwrap());
        assert!(!s.protected());
        s.sent_state();
        chord_at(&mut s, 1901 * MS, &[5]);
        let counts = called_off && !typed_on;
        assert_eq!(heard(&mut s), if counts { vec![5] } else { vec![] });
        chord_at(&mut s, 2401 * MS, &[6]);
        assert_eq!(heard(&mut s), [6]);
    }
}

/// The form for a link runs out of time, or the person closes it.
#[test]
fn a_link_form_that_runs_out_ends_with_a_pause() {
    const MS: u64 = 1_000_000;
    for by_person in [false, true] {
        let mut s = form(1000 * MS, 0x0a);
        if by_person {
            chord_at(&mut s, 1500 * MS, &[usage::ESCAPE]);
        } else {
            let at = s.login_deadline().unwrap();
            s.clock(at);
            s.poll_login(at);
        }
        assert!(!s.protected());
        s.sent_state();
        let at = if by_person { 1500 * MS } else { 61_000 * MS };
        chord_at(&mut s, at + MS, &[5]);
        assert_eq!(heard(&mut s).len(), usize::from(by_person));
        chord_at(&mut s, at + 501 * MS, &[6]);
        assert_eq!(heard(&mut s), [6]);
    }
}

/// The desktop opens at the answer. A person who does not wait for it types into the form,
/// where the keys go nowhere.
#[test]
fn a_line_begun_before_the_login_is_accepted_does_not_run() {
    const MS: u64 = 1_000_000;
    for early in [false, true] {
        let mut s = login();
        s.login_painted();
        type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
        s.login_message(&mut [0; CAP]).unwrap().unwrap();
        if early {
            chord_at(&mut s, 1000 * MS, &[21]);
        }
        assert!(accept(&mut s, 1, "a"));
        s.sent_state();
        chord_at(&mut s, 1001 * MS, &[16]);
        assert_eq!(heard(&mut s).len(), usize::from(!early));
    }
}

#[test]
fn layout_switch_fences_typing_and_maps_both_fields() {
    let mut s = login();
    s.login_painted();
    // F8, then a queued key before the new label is visible.
    type_in(&mut s, &[0x41, 4]);
    assert_eq!(s.form().unwrap().name, "");
    assert!(!s.login_displayed(Phase::Entry, 5));
    s.login_painted();
    type_in(&mut s, &[0x05, usage::ENTER]);
    chord(&mut s, &[usage::LEFT_SHIFT, 0x14]);
    type_in(&mut s, &[0x34, usage::ENTER]);
    let mut buf = [0; CAP];
    let len = s.login_message(&mut buf).unwrap().unwrap();
    let m = Message::decode(&buf[..len], 0).unwrap();
    assert_eq!(m.name, "x");
    assert_eq!(m.secret, b"\"-");
    assert!(s.take_input().is_none());
    assert!(accept(&mut s, 1, "x"));
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f]);
    s.login_message(&mut buf).unwrap().unwrap();
    assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
    s.login_painted();
    type_in(&mut s, &[0x05, usage::ENTER]);
    let len = s.login_message(&mut buf).unwrap().unwrap();
    let m = Message::decode(&buf[..len], 0).unwrap();
    assert_eq!(m.name, "x");
    assert_eq!(m.secret, b"b");
}

/// Phase 9.11 K1 (decision 1): the layout button left the box for the bar, so a click where
/// it was changes nothing; F8 still changes the layout, clears a partial password and
/// expires with the form.
#[test]
fn layout_change_clears_password_and_expires() {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5]);
    s.input(&InputEvent {
        kind: input::REL,
        code: 0,
        ..mouse(-60)
    });
    s.input(&InputEvent {
        kind: input::REL,
        code: 1,
        ..mouse(126)
    });
    s.input(&mouse(1));
    s.input(&mouse(0));
    let f = s.form().unwrap();
    assert_eq!(f.layout, "us");
    assert_eq!(f.dots, 1);
    type_in(&mut s, &[0x41]); // F8
    let f = s.form().unwrap();
    assert_eq!(f.layout, "us-dvorak");
    assert_eq!(f.name, "a");
    assert!(f.password);
    assert_eq!(f.dots, 0);
    s.login_painted();
    type_in(&mut s, &[5]);
    assert_eq!(s.form().unwrap().dots, 1);
    s.poll_login(s.login_deadline().unwrap());
    let f = s.form().unwrap();
    assert_eq!(f.layout, "us");
    assert_eq!(f.dots, 0);
    assert!(s.take_input().is_none());
}

/// While setup points to console 1, typing and a click must leave the notice in
/// place and send no login request. Only `Ready` opens the form. A late `Setup`
/// leaves it open.
#[test]
fn setup_points_to_console_one_until_ready() {
    let mut s = attached(false);
    s.require_login();
    s.register_desktop().unwrap();
    assert!(s.login_reply(Message::signal(Kind::Setup, 0)).unwrap());
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    s.take();
    assert_eq!(s.form().unwrap().phase, Phase::Setup);
    assert!(s.protected());
    s.login_painted();
    type_in(&mut s, &[4, 5, usage::ENTER, 6, usage::ENTER]);
    // Nothing changed the form: it needs no new paint (`form` is `None` while nothing is
    // dirty), and the form on screen is still the setup pointer.
    assert!(s.form().is_none(), "typing dirtied the setup form");
    s.input(&mouse(1));
    s.input(&mouse(0));
    assert!(s.form().is_none(), "a click dirtied the setup form");
    assert!(s.login_displayed(Phase::Setup, 1));
    assert!(!s.login_displayed(Phase::Entry, 1));
    assert_eq!(s.login_message(&mut [0; CAP]), Ok(None));
    assert!(s.take_input().is_none());
    assert!(s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
    assert_eq!(s.form().unwrap().phase, Phase::Entry);
    assert!(!s.login_reply(Message::signal(Kind::Setup, 0)).unwrap());
    assert_eq!(s.form().unwrap().phase, Phase::Entry);
}

/// First boot sends a desktop user to console 1. Completing setup enables
/// login without taking the foreground away from the console.
#[test]
fn setup_switches_to_console_one_and_back_after_creation() {
    let mut s = attached(false);
    s.require_login();
    s.register_desktop().unwrap();
    assert!(s.login_reply(Message::signal(Kind::Setup, 0)).unwrap());
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    assert_eq!(s.form().unwrap().phase, Phase::Setup);
    s.login_painted();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
    assert_eq!(s.front(), 1);
    assert!(s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
    assert_eq!(s.front(), 1);
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    assert_eq!(s.front(), DESKTOP);
    assert_eq!(s.form().unwrap().phase, Phase::Entry);
    assert!(s.protected());
}

/// An open session, nothing sent.
fn open_session() -> State {
    let mut s = login();
    s.login_painted();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    assert_eq!(sent(&mut s), Some((Kind::Verify, 1)));
    assert!(accept(&mut s, 1, "a"));
    s
}
fn sent(s: &mut State) -> Option<(Kind, u64)> {
    let mut b = [0; CAP];
    let n = s.login_message(&mut b).unwrap()?;
    let m = Message::decode(&b[..n], 0).unwrap();
    Some((m.kind, m.serial))
}
fn phase(s: &State) -> Phase {
    s.form().unwrap().phase
}

#[test]
fn a_lock_that_crosses_a_shutdown_is_kept_until_the_vote_is_over() {
    // Ctrl-Alt-L, and Lock from the desktop's menu.
    for menu in [false, true] {
        let mut s = open_session();
        let serial = if menu {
            assert!(s.login_reply(Message::signal(Kind::Shutdown, 1)).unwrap());
            assert!(
                s.login_reply(Message::signal(Kind::RequestLock, 1))
                    .unwrap()
            );
            1
        } else {
            chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f]);
            assert_eq!(sent(&mut s), Some((Kind::Lock, 2)));
            // Its own word of the vote is too old; the one that answers the lock is not.
            assert!(!s.login_reply(Message::signal(Kind::Shutdown, 1)).unwrap());
            assert!(s.login_reply(Message::signal(Kind::Shutdown, 2)).unwrap());
            2
        };
        assert_eq!(phase(&s), Phase::Ending);
        assert_eq!(sent(&mut s), None);
        // Whoever is there now need not be the user who locked it: no offer to force.
        assert!(
            s.login_reply(Message::signal(Kind::Waiting, serial))
                .unwrap()
        );
        assert_eq!(phase(&s), Phase::Ending);
        assert_eq!(sent(&mut s), Some((Kind::Abort, serial)));
        assert!(
            s.login_reply(Message::signal(Kind::Refused, serial))
                .unwrap()
        );
        assert!(s.protected());
        assert!(!s.desktop_state().unwrap().enabled);
        assert_eq!(sent(&mut s), Some((Kind::Lock, serial + 1)));
        assert!(
            s.login_reply(Message::signal(Kind::Locked, serial + 1))
                .unwrap()
        );
        assert_eq!(phase(&s), Phase::Entry);
        // The next vote at the unlocked desktop offers the force again.
        s.login_painted();
        type_in(&mut s, &[5, usage::ENTER]);
        assert_eq!(sent(&mut s), Some((Kind::Verify, serial + 2)));
        assert!(accept(&mut s, serial + 2, "a"));
        for kind in [Kind::Shutdown, Kind::Waiting] {
            assert!(s.login_reply(Message::signal(kind, serial + 2)).unwrap());
        }
        assert_eq!(phase(&s), Phase::Waiting);
    }
}

#[test]
fn a_menu_lock_that_finds_the_vote_waiting_calls_it_off() {
    for force in [false, true] {
        let mut s = open_session();
        for kind in [Kind::Shutdown, Kind::Waiting] {
            assert!(s.login_reply(Message::signal(kind, 1)).unwrap());
        }
        if force {
            s.login_painted();
            type_in(&mut s, &[0x09]);
            assert_eq!(phase(&s), Phase::ForceConfirm);
        }
        assert!(
            s.login_reply(Message::signal(Kind::RequestLock, 1))
                .unwrap()
        );
        assert_eq!(phase(&s), Phase::Ending);
        assert_eq!(sent(&mut s), Some((Kind::Abort, 1)));
        assert!(s.login_reply(Message::signal(Kind::Refused, 1)).unwrap());
        assert_eq!(sent(&mut s), Some((Kind::Lock, 2)));
    }
}

#[test]
fn a_logout_that_crosses_a_shutdown_joins_its_vote() {
    let mut s = open_session();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x14]);
    s.login_painted();
    type_in(&mut s, &[usage::ENTER]);
    assert_eq!(sent(&mut s), Some((Kind::Logout, 2)));
    s.login_reply(Message::signal(Kind::Shutdown, 2)).unwrap();
    assert_eq!(phase(&s), Phase::Ending);
    assert!(s.login_reply(Message::signal(Kind::Waiting, 2)).unwrap());
    // The user is there and may still decide.
    assert_eq!(phase(&s), Phase::Waiting);
    s.login_painted();
    type_in(&mut s, &[usage::ESCAPE]);
    assert_eq!(sent(&mut s), Some((Kind::Abort, 2)));
    assert!(s.login_reply(Message::signal(Kind::Refused, 2)).unwrap());
    assert!(!s.protected());
}

#[test]
fn a_console_link_that_crosses_a_shutdown_gives_way_to_the_vote() {
    let mut s = open_session();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0a]);
    s.login_painted();
    type_in(&mut s, &[0x27]);
    assert_eq!(sent(&mut s), Some((Kind::Link, 2)));
    assert!(s.login_reply(Message::signal(Kind::Shutdown, 2)).unwrap());
    assert_eq!(phase(&s), Phase::Ending);
    assert!(s.login_reply(Message::signal(Kind::Waiting, 2)).unwrap());
    assert_eq!(phase(&s), Phase::Waiting);
}

#[test]
fn a_menu_lock_during_a_console_link_locks_once_it_is_done() {
    for done in [Kind::Linked, Kind::Refused] {
        let mut s = open_session();
        chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0a]);
        s.login_painted();
        type_in(&mut s, &[0x27]);
        assert_eq!(sent(&mut s), Some((Kind::Link, 2)));
        assert!(
            s.login_reply(Message::signal(Kind::RequestLock, 2))
                .unwrap()
        );
        assert_eq!(phase(&s), Phase::Linking);
        assert!(s.login_reply(Message::signal(done, 2)).unwrap());
        assert_eq!(sent(&mut s), Some((Kind::Lock, 3)));
    }
}
