//! Phase 9.11 K1c (owner decisions 1, 2 and 11): Shut down… on the greeter and the lock
//! screen opens `dispd`'s own box, which takes keys only, shows `■ admin`, has an editable
//! User field and sends `privd` the fixed action, the typed name and the password, never a
//! ticket.
use super::*;
use sumi_proto::Header;
use sumi_proto::screen::login::{CAP, Kind, Message};
use sumi_proto::screen::power::{ACTION_POWER_OFF, ACTION_REBOOT, ASK_MAX, Ask, DENIED};

const TAB: u16 = usage::TAB;
const LEFT: u16 = usage::LEFT;
const RIGHT: u16 = usage::RIGHT;

/// The greeter on F6, ready and painted.
fn greeter() -> State {
    let mut s = attached(false);
    s.require_login();
    s.register_desktop().unwrap();
    s.login_reply(Message::signal(Kind::Ready, 0)).unwrap();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    s.take();
    s.login_painted();
    s
}

fn type_in(s: &mut State, codes: &[u16]) {
    for c in codes {
        chord(s, &[*c]);
    }
}

fn phase(s: &State) -> Phase {
    s.greeter().unwrap().phase
}

/// Opens the box with Tab to Shut down… and Enter, and shows it.
fn open(s: &mut State) {
    let locked = s.greeter().unwrap().locked;
    // User (unless locked) → Password → Shut down….
    type_in(s, if locked { &[TAB] } else { &[TAB, TAB] });
    assert!(s.greeter().unwrap().shutdown_focus);
    type_in(s, &[usage::ENTER]);
    assert_eq!(phase(s), Phase::Power);
    s.login_painted();
}

/// The ask the box sent, decoded: its `txid`, action, name and password.
fn asked(s: &mut State) -> (u32, u8, String, Vec<u8>) {
    let mut b = [0u8; ASK_MAX];
    let (txid, n) = s.power_message(&mut b).unwrap();
    let n = n.unwrap();
    let a = Ask::decode(&b[..n]).unwrap();
    assert_eq!(Header::decode(&b[..n]).unwrap().txid, txid);
    let got = (txid, a.action, a.name.to_string(), a.password.to_vec());
    assert!(s.power_message(&mut [0u8; ASK_MAX]).is_none(), "sent once");
    got
}

#[test]
fn shut_down_opens_dispds_own_box_with_tab_and_enter() {
    let mut s = greeter();
    assert_eq!(s.mark(DESKTOP), Mark::Login);
    assert!(!s.power_box());
    // Tab cycles User → Password → Shut down… → User; Shift+Tab goes back.
    type_in(&mut s, &[TAB]);
    assert!(s.greeter().unwrap().password && !s.greeter().unwrap().shutdown_focus);
    type_in(&mut s, &[TAB]);
    assert!(s.greeter().unwrap().shutdown_focus);
    // Typing goes nowhere while the button has the focus.
    type_in(&mut s, &[4]);
    assert_eq!(s.greeter().unwrap().name, "");
    assert_eq!(s.greeter().unwrap().dots, 0);
    type_in(&mut s, &[TAB]);
    assert!(!s.greeter().unwrap().password && !s.greeter().unwrap().shutdown_focus);
    chord(&mut s, &[usage::LEFT_SHIFT, TAB]);
    assert!(s.greeter().unwrap().shutdown_focus);
    type_in(&mut s, &[usage::ENTER]);
    let f = s.greeter().unwrap();
    assert_eq!(f.phase, Phase::Power);
    let p = f.power.unwrap();
    assert!(p.on_admin && !p.restart && p.admin.is_empty());
    // `■ admin`, the rim, and nothing for `logind`.
    assert_eq!(s.mark(DESKTOP), Mark::Admin);
    assert!(s.power_box() && s.protected());
    let mut b = [0; CAP];
    assert_eq!(s.login_message(&mut b), Ok(None));
    // No typing before it is shown.
    type_in(&mut s, &[4]);
    assert_eq!(s.greeter().unwrap().power.unwrap().admin, "");
    s.login_painted();
    // The User field is editable: the name goes there, then Enter moves to the password.
    type_in(&mut s, &[4, 5, usage::BACKSPACE, 6]);
    assert_eq!(s.greeter().unwrap().power.unwrap().admin, "ac");
    // A program's admin box is still refused on the protected desktop screen.
    let ask = Asked {
        program: "session 1".into(),
        user: "x".into(),
        action: "list every process".into(),
    };
    assert_eq!(s.prompt(9, &[0; 16], ask), BUSY);
    // Esc closes it: the form again, `■ login`, the name gone.
    type_in(&mut s, &[usage::ESCAPE]);
    assert_eq!(phase(&s), Phase::Entry);
    assert_eq!(s.mark(DESKTOP), Mark::Login);
    assert!(!s.power_box() && s.greeter().unwrap().power.is_none());
    assert!(s.power_message(&mut [0u8; ASK_MAX]).is_none());
    assert!(s.take_input().is_none(), "no key reached the desktop");
}

