//! The panel's messages from appd and its storage line: one item shows
//! for its time once drawn, one waits, and each is acknowledged once.
use super::*;
use sumi_proto::{
    BAD_MESSAGE,
    power::ACTION_REBOOT,
    screen::{NOTICE_SCHEDULED, Notice},
};

fn item(id: u64, text: &str) -> Item {
    Item::new(id, text).unwrap()
}

#[test]
fn appd_sends_power_notices_and_storage_items_and_nothing_else() {
    let mut b = [0; READ_MAX];
    let n = Notice {
        kind: NOTICE_SCHEDULED,
        action: ACTION_REBOOT,
        deadline_ns: 99,
        message: "",
    }
    .encode(&mut b)
    .unwrap();
    assert_eq!(
        from_session(&b[..n]),
        Ok(FromSession::Power {
            kind: NOTICE_SCHEDULED,
            action: ACTION_REBOOT,
            deadline_ns: 99
        })
    );
    let k = item(4, "notes.txt damaged").encode();
    assert!(k.len() <= READ_MAX);
    assert_eq!(
        from_session(&k),
        Ok(FromSession::Storage(item(4, "notes.txt damaged")))
    );
    assert_eq!(from_session(&k[..k.len() - 1]), Err(BAD_MESSAGE));
    assert_eq!(from_session(b"KACK\0\0\0\0\0\0\0\0"), Err(BAD_MESSAGE));
    assert_eq!(from_session(&[]), Err(BAD_MESSAGE));
    // The longest item fits the read buffer.
    let long = item(1, &"x".repeat(200)).encode();
    assert_eq!(long.len(), sumi_exchange::kura::MAX);
    assert!(long.len() <= READ_MAX);
}

#[test]
fn an_item_is_acknowledged_once_when_first_presented_and_stays_its_time() {
    let mut l = Line::default();
    assert_eq!(l.draw(), None);
    assert_eq!(l.presented(0), None);
    l.offer(item(0, "Storage degraded"));
    assert_eq!(l.draw(), Some("Storage degraded"));
    assert!(!l.timed());
    assert_eq!(l.presented(5), Some(ack(0)));
    assert!(l.timed());
    // Redrawn later in its time: no second KACK.
    assert_eq!(l.draw(), Some("Storage degraded"));
    assert_eq!(l.presented(6), None);
    assert!(!l.tick(5 + SHOW_NS - 1));
    assert!(l.tick(5 + SHOW_NS));
    assert_eq!(l.draw(), None);
    assert!(!l.timed());
}

#[test]
fn a_discarded_frame_does_not_acknowledge() {
    let mut l = Line::default();
    l.offer(item(7, "File repaired"));
    assert!(l.draw().is_some());
    l.discarded();
    assert_eq!(l.presented(1), None);
    assert!(!l.timed());
    assert!(!l.tick(SHOW_NS * 2));
    assert!(l.draw().is_some());
    assert_eq!(l.presented(2), Some(ack(7)));
}

#[test]
fn one_item_waits_behind_the_one_showing_and_follows_it() {
    let mut l = Line::default();
    l.offer(item(0, "Storage degraded"));
    l.draw();
    assert_eq!(l.presented(0), Some(ack(0)));
    l.offer(item(3, "a.txt damaged"));
    // Still the first during its time.
    assert_eq!(l.draw(), Some("Storage degraded"));
    assert_eq!(l.presented(1), None);
    assert!(l.tick(SHOW_NS));
    assert_eq!(l.draw(), Some("a.txt damaged"));
    assert_eq!(l.presented(SHOW_NS + 1), Some(ack(3)));
    assert!(l.tick(2 * SHOW_NS + 1));
    assert_eq!(l.draw(), None);
}

#[test]
fn an_item_offered_while_none_shows_shows_at_once() {
    let mut l = Line::default();
    l.offer(item(0, "Storage stopped"));
    assert_eq!(l.draw(), Some("Storage stopped"));
    l.offer(item(0, "Storage read-only"));
    assert_eq!(l.draw(), Some("Storage stopped"));
}
