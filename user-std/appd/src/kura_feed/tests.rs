//! The panel feed keeps one item unacknowledged, puts alerts before
//! notices, and drains outstanding notices one acknowledgement at a time.
use super::*;
use sumi_proto::kura::{
    Alert, PoolState,
    alert::{DAMAGE, DEGRADED},
};

fn alert(seq: u64, class: u8) -> Event {
    Event::Alert(Alert {
        seq,
        pool: 0,
        class,
        state: PoolState::Degraded,
        read_only: false,
        utc: 0,
        suppressed: 0,
    })
}

fn show(id: u64, text: &str) -> Option<Want> {
    Some(Want::Show(Item::new(id, text).unwrap()))
}

#[test]
fn the_login_delivery_fetches_notices_first_and_drains_them() {
    let mut f = Feed::default();
    assert_eq!(f.want(), Some(Want::Fetch));
    let item = f.fetched(Some((4, "notes.txt damaged"))).unwrap();
    assert_eq!(item, Item::new(4, "notes.txt damaged").unwrap());
    assert_eq!(f.want(), None);
    assert_eq!(f.ack(4), Some(Ack::Notice(4)));
    // The next outstanding one, until none is left.
    assert_eq!(f.want(), Some(Want::Fetch));
    assert_eq!(f.fetched(None), None);
    assert_eq!(f.want(), None);
}

#[test]
fn one_item_waits_for_its_ack_before_the_next_is_sent() {
    let mut f = Feed::default();
    assert_eq!(f.want(), Some(Want::Fetch));
    assert_eq!(f.fetched(None), None);
    f.event(&alert(1, DEGRADED));
    f.event(&alert(2, DAMAGE));
    assert_eq!(f.want(), show(0, "Storage degraded"));
    assert_eq!(f.want(), None);
    f.event(&Event::Notices);
    assert_eq!(f.want(), None);
    // A fetch answered while an item is out shows nothing.
    assert_eq!(f.fetched(Some((9, "File repaired"))), None);
    assert_eq!(f.ack(0), Some(Ack::Local));
    assert_eq!(f.want(), show(0, "Storage damage found"));
    assert_eq!(f.ack(0), Some(Ack::Local));
    assert_eq!(f.want(), Some(Want::Fetch));
    assert!(f.fetched(Some((9, "File repaired"))).is_some());
    assert_eq!(f.want(), None);
}

#[test]
fn an_ack_for_another_item_is_not_ours() {
    let mut f = Feed::default();
    assert_eq!(f.ack(0), None);
    assert_eq!(f.want(), Some(Want::Fetch));
    f.fetched(Some((4, "File cleaned"))).unwrap();
    assert_eq!(f.ack(0), None);
    assert_eq!(f.ack(5), None);
    assert_eq!(f.want(), None);
    assert_eq!(f.ack(4), Some(Ack::Notice(4)));
    assert_eq!(f.ack(4), None);
}

#[test]
fn reserved_classes_and_quiet_events_show_nothing_and_the_queue_is_bounded() {
    let mut f = Feed::default();
    assert_eq!(f.want(), Some(Want::Fetch));
    f.fetched(None);
    for e in [alert(1, 9), Event::Lost, Event::Restarted, Event::Timeout] {
        f.event(&e);
    }
    f.event(&Event::State(PoolState::Healthy));
    assert_eq!(f.want(), None);
    f.event(&Event::State(PoolState::ReadOnly));
    for s in 0..QUEUE as u64 {
        f.event(&alert(s + 2, DAMAGE));
    }
    // The oldest, the catch-up line, was dropped for the newest.
    for _ in 0..QUEUE {
        assert_eq!(f.want(), show(0, "Storage damage found"));
        assert_eq!(f.ack(0), Some(Ack::Local));
    }
    assert_eq!(f.want(), None);
}

#[test]
fn a_new_panel_gets_the_unacknowledged_item_again() {
    let mut f = Feed::default();
    assert_eq!(f.resend(), None);
    f.event(&Event::State(PoolState::Degraded));
    assert_eq!(f.want(), show(0, "Storage degraded"));
    assert_eq!(f.resend(), Item::new(0, "Storage degraded"));
    assert_eq!(f.want(), None);
    f.ack(0).unwrap();
    assert_eq!(f.resend(), None);
}

#[test]
fn a_notice_with_id_zero_or_no_text_is_not_shown() {
    let mut f = Feed::default();
    assert_eq!(f.want(), Some(Want::Fetch));
    assert_eq!(f.fetched(Some((0, "File cleaned"))), None);
    assert_eq!(f.fetched(Some((3, ""))), None);
    assert_eq!(f.want(), None);
}