#[test]
fn the_box_sends_the_fixed_action_typed_name_and_password_once() {
    let mut s = greeter();
    open(&mut s);
    // Enter with no name stays on the User field.
    type_in(&mut s, &[usage::ENTER]);
    assert!(s.greeter().unwrap().power.unwrap().on_admin);
    type_in(&mut s, &[4, usage::ENTER, 5, 6]);
    let f = s.greeter().unwrap();
    assert_eq!(f.dots, 2);
    assert!(!f.power.unwrap().on_admin);
    // ← rings Restart, → Shut down again; ← again for Restart.
    type_in(&mut s, &[LEFT, RIGHT]);
    assert!(!s.greeter().unwrap().power.unwrap().restart);
    type_in(&mut s, &[LEFT]);
    assert!(s.greeter().unwrap().power.unwrap().restart);
    type_in(&mut s, &[usage::ENTER]);
    assert_eq!(phase(&s), Phase::PowerChecking);
    let (txid, action, name, password) = asked(&mut s);
    assert_eq!((action, name.as_str()), (ACTION_REBOOT, "a"));
    assert_eq!(password, b"bc");
    assert_eq!(
        s.greeter().unwrap().dots,
        0,
        "the password is cleared once sent"
    );
    // Keys do nothing while it is checked.
    type_in(&mut s, &[7, usage::ESCAPE]);
    assert_eq!(phase(&s), Phase::PowerChecking);
    // Another answer than the one waited for changes nothing.
    assert!(!s.power_reply(txid + 1, OK, 1));
    // The one error: the name stays, the password goes, the focus on it.
    assert!(s.power_reply(txid, DENIED, 1));
    let f = s.greeter().unwrap();
    assert_eq!(f.phase, Phase::PowerRefused);
    assert_eq!(f.power.unwrap().admin, "a");
    assert!(!f.power.unwrap().on_admin);
    assert_eq!(s.mark(DESKTOP), Mark::Admin);
    s.login_painted();
    type_in(&mut s, &[5, RIGHT, usage::ENTER]);
    let (again, action, name, password) = asked(&mut s);
    assert_ne!(again, txid);
    assert_eq!((action, name.as_str()), (ACTION_POWER_OFF, "a"));
    assert_eq!(password, b"b");
    assert!(s.power_reply(again, OK, 1));
    assert_eq!(phase(&s), Phase::PowerGoing);
    s.login_painted();
    type_in(&mut s, &[usage::ESCAPE, 4, usage::ENTER]);
    assert_eq!(phase(&s), Phase::PowerGoing, "no input once granted");
    assert!(s.power_message(&mut [0u8; ASK_MAX]).is_none());
}

