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
