//! Host tests for the schedule (shutdown phase Task 3).

use std::string::ToString;

use sumi_proto::HEADER_LEN;
use sumi_proto::screen::{NOTICE_CANCELLED, NOTICE_REMINDER, NOTICE_SCHEDULED};

use super::*;

const S: u64 = 1_000_000_000;

fn notice(kind: u8, deadline_s: u64, message: &str) -> Due {
    Due::Notice {
        kind,
        action: Action::PowerOff,
        deadline_ns: deadline_s * S,
        message: message.to_string(),
    }
}

#[test]
fn schedule_then_tick() {
    let mut s = Schedule::new();
    assert_eq!(s.next_deadline(), None);
    assert_eq!(
        s.schedule(Action::PowerOff, 900, "m", 0),
        Ok(notice(NOTICE_SCHEDULED, 900, "m"))
    );
    assert_eq!(s.next_deadline(), Some(300 * S));
    assert_eq!(s.tick(299 * S), None);
    for t in [300, 600, 840] {
        assert_eq!(
            s.tick(t * S),
            Some(notice(NOTICE_REMINDER, 900, "m")),
            "{t}"
        );
    }
    assert_eq!(s.next_deadline(), Some(900 * S));
    assert_eq!(s.tick(899 * S), None);
    assert!(!s.stopping());
    assert_eq!(s.tick(900 * S), Some(Due::Stop(Action::PowerOff)));
    assert!(s.stopping());
    assert_eq!(s.tick(901 * S), None);
    assert_eq!(s.next_deadline(), None);
}

#[test]
fn reminders_only_ahead() {
    let mut s = Schedule::new();
    s.schedule(Action::Reboot, 120, "", 1000 * S).unwrap();
    assert_eq!(s.next_deadline(), Some(1060 * S));
    assert!(matches!(
        s.tick(1060 * S),
        Some(Due::Notice {
            kind: NOTICE_REMINDER,
            action: Action::Reboot,
            ..
        })
    ));
    assert_eq!(s.next_deadline(), Some(1120 * S));
    // A reminder exactly at the deadline is not given: the stop is.
    let mut s = Schedule::new();
    s.schedule(Action::PowerOff, 600, "", 0).unwrap();
    assert_eq!(s.next_deadline(), Some(300 * S));
    // Now.
    let mut s = Schedule::new();
    assert_eq!(
        s.schedule(Action::PowerOff, 0, "now", 5 * S),
        Ok(Due::Notice {
            kind: NOTICE_SCHEDULED,
            action: Action::PowerOff,
            deadline_ns: 5 * S,
            message: "now".to_string()
        })
    );
    assert_eq!(s.next_deadline(), Some(5 * S));
    assert_eq!(s.tick(5 * S), Some(Due::Stop(Action::PowerOff)));
}

#[test]
fn replace() {
    let mut s = Schedule::new();
    s.schedule(Action::PowerOff, 900, "a", 0).unwrap();
    s.tick(300 * S);
    assert_eq!(
        s.schedule(Action::Reboot, 100, "b", 400 * S),
        Ok(Due::Notice {
            kind: NOTICE_SCHEDULED,
            action: Action::Reboot,
            deadline_ns: 500 * S,
            message: "b".to_string()
        })
    );
    let p = s.pending().unwrap();
    assert_eq!(
        (p.action, p.deadline_ns, p.message.as_str()),
        (Action::Reboot, 500 * S, "b")
    );
    assert_eq!(s.next_deadline(), Some(440 * S));
}

#[test]
fn cancel_nothing_pending() {
    let mut s = Schedule::new();
    assert_eq!(s.cancel("x"), Err(Refused::NothingPending));
    s.schedule(Action::PowerOff, 900, "a", 0).unwrap();
    assert_eq!(
        s.cancel(" oops\n"),
        Ok(notice(NOTICE_CANCELLED, 900, "oops"))
    );
    assert_eq!(s.pending(), None);
    assert_eq!(s.next_deadline(), None);
    assert_eq!(s.cancel("x"), Err(Refused::NothingPending));
    assert!(!s.stopping());
}

#[test]
fn cancel_after_stop_is_busy() {
    let mut s = Schedule::new();
    s.schedule(Action::PowerOff, 0, "", 0).unwrap();
    assert_eq!(s.tick(0), Some(Due::Stop(Action::PowerOff)));
    assert_eq!(s.cancel(""), Err(Refused::Busy));
    assert!(s.stopping());
}

#[test]
fn schedule_after_stop_is_busy() {
    let mut s = Schedule::new();
    s.schedule(Action::Reboot, 1, "", 0).unwrap();
    s.tick(S);
    assert_eq!(s.schedule(Action::PowerOff, 10, "", S), Err(Refused::Busy));
}

#[test]
fn delay_over_a_week() {
    let mut s = Schedule::new();
    assert!(s.schedule(Action::PowerOff, DELAY_MAX_S, "", 0).is_ok());
    assert_eq!(
        s.schedule(Action::PowerOff, DELAY_MAX_S + 1, "", 0),
        Err(Refused::Invalid)
    );
    // A refused request leaves the pending one alone.
    assert_eq!(s.pending().unwrap().deadline_ns, u64::from(DELAY_MAX_S) * S);
    assert_eq!(
        s.schedule(Action::PowerOff, 1, &"a".repeat(201), 0),
        Err(Refused::Invalid)
    );
    assert_eq!(s.cancel(&"a".repeat(201)), Err(Refused::Invalid));
    assert!(s.pending().is_some());
}