#[test]
fn on_the_lock_screen_the_box_names_the_typed_administrator_not_the_locked_user() {
    let mut s = greeter();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    let mut b = [0; CAP];
    assert!(s.login_message(&mut b).unwrap().is_some());
    let mut m = Message::signal(Kind::Accepted, 1);
    m.name = "a";
    m.ticket = [77; 16];
    assert!(s.login_reply(m).unwrap());
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f]);
    assert!(s.login_message(&mut b).unwrap().is_some());
    assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
    s.login_painted();
    assert!(s.greeter().unwrap().locked);
    open(&mut s);
    // The User field is the administrator's, empty and editable, not the locked "a".
    assert_eq!(s.greeter().unwrap().power.unwrap().admin, "");
    type_in(&mut s, &[usage::LEFT_SHIFT]);
    chord(&mut s, &[usage::LEFT_SHIFT, 0x0a]); // G
    type_in(&mut s, &[usage::ENTER, 5, usage::ENTER]);
    let mut buf = [0u8; ASK_MAX];
    let (txid, n) = s.power_message(&mut buf).unwrap();
    let n = n.unwrap();
    let a = Ask::decode(&buf[..n]).unwrap();
    assert_eq!(a.name, "G");
    // The locked session's ticket is nowhere in what goes to `privd`.
    assert!(!buf[..n].windows(16).any(|w| w == [77; 16]));
    assert!(s.power_reply(txid, DENIED, 1));
    s.login_painted();
    type_in(&mut s, &[usage::ESCAPE]);
    // The lock screen again, still `a`'s; unlocking does not lock again.
    let f = s.greeter().unwrap();
    assert_eq!((f.phase, f.locked, f.name), (Phase::Entry, true, "a"));
    assert_eq!(s.user(DESKTOP), "a");
    // The display lost while the box is up: the box goes, and no lock is asked of `logind`
    // (the session is locked already).
    s.login_painted();
    open(&mut s);
    s.output_lost();
    assert_eq!(phase(&s), Phase::Entry);
    assert_eq!(s.login_message(&mut b), Ok(None));
    assert!(s.output_restored());
    s.replacement_painted();
    assert!(s.replacement_displayed(1));
    s.login_painted();
    type_in(&mut s, &[5, usage::ENTER]);
    assert!(s.login_message(&mut b).unwrap().is_some());
    let mut m = Message::signal(Kind::Accepted, 3);
    m.name = "a";
    m.ticket = [77; 16];
    assert!(s.login_reply(m).unwrap());
    assert!(!s.protected());
    assert_eq!(s.login_message(&mut b), Ok(None), "no lock asked again");
}

#[test]
fn the_box_goes_with_anything_that_interrupts_the_form() {
    for case in 0..4 {
        let mut s = greeter();
        open(&mut s);
        type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
        let mut b = [0u8; ASK_MAX];
        let (txid, _) = s.power_message(&mut b).unwrap();
        match case {
            0 => {
                // A console switch: the box goes; its late answer counts for nothing here.
                chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
                chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
                assert!(!s.power_reply(txid, DENIED, 1));
                assert_eq!(phase(&s), Phase::Entry);
            }
            1 => {
                // The route went: unavailable, and the box stays for another try or Esc.
                s.power_route_lost(1);
                assert_eq!(phase(&s), Phase::PowerUnavailable);
            }
            2 => {
                // `privd` could not reach `init`.
                assert!(s.power_reply(txid, sumi_proto::UNAVAILABLE, 1));
                assert_eq!(phase(&s), Phase::PowerUnavailable);
            }
            _ => {
                // Refused at 1, then a key at 7 (the test keys' time) moves the form's
                // timeout later; past it the box goes.
                assert!(s.power_reply(txid, DENIED, 1));
                s.login_painted();
                type_in(&mut s, &[4]);
                let t = s.login_deadline().unwrap();
                assert!(t > 1 + 60_000_000_000, "the key re-armed the timeout");
                s.poll_login(t - 1);
                assert_eq!(phase(&s), Phase::Power);
                s.poll_login(t);
                assert_eq!(phase(&s), Phase::Entry);
            }
        }
        if phase(&s) == Phase::Entry {
            assert_eq!(s.mark(DESKTOP), Mark::Login);
            assert!(s.greeter().unwrap().power.is_none());
        }
    }
}

