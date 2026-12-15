use super::*;
fn peer(pid: u64) -> Peer {
    Peer {
        session: 33,
        uid: 5,
        app: pid + 20,
        pid,
    }
}
fn setup() -> (Session, Peer, Peer) {
    (Session::new(33, 5).unwrap(), peer(4), peer(7))
}
fn copy(s: &mut Session, source: Peer) -> Offer {
    s.offer(source, Slot::Clipboard, vec![Format::Text], false)
        .unwrap()
}
fn paste(s: &mut Session, dest: Peer, offer: Offer) -> Ticket {
    s.gesture(dest, Gesture::Paste, 10).unwrap();
    s.request(dest, offer, Format::Text, Operation::Copy, 11)
        .unwrap()
}
#[test]
fn no_data_without_a_single_focused_paste() {
    let (mut s, a, b) = setup();
    let offer = copy(&mut s, a);
    assert!(
        s.request(b, offer, Format::Text, Operation::Copy, 1)
            .is_err()
    );
    let t = paste(&mut s, b, offer);
    assert!(
        s.request(b, offer, Format::Text, Operation::Copy, 12)
            .is_err()
    );
    assert!(
        s.deliver(b, t, Payload::<()>::Bytes(b"x".to_vec()), 13)
            .is_err()
    );
    let data = s
        .deliver(a, t, Payload::<()>::Bytes(b"ok".to_vec()), 14)
        .unwrap();
    assert_eq!(data.destination, b);
    assert_eq!(s.finish(b, t, true, 15), Ok(Finish::Keep));
    assert!(s.finish(b, t, true, 16).is_err())
}
#[test]
fn primary_is_separate_and_opt_in() {
    let (mut s, a, b) = setup();
    let c = copy(&mut s, a);
    assert!(
        s.offer(a, Slot::Primary, vec![Format::Text], false)
            .is_err()
    );
    s.primary(true);
    let p = s
        .offer(a, Slot::Primary, vec![Format::Text], false)
        .unwrap();
    s.gesture(b, Gesture::Paste, 1).unwrap();
    assert!(s.request(b, p, Format::Text, Operation::Copy, 2).is_err());
    s.gesture(b, Gesture::Middle, 2).unwrap();
    let t = s.request(b, p, Format::Text, Operation::Copy, 3).unwrap();
    s.primary(false);
    assert!(s.deliver(a, t, Payload::<()>::Bytes(vec![]), 4).is_err());
    paste(&mut s, b, c);
}
#[test]
fn expired_revoked_and_replaced_owners() {
    for i in 0..5 {
        let (mut s, a, b) = setup();
        let o = copy(&mut s, a);
        let t = paste(&mut s, b, o);
        match i {
            0 => {
                copy(&mut s, a);
            }
            1 => s.disconnect(a),
            2 => s.suspend(),
            3 => s.logout(),
            _ => s.expire(u64::MAX),
        }
        assert!(s.deliver(a, t, Payload::<()>::Bytes(vec![]), 14).is_err());
        if i == 3 {
            assert!(
                s.offer(a, Slot::Clipboard, vec![Format::Text], false)
                    .is_err()
            );
        }
    }
}
fn drag(s: &mut Session, a: Peer, b: Peer) -> Ticket {
    let o = s
        .offer(a, Slot::Drag, vec![Format::Text, Format::Files], true)
        .unwrap();
    assert_eq!(s.hover(o, b).unwrap(), [Format::Text, Format::Files]);
    assert!(s.request(b, o, Format::Text, Operation::Move, 1).is_err());
    s.gesture(b, Gesture::Drop, 2).unwrap();
    s.request(b, o, Format::Text, Operation::Move, 3).unwrap()
}
#[test]
fn source_deletion_needs_acknowledged_move() {
    for i in 0..5 {
        let (mut s, a, b) = setup();
        let t = drag(&mut s, a, b);
        assert!(s.finish(b, t, true, 4).is_err());
        s.deliver(a, t, Payload::<()>::Bytes(b"copied".to_vec()), 5)
            .unwrap();
        match i {
            0 => assert_eq!(
                s.finish(b, t, true, 6),
                Ok(Finish::Remove {
                    source: a,
                    offer: t.offer
                })
            ),
            1 => assert_eq!(s.finish(b, t, false, 6), Ok(Finish::Keep)),
            2 => s.disconnect(b),
            3 => s.cancel(a, t).unwrap(),
            _ => s.expire(u64::MAX),
        }
        assert!(s.finish(b, t, true, 7).is_err());
    }
}
#[test]
fn reject_paths_oversize_and_invalid_utf8() {
    let (mut s, a, b) = setup();
    for (f, data) in [
        (Format::Text, vec![0xff]),
        (Format::Files, b"/home/data".to_vec()),
        (Format::Rich, vec![0; MAX_BYTES + 1]),
    ] {
        let o = s.offer(a, Slot::Clipboard, vec![f.clone()], false).unwrap();
        s.gesture(b, Gesture::Paste, 10).unwrap();
        let t = s.request(b, o, f, Operation::Copy, 11).unwrap();
        assert!(s.deliver(a, t, Payload::<()>::Bytes(data), 12).is_err());
        assert!(s.finish(b, t, true, 13).is_err());
    }
}
#[test]
fn changes_of_hover_and_focus_retire_pending_gestures() {
    let (mut s, a, b) = setup();
    let o = s.offer(a, Slot::Drag, vec![Format::Text], false).unwrap();
    assert!(s.hover(o, Peer { uid: 7, ..b }).is_err());
    s.hover(o, b).unwrap();
    s.gesture(b, Gesture::Drop, 0).unwrap();
    s.hover(o, peer(8)).unwrap();
    s.hover(o, b).unwrap();
    assert!(s.request(b, o, Format::Text, Operation::Copy, 1).is_err());
    let o = copy(&mut s, a);
    s.gesture(b, Gesture::Paste, 1).unwrap();
    copy(&mut s, a);
    assert!(s.request(b, o, Format::Text, Operation::Copy, 2).is_err());
    assert!(
        s.request(b, o, Format::Text, Operation::Copy, u64::MAX)
            .is_err()
    );
}