#[test]
fn clean_message_cases() {
    assert_eq!(clean_message("a\x1b[2Jb").as_deref(), Ok("a?[2Jb"));
    assert_eq!(clean_message("\u{9b}x").as_deref(), Ok("?x"));
    assert_eq!(clean_message("  a \t\n b  ").as_deref(), Ok("a b"));
    assert_eq!(clean_message(&"a".repeat(201)), Err(Refused::Invalid));
    let euros = "€".repeat(66);
    assert_eq!(euros.len(), 198);
    assert_eq!(clean_message(&euros), Ok(euros));
    assert_eq!(clean_message("\x07\x07").as_deref(), Ok("??"));
    assert_eq!(clean_message("a\x7fb\0").as_deref(), Ok("a?b?"));
    assert_eq!(clean_message("").as_deref(), Ok(""));
    assert_eq!(clean_message(" \t ").as_deref(), Ok(""));
    assert_eq!(clean_message(&"a".repeat(200)).map(|s| s.len()), Ok(200));
}

#[test]
fn action_from_wire() {
    assert_eq!(Action::from_wire(1), Some(Action::PowerOff));
    assert_eq!(Action::from_wire(2), Some(Action::Reboot));
    assert_eq!(Action::from_wire(0), None);
    assert_eq!(Action::from_wire(3), None);
}

/// A `Schedule` request's bytes.
fn schedule_msg(action: u8, delay_s: u32, message: &str) -> std::vec::Vec<u8> {
    let mut buf = [0u8; 256];
    let n = sumi_proto::power::Schedule {
        action,
        delay_s,
        message,
    }
    .encode(&mut buf)
    .unwrap();
    buf[..n].to_vec()
}

/// A `Cancel` request's bytes.
fn cancel_msg(message: &str) -> std::vec::Vec<u8> {
    let mut buf = [0u8; 256];
    let n = sumi_proto::power::Cancel { message }
        .encode(&mut buf)
        .unwrap();
    buf[..n].to_vec()
}

/// What `init` answers on `/admin/power` (shutdown spec §5.3; Task 8's rulings): every refusal
/// by its status, and what each accepted request does.
#[test]
fn power_request_answers() {
    use sumi_proto::power::{ACTION_POWER_OFF, ACTION_REBOOT};
    use sumi_proto::{BUSY, NOT_FOUND, OK, UNSUPPORTED};
    let invalid = sumi_proto::from_error(sumi_abi::Error::Invalid);
    let mut s = Schedule::new();
    // A cancel with nothing pending.
    let a = answer(&mut s, &cancel_msg("x"), 0);
    assert_eq!((a.status(), &a), (NOT_FOUND, &Answer::Refused(NOT_FOUND)));
    // An unknown action byte, and a delay over a week: `INVALID`, nothing scheduled.
    assert_eq!(answer(&mut s, &schedule_msg(3, 10, ""), 0).status(), invalid);
    assert_eq!(answer(&mut s, &schedule_msg(0, 10, ""), 0).status(), invalid);
    assert_eq!(
        answer(&mut s, &schedule_msg(ACTION_POWER_OFF, DELAY_MAX_S + 1, ""), 0).status(),
        invalid
    );
    assert_eq!(s.pending(), None);
    // A message that does not decode (over 200 bytes, or not UTF-8): `INVALID`, not
    // `BAD_MESSAGE`.
    let mut long = schedule_msg(ACTION_POWER_OFF, 10, &"a".repeat(200));
    let len_at = HEADER_LEN + 5;
    long[len_at] = 201;
    long.push(b'a');
    assert_eq!(answer(&mut s, &long, 0).status(), invalid);
    let mut bad = schedule_msg(ACTION_POWER_OFF, 10, "ab");
    let last = bad.len() - 1;
    bad[last] = 0xff;
    assert_eq!(answer(&mut s, &bad, 0).status(), invalid);
    let mut bad = cancel_msg("ab");
    let last = bad.len() - 1;
    bad[last] = 0xff;
    assert_eq!(answer(&mut s, &bad, 0).status(), invalid);
    assert_eq!(s.pending(), None);
    // Another ordinal is not this protocol's.
    let mut other = cancel_msg("");
    other[4] = 0x99;
    assert_eq!(answer(&mut s, &other, 0).status(), UNSUPPORTED);
    // Scheduled: `OK`, with the notice; the message cleaned.
    let a = answer(&mut s, &schedule_msg(ACTION_REBOOT, 300, "bye\x1b"), 7 * S);
    assert_eq!(a.status(), OK);
    assert_eq!(
        a,
        Answer::Scheduled {
            action: Action::Reboot,
            delay_s: 300,
            notice: Due::Notice {
                kind: NOTICE_SCHEDULED,
                action: Action::Reboot,
                deadline_ns: 307 * S,
                message: "bye?".to_string(),
            },
        }
    );
    // Cancelled: `OK`, naming what was pending.
    let a = answer(&mut s, &cancel_msg("no"), 8 * S);
    assert_eq!(a.status(), OK);
    assert_eq!(
        a,
        Answer::Cancelled {
            action: Action::Reboot,
            notice: Due::Notice {
                kind: NOTICE_CANCELLED,
                action: Action::Reboot,
                deadline_ns: 307 * S,
                message: "no".to_string(),
            },
        }
    );
    // Once the stop was given, every request is `BUSY`, even one that would be `INVALID`.
    answer(&mut s, &schedule_msg(ACTION_POWER_OFF, 0, ""), 9 * S);
    assert_eq!(s.tick(9 * S), Some(Due::Stop(Action::PowerOff)));
    for msg in [
        schedule_msg(ACTION_POWER_OFF, 10, ""),
        schedule_msg(9, 10, ""),
        cancel_msg(""),
        long,
    ] {
        assert_eq!(answer(&mut s, &msg, 10 * S).status(), BUSY);
    }
    assert!(s.stopping());
}