#[test]
fn after_a_refusal_or_an_unavailable_answer_the_box_closes_when_left_idle() {
    const IDLE: u64 = 60_000_000_000;
    for case in 0..4 {
        let mut s = greeter();
        open(&mut s);
        type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
        let (txid, _, name, _) = asked(&mut s);
        assert_eq!(name, "a");
        // Waiting for `privd` is bounded too.
        let checking = s.login_deadline().expect("the check is bounded");
        let at = 1_000;
        let refused = match case {
            0 => s.power_reply(txid, DENIED, at),
            1 => s.power_reply(txid, sumi_proto::UNAVAILABLE, at),
            2 => {
                s.power_route_lost(at);
                true
            }
            _ => {
                // No answer at all: the check's own bound closes the box.
                s.poll_login(checking);
                assert_eq!(phase(&s), Phase::Entry);
                assert!(
                    !s.power_reply(txid, OK, checking),
                    "a late answer changes nothing"
                );
                false
            }
        };
        if refused {
            assert!(phase(&s).is_power());
            s.login_painted();
            // No key: the deadline is the form's idle time after the answer.
            assert_eq!(s.login_deadline(), Some(at + IDLE));
            s.poll_login(at + IDLE - 1);
            assert!(phase(&s).is_power(), "not before the idle time");
            s.poll_login(at + IDLE);
        }
        let f = s.greeter().unwrap();
        assert_eq!(f.phase, Phase::Entry);
        assert!(f.power.is_none());
        assert_eq!(f.dots, 0);
        let g = s.gate.as_ref().unwrap();
        assert!(
            g.admin.is_empty(),
            "the typed administrator name is cleared"
        );
        assert_eq!(s.mark(DESKTOP), Mark::Login);
    }
}

#[test]
fn the_mouse_does_nothing_to_the_box() {
    let mut s = greeter();
    let mouse = |kind, code, value| InputEvent {
        time_ns: 9,
        kind,
        code,
        value,
    };
    s.input(&mouse(input::REL, 0, 5));
    let at = s.greeter().unwrap().pointer;
    open(&mut s);
    s.input(&mouse(input::REL, 0, 40));
    s.input(&mouse(input::BUTTON, 1, 1));
    s.input(&mouse(input::BUTTON, 1, 0));
    let f = s.greeter().unwrap();
    assert_eq!(f.pointer, at, "the arrow stays where it was");
    assert_eq!(f.phase, Phase::Power);
    assert!(s.take_input().is_none());
}

/// `a`'s desktop, locked, with the lock screen shown. The last serial is 2.
fn locked() -> State {
    let mut s = greeter();
    type_in(&mut s, &[4, usage::ENTER, 5, usage::ENTER]);
    let mut b = [0; CAP];
    assert!(s.login_message(&mut b).unwrap().is_some());
    let mut m = Message::signal(Kind::Accepted, 1);
    m.name = "a";
    m.ticket = [77; 16];
    assert!(s.login_reply(m).unwrap());
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f]);
    assert!(s.login_message(&mut b).unwrap().is_some());
    assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
    s.login_painted();
    s
}

/// The Shut down… box answered with an administrator's name and password: its `txid`.
fn ask(s: &mut State) -> u32 {
    open(s);
    type_in(s, &[5, usage::ENTER, 6, usage::ENTER]);
    let txid = asked(s).0;
    s.login_painted();
    txid
}

