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

#[test]
fn an_item_the_panel_did_not_get_is_offered_again() {
    let mut f = Feed::default();
    assert_eq!(f.want(), Some(Want::Fetch));
    assert_eq!(f.fetched(None), None);
    f.event(&alert(1, DEGRADED));
    f.event(&alert(2, DAMAGE));
    assert_eq!(f.want(), show(0, "Storage degraded"));
    // The write failed (not a closed panel): the panel is free again and
    // the same alert comes first, before the one behind it.
    f.unsent();
    assert_eq!(f.resend(), None);
    assert_eq!(f.want(), show(0, "Storage degraded"));
    assert_eq!(f.ack(0), Some(Ack::Local));
    assert_eq!(f.want(), show(0, "Storage damage found"));
    assert_eq!(f.ack(0), Some(Ack::Local));
    // A notice is kept and shown again, after any alert, without a second
    // fetch (each fetch is a NOTICE call on the main loop).
    f.event(&Event::Notices);
    assert_eq!(f.want(), Some(Want::Fetch));
    assert!(f.fetched(Some((6, "notes.txt damaged"))).is_some());
    f.unsent();
    assert_eq!(f.ack(6), None);
    f.event(&alert(3, DEGRADED));
    assert_eq!(f.want(), show(0, "Storage degraded"));
    assert_eq!(f.ack(0), Some(Ack::Local));
    assert_eq!(f.want(), show(6, "notes.txt damaged"));
    f.unsent();
    assert_eq!(f.want(), show(6, "notes.txt damaged"));
    assert_eq!(f.want(), None);
    assert_eq!(f.ack(6), Some(Ack::Notice(6)));
    assert_eq!(f.want(), Some(Want::Fetch));
    // Nothing out: nothing changes.
    let mut idle = Feed::default();
    idle.want();
    idle.fetched(None);
    idle.unsent();
    assert_eq!(idle.want(), None);
}

#[test]
fn a_notice_of_a_kind_this_build_does_not_know_is_still_shown() {
    use sumi_proto::kura::{Notice, notice::UNASSIGNED_TEXT};
    let n = Notice {
        id: 5,
        kind: 99,
        utc: 1,
        ..Default::default()
    };
    let mut f = Feed::default();
    assert_eq!(f.want(), Some(Want::Fetch));
    let text = n.text().unwrap();
    assert_eq!(text, UNASSIGNED_TEXT);
    assert!(f.fetched(Some((n.id, &text))).is_some());
    assert_eq!(f.ack(5), Some(Ack::Notice(5)));
}

#[test]
fn an_alert_put_back_never_grows_the_queue_past_its_bound() {
    let mut f = Feed::default();
    assert_eq!(f.want(), Some(Want::Fetch));
    f.fetched(None);
    f.event(&alert(1, DEGRADED));
    assert_eq!(f.want(), show(0, "Storage degraded"));
    for s in 0..QUEUE as u64 {
        f.event(&alert(s + 2, DAMAGE));
    }
    // Put back in front of a full queue: one over until the next alert,
    // which trims the oldest (the one put back) first.
    f.unsent();
    f.event(&Event::State(PoolState::Stopped));
    let mut shown = Vec::new();
    while let Some(Want::Show(item)) = f.want() {
        shown.push(item.text);
        f.ack(0).unwrap();
    }
    assert_eq!(shown.len(), QUEUE, "{shown:?}");
    assert_eq!(shown.last().map(String::as_str), Some("Storage stopped"));
    assert!(!shown.contains(&"Storage degraded".to_string()));
}
