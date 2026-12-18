use super::*;
use crate::kura::notice::{FILE_DAMAGED, FILE_REPAIRED};

/// Raw bytes, bypassing the encoder's own checks.
fn raw(id: u64, kind: u8, number: u64, utc: u64, detail: &[u8]) -> Vec<u8> {
    let mut b = [0; HEADER_LEN];
    Header::new(NOTICE).encode(&mut b).unwrap();
    let mut v = b.to_vec();
    v.extend_from_slice(&id.to_le_bytes());
    v.push(kind);
    v.extend_from_slice(&number.to_le_bytes());
    v.extend_from_slice(&utc.to_le_bytes());
    v.push(detail.len() as u8);
    v.extend_from_slice(detail);
    v
}

#[test]
fn health_notices_decode_and_can_be_acknowledged() {
    let mut b = [0; 256];
    let mut titles = Vec::new();
    for kind in [FILE_REPAIRED, FILE_DAMAGED] {
        // An unknown clock is zero, as for every other notice kind.
        for utc in [0, 1_800_000_000_000_000_000] {
            let n = Notice {
                id: 7,
                kind,
                utc,
                ..Default::default()
            };
            let len = n.encode(&mut b).unwrap();
            assert_eq!(Notice::decode(&b[..len]), Ok(n.clone()));
            assert_eq!(Notice::decode(&raw(7, kind, 0, utc, b"")), Ok(n.clone()));
            for end in 0..len {
                assert_eq!(Notice::decode(&b[..end]), Err(BAD_MESSAGE));
            }
            assert_eq!(Notice::decode(&b[..=len]), Err(BAD_MESSAGE));
            titles.push(n.summary().unwrap());
        }
        // The client acknowledges exactly this row with kind zero.
        let ack = Notice {
            id: 7,
            ..Default::default()
        };
        let len = ack.encode(&mut b).unwrap();
        assert_eq!(Notice::decode(&b[..len]), Ok(ack));
    }
    assert_eq!(FILE_REPAIRED, 18);
    assert_eq!(FILE_DAMAGED, 19);
    assert_eq!(titles[0], "File repaired");
    assert_eq!(titles[2], "File damaged");
}

#[test]
fn health_notices_name_and_count_no_files() {
    let mut b = [0; 256];
    for kind in [FILE_REPAIRED, FILE_DAMAGED] {
        for (id, number, detail) in [
            (0, 0, &b""[..]),
            (7, 1, b""),
            (7, u64::MAX, b""),
            (7, 0, b"/home/test/a"),
            (7, 0, b" "),
        ] {
            assert_eq!(
                Notice::decode(&raw(id, kind, number, 1, detail)),
                Err(BAD_MESSAGE),
                "kind {kind} id {id} number {number}"
            );
            let n = Notice {
                id,
                kind,
                number,
                utc: 1,
                detail: String::from_utf8(detail.to_vec()).unwrap(),
            };
            assert_eq!(n.encode(&mut b), Err(BAD_MESSAGE));
        }
    }
    // Older kinds keep their detail and number.
    let n = Notice {
        id: 3,
        kind: 13,
        number: 2,
        utc: 1,
        detail: "/home/test/a".into(),
    };
    let len = n.encode(&mut b).unwrap();
    assert_eq!(Notice::decode(&b[..len]), Ok(n));
}

#[test]
fn unknown_and_admin_only_kinds_do_not_cross_the_wire() {
    let mut b = [0; 256];
    // Admin events and unassigned kinds have no owner presentation.
    for kind in [1, 2, 10, 14, 16, 17, 20, 21, 22, 23, u8::MAX] {
        assert_eq!(Notice::decode(&raw(7, kind, 0, 1, b"")), Err(BAD_MESSAGE));
        let n = Notice {
            id: 7,
            kind,
            utc: 1,
            ..Default::default()
        };
        assert_eq!(n.encode(&mut b), Err(BAD_MESSAGE), "kind {kind}");
    }
    // Empty replies carry nothing but an optional acknowledged ID.
    assert_eq!(Notice::decode(&raw(0, 0, 0, 1, b"")), Err(BAD_MESSAGE));
    assert_eq!(Notice::decode(&raw(0, 0, 0, 0, b"x")), Err(BAD_MESSAGE));
    assert_eq!(Notice::decode(&raw(7, 3, 0, 0, b"a\nb")), Err(BAD_MESSAGE));
    // Over-long and non-UTF-8 details are malformed.
    let mut long = raw(7, 3, 0, 0, &[b'a'; 161]);
    assert_eq!(Notice::decode(&long), Err(BAD_MESSAGE));
    long.truncate(long.len() - 161 + 160);
    long[HEADER_LEN + 25] = 160;
    assert!(Notice::decode(&long).is_ok());
    assert_eq!(Notice::decode(&raw(7, 3, 0, 0, &[0xff])), Err(BAD_MESSAGE));
    let n = Notice {
        id: 7,
        kind: 3,
        detail: "a".repeat(161),
        ..Default::default()
    };
    assert_eq!(n.encode(&mut b), Err(BAD_MESSAGE));
}