/// The kind of the message waiting for `logind`, if any.
fn sent(s: &mut State) -> Option<Kind> {
    let mut b = [0; CAP];
    let n = s.login_message(&mut b).unwrap()?;
    let m = Message::decode(&b[..n], 0).unwrap();
    assert_eq!(m.serial, 2);
    Some(m.kind)
}

fn reply(s: &mut State, kind: Kind) {
    s.login_reply(Message::signal(kind, 2)).unwrap();
    s.login_painted();
}

/// `a`'s lock screen with a granted Shut down… held up by an application.
fn blocked() -> State {
    let mut s = locked();
    let txid = ask(&mut s);
    assert!(s.power_reply(txid, OK, 1));
    reply(&mut s, Kind::Shutdown);
    assert_eq!(phase(&s), Phase::PowerGoing);
    reply(&mut s, Kind::Waiting);
    assert_eq!(phase(&s), Phase::PowerWaiting);
    s
}

#[test]
fn the_administrator_can_force_a_locked_session_to_end() {
    let mut s = blocked();
    assert_eq!(s.mark(DESKTOP), Mark::Admin);
    // F alone never forces: it asks, and Esc goes back to waiting.
    type_in(&mut s, &[0x09]);
    assert_eq!(phase(&s), Phase::PowerForce);
    assert_eq!(sent(&mut s), None);
    s.login_painted();
    type_in(&mut s, &[usage::ESCAPE]);
    assert_eq!(phase(&s), Phase::PowerWaiting);
    s.login_painted();
    type_in(&mut s, &[0x09]);
    // Not before the question is shown.
    type_in(&mut s, &[usage::ENTER]);
    assert_eq!(sent(&mut s), None);
    s.login_painted();
    type_in(&mut s, &[usage::ENTER]);
    assert_eq!(sent(&mut s), Some(Kind::Force));
    assert_eq!(phase(&s), Phase::PowerGoing);
    // The session's end does not bring a login form up while the machine goes down.
    reply(&mut s, Kind::Ended);
    assert_eq!(phase(&s), Phase::PowerGoing);
    assert_eq!(s.login_user(), None);
}

#[test]
fn a_cancelled_shutdown_returns_to_the_lock_screen() {
    let mut s = blocked();
    type_in(&mut s, &[usage::ESCAPE]);
    assert_eq!(sent(&mut s), Some(Kind::Abort));
    assert_eq!(phase(&s), Phase::PowerCancelling);
    s.login_painted();
    // No key counts until `logind` has the session back.
    type_in(&mut s, &[usage::ESCAPE, 0x09, usage::ENTER]);
    assert_eq!((phase(&s), sent(&mut s)), (Phase::PowerCancelling, None));
    reply(&mut s, Kind::Refused);
    let f = s.greeter().unwrap();
    assert_eq!((f.phase, f.locked, f.name), (Phase::Entry, true, "a"));
    assert!(s.protected());
    assert_eq!(s.mark(DESKTOP), Mark::Login);
}

#[test]
fn a_shutdown_that_ends_by_itself_never_leaves_the_box_stuck_or_the_desktop_open() {
    // `logind` gave the session back: a vote against, no answer in time, or busy.
    for waiting in [false, true] {
        let mut s = blocked();
        if !waiting {
            type_in(&mut s, &[0x09]);
            s.login_painted();
        }
        reply(&mut s, Kind::Refused);
        assert_eq!(phase(&s), Phase::PowerUnavailable);
        assert!(s.protected() && s.login_deadline().is_some());
        type_in(&mut s, &[usage::ESCAPE]);
        let f = s.greeter().unwrap();
        assert_eq!((f.phase, f.locked), (Phase::Entry, true));
    }
    // `init` cancelled it and `logind` said nothing, on the lock screen and the greeter.
    for mut s in [locked(), greeter()] {
        let txid = ask(&mut s);
        assert!(s.power_reply(txid, OK, 1));
        s.power_notice(true, 5);
        assert_eq!(phase(&s), Phase::PowerUnavailable);
        assert!(s.login_deadline().is_some());
        s.login_painted();
        type_in(&mut s, &[usage::ESCAPE]);
        assert_eq!(phase(&s), Phase::Entry);
    }
}

