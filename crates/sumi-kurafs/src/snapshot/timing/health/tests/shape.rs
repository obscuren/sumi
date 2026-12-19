//! Every decoder rejects a health entry or notice that is not canonical.
use super::super::super::{Audit, BAD, KEEP, Records, START, TY_EVENT, TY_NOTICE, action, item};
use super::super::{FILE_BYTES, NoticeFile};
use super::T;
use crate::{ObjId, Reason, VolId};

const FILE: NoticeFile = NoticeFile {
    volume: VolId(3),
    uuid: [4; 16],
    object: ObjId(5),
    data_generation: 6,
};

fn entry(code: u8) -> Audit {
    let reason = Reason::decode(code).unwrap();
    Audit {
        seq: 1,
        number: 2,
        owner: if reason.warns() { 42 } else { u32::MAX },
        ..action(reason, T)
    }
}

#[test]
fn ring_entries_have_one_canonical_shape() {
    for code in 16..=22u8 {
        let good = entry(code);
        assert_eq!(good.reason as u8, code);
        let bytes = good.encode();
        assert_eq!(Audit::decode(&bytes), Ok(good));
        for utc in [0, START] {
            let a = Audit { utc, ..good };
            assert_eq!(Audit::decode(&a.encode()), Ok(a));
        }
        let owner = if good.reason.warns() { u32::MAX } else { 7 };
        let bad = [
            Audit { actor: 7, ..good },
            Audit { owner, ..good },
            Audit { volume: 1, ..good },
            Audit { number: 0, ..good },
            Audit {
                target: [1; 16],
                ..good
            },
            Audit { utc: 1, ..good },
            Audit {
                utc: START - 1,
                ..good
            },
            Audit {
                utc: u64::MAX,
                ..good
            },
        ];
        for a in bad {
            assert_eq!(Audit::decode(&a.encode()), Err(BAD), "{a:?}");
        }
        for i in 25..32 {
            let mut b = bytes;
            b[i] = 1;
            assert_eq!(Audit::decode(&b), Err(BAD));
        }
        // The commit bound needs the root: number never exceeds it.
        let key = item(TY_EVENT, good.seq % KEEP, 0);
        assert_eq!(Records::default().load_time(key, &bytes, 1), Err(BAD));
        let mut rows = Records::default();
        rows.load_time(key, &bytes, 2).unwrap();
        assert_eq!(rows.ledger.events.get(&1), Some(&good));
    }
    let mut b = entry(16).encode();
    b[24] = 23;
    assert_eq!(Audit::decode(&b), Err(BAD));
}

#[test]
fn file_notices_hold_exactly_one_owner_identity() {
    let owner = entry(19);
    let key = item(TY_NOTICE, 42, 1);
    let good = [&owner.encode()[..], &FILE.encode()].concat();
    assert_eq!(good.len(), 64 + FILE_BYTES);
    let mut rows = Records::default();
    rows.load_time(key, &good, 2).unwrap();
    assert_eq!(rows.ledger.notices.get(&(42, 1)), Some(&owner));
    assert_eq!(rows.ledger.files.get(&(42, 1)), Some(&FILE));
    assert!(rows.ledger.details.is_empty());
    let zeroed = |range: core::ops::Range<usize>| {
        let mut b = good.clone();
        b[range].fill(0);
        b
    };
    let mut bad = alloc::vec![
        owner.encode().to_vec(),
        good[..good.len() - 1].to_vec(),
        [&good[..], &[0]].concat(),
        [&owner.encode()[..], b"/home/a/private.txt"].concat(),
        zeroed(64..72),
        zeroed(72..88),
        zeroed(88..96),
    ];
    // An administrative reason never reaches an owner.
    for code in [16, 17, 20, 21, 22] {
        bad.push([&entry(code).encode()[..], &FILE.encode()].concat());
    }
    for bytes in &bad {
        let mut rows = Records::default();
        assert_eq!(rows.load_time(key, bytes, 2), Err(BAD), "{bytes:?}");
        assert!(rows.ledger.notices.is_empty());
    }
    // Wrong recipient key, wrong sequence, or a root before its commit.
    let mut rows = Records::default();
    assert_eq!(rows.load_time(item(TY_NOTICE, 41, 1), &good, 2), Err(BAD));
    let mut rows = Records::default();
    assert_eq!(rows.load_time(item(TY_NOTICE, 42, 2), &good, 2), Err(BAD));
    let mut rows = Records::default();
    assert_eq!(rows.load_time(key, &good, 1), Err(BAD));
    // A Stage 5 notice never carries an identity in place of a path.
    let clean = Audit {
        owner: 42,
        ..entry(16)
    };
    let mut clean = clean.encode();
    clean[24] = Reason::CleanFile as u8;
    let mut rows = Records::default();
    let with = [&clean[..], &FILE.encode()].concat();
    assert_eq!(rows.load_time(key, &with, 2), Err(BAD));
}

#[test]
fn identities_round_trip_and_reject_zero_fields() {
    assert_eq!(NoticeFile::decode(&FILE.encode()), Ok(FILE));
    let zero_generation = NoticeFile {
        data_generation: 0,
        ..FILE
    };
    assert_eq!(
        NoticeFile::decode(&zero_generation.encode()),
        Ok(zero_generation)
    );
    for bad in [
        NoticeFile {
            volume: VolId(0),
            ..FILE
        },
        NoticeFile {
            uuid: [0; 16],
            ..FILE
        },
        NoticeFile {
            object: ObjId(0),
            ..FILE
        },
    ] {
        assert_eq!(NoticeFile::decode(&bad.encode()), Err(BAD));
    }
    assert_eq!(NoticeFile::decode(&[]), Err(BAD));
    assert_eq!(NoticeFile::decode(&[1; FILE_BYTES + 1]), Err(BAD));
}
