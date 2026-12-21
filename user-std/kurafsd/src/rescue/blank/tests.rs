//! Real media and a simulated primary disk. Any attempted mutation
//! during refusal fails the test, even when it would write zeros.
use super::*;
use crate::{blk::BlkDisk, export::tests::opener, rescue::tests::source::reinstall::medium};
use sumi_kurafs::sim::SimDisk;
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};

fn client() -> Client {
    Client {
        conn: 9,
        stamp: Stamp {
            pid: 1,
            app: 2,
            uid: RESCUE_UID,
            gid: RESCUE_GID,
            ..Default::default()
        },
    }
}

const ID: Target = Target {
    serial: 0x1234abcd11112222,
    generation: 7,
    bytes: 48 << 20,
};

#[test]
fn blank_approval_is_local_single_sender_and_short_lived() {
    let c = client();
    let line = phrase(ID.serial);
    let t = [4; 16];
    let consent = Consent {
        client: c,
        ticket: t,
        target: ID,
        deadline: 45,
    };
    assert!(consent.accepts(c, t, &line, 44));
    assert!(!consent.accepts(c, t, &line, 45));
    assert!(!consent.accepts(c, [2; 16], &line, 44));
    assert!(!consent.accepts(c, t, "INSTALL 1234-ABCE", 44));
    assert!(!consent.accepts(Client { conn: 8, ..c }, t, &line, 44));
    let mut other = c;
    other.stamp.pid += 1;
    assert!(!consent.accepts(other, t, &line, 44));
    let mut s = Session::default();
    let mut msg = [0; 32];
    let n = Ask::Review.encode(&mut msg).unwrap();
    let q = &mut msg[..n];
    sumi_proto::header::set_txid(q, 7).unwrap();
    let h = Header::decode(q).unwrap();
    let mut wrong = c.stamp;
    wrong.uid = 0;
    assert_eq!(s.enqueue(c.conn, wrong, h, q, 0), Err(BAD_MESSAGE));
    assert_eq!(s.enqueue(c.conn, c.stamp, h, q, 1), Err(BAD_MESSAGE));
    s.enqueue(c.conn, c.stamp, h, q, 0).unwrap();
    s.close(c.conn);
    assert!(s.pending.is_none());
}

#[test]
fn a_new_blank_disk_with_the_same_short_id_cannot_inherit_consent() {
    let (bay, pin) = medium(false);
    let read = || {
        let disk = BlkDisk::open(opener(&bay)(0, 0).unwrap()).unwrap();
        Medium::read(disk, Some(pin), None, None).unwrap()
    };
    let mut s = Session::default();
    for changed in [
        Target {
            serial: ID.serial + 1,
            ..ID
        },
        Target {
            generation: 8,
            ..ID
        },
        Target {
            bytes: 64 << 20,
            ..ID
        },
    ] {
        let mut reader = crate::rescue::ReadOnlyDisk::new(SimDisk::new(ID.bytes));
        let mut id = 0;
        let reply = s
            .propose(
                client(),
                &mut reader,
                ID,
                Installation {
                    media: read(),
                    console_conf: b"test",
                    wall: 123456,
                },
                || {
                    id += 1;
                    Some([id; 16])
                },
                || 5,
            )
            .unwrap();
        assert_eq!(reader.denied(), 0);
        assert!(matches!(reply,Reply::Review{serial,..} if serial==ID.serial));
        let mut opened = 0;
        let reply = s.review.take().unwrap().apply(
            read(),
            |write| {
                assert!(write);
                opened += 1;
                Some((reader.clone(), changed))
            },
            || true,
        );
        assert_eq!(reader.denied(), 0);
        assert_eq!(opened, 1);
        assert!(matches!(reply, Reply::Refused(_)));
    }
}

/// Exercise the same three opens as the guest. The synthetic primary
/// permits only one user at a time and panics on a read-side write.
#[test]
fn closing_at_the_write_boundary_or_losing_readback_never_confirms() {
    use crate::rescue::tests::source::Media;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    let (bay, pin) = medium(false);
    let read = || {
        let disk = BlkDisk::open(opener(&bay)(0, 0).unwrap()).unwrap();
        Medium::read(disk, Some(pin), None, None).unwrap()
    };
    for (disconnect, lose_reader) in [(true, false), (false, true), (false, false)] {
        let disk = Rc::new(RefCell::new(SimDisk::new(ID.bytes)));
        let active = Rc::new(Cell::new(false));
        let mut order = Vec::new();
        let mut open = |writer| {
            assert!(!active.replace(true));
            order.push(writer);
            Media {
                disk: disk.clone(),
                active: active.clone(),
                writer,
            }
        };
        let mut s = Session::default();
        let mut id = 0;
        s.propose(
            client(),
            &mut open(false),
            ID,
            Installation {
                media: read(),
                console_conf: b"test",
                wall: 123456,
            },
            || {
                id += 1;
                Some([id; 16])
            },
            || 5,
        )
        .unwrap();
        let checked = Cell::new(false);
        let reply = s.review.take().unwrap().apply(
            read(),
            |writer| {
                if !writer && lose_reader {
                    None
                } else {
                    Some((open(writer), ID))
                }
            },
            || !checked.replace(true) || !disconnect,
        );
        assert!(!active.get());
        if disconnect {
            assert!(matches!(reply, Reply::Refused(_)), "{reply:?}");
            assert_eq!(disk.borrow().writes(), 0);
            assert_eq!(order, [false, true]);
        } else if lose_reader {
            assert!(matches!(reply, Reply::Uncertain(_)), "{reply:?}");
            assert!(disk.borrow().writes() > 0);
            assert_eq!(order, [false, true]);
        } else {
            assert!(matches!(reply, Reply::Verified(_)), "{reply:?}");
            assert_eq!(order, [false, true, false]);
        }
    }
}