#[test]
fn a_cancel_that_overtakes_the_grant_still_ends_the_wait() {
    let mut s = locked();
    let txid = ask(&mut s);
    s.power_notice(false, 1);
    s.power_notice(true, 1);
    assert_eq!(
        phase(&s),
        Phase::PowerChecking,
        "the answer is still to come"
    );
    assert!(s.power_reply(txid, OK, 2));
    assert_eq!(phase(&s), Phase::PowerUnavailable);
    // An older schedule's cancel does not count against the one granted after it.
    let mut s = locked();
    let txid = ask(&mut s);
    s.power_notice(true, 1);
    s.power_notice(false, 1);
    assert!(s.power_reply(txid, OK, 2));
    assert_eq!(phase(&s), Phase::PowerGoing);
    // A notice changes no other form.
    let mut s = locked();
    s.power_notice(true, 1);
    assert_eq!(phase(&s), Phase::Entry);
}

#[test]
fn nobody_at_the_lock_screen_can_force_a_shutdown_they_did_not_authorise() {
    // A schedule from a console comes due while `a` is away.
    let mut s = locked();
    type_in(&mut s, &[5]);
    reply(&mut s, Kind::Shutdown);
    assert_eq!(phase(&s), Phase::Entry);
    reply(&mut s, Kind::Waiting);
    // It is called off, and the form starts again rather than keep half a password.
    assert_eq!(sent(&mut s), Some(Kind::Abort));
    let f = s.greeter().unwrap();
    assert_eq!((f.phase, f.locked, f.dots), (Phase::Entry, true, 0));
    type_in(&mut s, &[0x09, usage::ESCAPE]);
    assert_eq!(sent(&mut s), None);
    // The same with a Shut down… box nobody has answered.
    let mut s = locked();
    open(&mut s);
    reply(&mut s, Kind::Waiting);
    assert_eq!(sent(&mut s), Some(Kind::Abort));
    assert_eq!(phase(&s), Phase::Entry);
}

#[test]
fn leaving_the_lock_screen_calls_a_held_up_shutdown_off() {
    // Whoever comes back to F6 may not be the administrator who gave the password.
    for forcing in [false, true] {
        for switch in [false, true] {
            let mut s = blocked();
            if forcing {
                type_in(&mut s, &[0x09]);
                s.login_painted();
            }
            if switch {
                chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
            } else {
                s.output_lost();
            }
            assert_eq!(sent(&mut s), Some(Kind::Abort), "{forcing} {switch}");
            s.login_reply(Message::signal(Kind::Refused, 2)).unwrap();
            if switch {
                chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
            }
            let f = s.greeter().unwrap();
            assert_eq!((f.phase, f.locked), (Phase::Entry, true));
        }
    }
}

#[test]
fn leaving_before_anything_holds_the_shutdown_up_only_withdraws_the_force() {
    let mut s = locked();
    let txid = ask(&mut s);
    assert!(s.power_reply(txid, OK, 1));
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F1]);
    // Nothing to decide yet: with no blocker it goes on.
    assert_eq!(sent(&mut s), None);
    reply(&mut s, Kind::Waiting);
    assert_eq!(sent(&mut s), Some(Kind::Abort));
    s.login_reply(Message::signal(Kind::Refused, 2)).unwrap();
    chord(&mut s, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
    assert_eq!(phase(&s), Phase::Entry);
    // The next one is the administrator's again.
    s.login_painted();
    let txid = ask(&mut s);
    assert!(s.power_reply(txid, OK, 1));
    reply(&mut s, Kind::Waiting);
    assert_eq!(phase(&s), Phase::PowerWaiting);
}
