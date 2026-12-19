//! Item 38 rows, the (0, 38, 0) loss filter and the (0, 38, 1) unsaved
//! filter decode strictly, never panic on corrupt bytes, and only the
//! durable projection is admitted.
use super::*;
use crate::{
    BLOCK, FileRange, ObjId, VolId,
    format::{BlockPtr, CSUM_BLAKE3, KIND_DATA},
    integrity::{Repair, State, Verified},
};
use alloc::vec;

const PAGE: u64 = BLOCK as u64;
const NOW: u64 = 1_800_000_000_000_000_000;
const FILE: FileRange = FileRange {
    volume: [1; 16],
    object: ObjId(21),
    owner: 42,
    data_generation: 3,
    length: 3 * PAGE,
    offset: 0,
    snapshot: None,
};
const KEY: Key = Key {
    obj: 7,
    ty: TY_INTEGRITY,
    off: 21,
};
const PTR: BlockPtr = BlockPtr {
    addr: 128,
    blocks: 1,
    birth: 32,
    kind: KIND_DATA,
    level: 0,
    csum_alg: CSUM_BLAKE3,
    checksum: [5; 32],
};

fn at(offset: u64) -> FileRange {
    FileRange { offset, ..FILE }
}

/// A live row with coverage, a completion time and a repaired copy,
/// and its stored projection.
fn rows() -> (IntegrityRecord, IntegrityRecord) {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.read(FILE, 3 * PAGE, NOW).unwrap();
    row.fault(at(PAGE), PTR, 0, false).unwrap();
    row.fault(at(2 * PAGE), PTR, 1, false).unwrap();
    row.repaired(at(2 * PAGE), PTR, 1, NOW + 1).unwrap();
    row.fault(at(2 * PAGE), PTR, 0, false).unwrap();
    let stored = row.durable().unwrap();
    (row, stored)
}

struct Rng(u64);

impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % n
    }
}

#[test]
fn only_unresolved_evidence_is_stored() {
    let (row, stored) = rows();
    assert!(!row.is_durable());
    assert!(stored.is_durable());
    assert_eq!(stored.verified_bytes(), 0);
    assert_eq!(stored.verified(), Verified::Absent);
    assert_eq!(stored.details().count(), 2);
    assert!(stored.wire_consistent());
    let mut later = stored.clone();
    later.revision += 7;
    assert!(stored.same_evidence(&later));
    let b = stored.encode().unwrap();
    // No spans, two units, a zero time, no flags.
    assert_eq!(&b[..4], &[1, 0, 0, 2]);
    assert_eq!(&b[56..64], &[0; 8]);
    assert_eq!(IntegrityRecord::decode(KEY, &b), Ok(stored.clone()));
    let mut records = Records::default();
    // The live row with coverage is valid but is not a stored row.
    let live = row.encode().unwrap();
    assert_eq!(records.add_integrity(KEY, &live, 100), Err(BAD));
    // A pointer born after the root that names it.
    assert_eq!(records.add_integrity(KEY, &b, 31), Err(BAD));
    records.add_integrity(KEY, &b, 32).unwrap();
    assert_eq!(records.add_integrity(KEY, &b, 32), Err(BAD));
    // A resolved row has nothing to store.
    let mut clean = IntegrityRecord::new(FILE).unwrap();
    clean.read(FILE, 3 * PAGE, NOW).unwrap();
    assert_eq!(clean.durable(), None);
    // An incomplete marker alone is stored, with no details.
    clean.lose_coverage().unwrap();
    let marker = clean.durable().unwrap();
    assert_eq!(marker.details().count(), 0);
    assert_eq!(marker.state(), State::Unknown);
    // A completion under an invalid clock (flag 16) is never stored.
    let mut undated = IntegrityRecord::new(FILE).unwrap();
    undated.read(FILE, 3 * PAGE, 0).unwrap();
    undated.fault(at(0), PTR, 1, false).unwrap();
    assert_eq!(undated.verified(), Verified::ClockInvalid);
    let full = undated.encode().unwrap();
    assert_eq!(full[1] & 16, 16);
    assert_eq!(
        records.add_integrity(
            Key {
                off: 21,
                obj: 8,
                ..KEY
            },
            &full,
            99
        ),
        Err(BAD)
    );
    assert_eq!(undated.durable().unwrap().encode().unwrap()[1], 0);
}

#[test]
fn the_row_count_is_capped() {
    let (_, stored) = rows();
    let mut records = Records::default();
    for i in 0..=LIMIT as u64 {
        let k = Key {
            off: 100 + i,
            ..KEY
        };
        let mut b = stored.encode().unwrap();
        b[24..32].copy_from_slice(&k.off.to_le_bytes());
        let r = records.add_integrity(k, &b, 32);
        assert_eq!(r, if i == LIMIT as u64 { Err(BAD) } else { Ok(()) });
    }
}

#[test]
fn the_loss_filter_is_canonical() {
    let keys = [(VolId(1), [2; 16], ObjId(3)), (VolId(4), [5; 16], ObjId(6))];
    let loss = Loss {
        commit: 9,
        marks: Marks::of(&keys),
    };
    let b = loss.encode();
    assert_eq!(b.len(), 528);
    assert_eq!(&b[..16], &[1, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(b[16..].iter().map(|x| x.count_ones()).sum::<u32>(), 2);
    assert_eq!(Loss::decode(&b, 9), Ok(loss.clone()));
    assert_eq!(Loss::decode(&b, 8), Err(BAD));
    for n in 0..b.len() {
        assert_eq!(Loss::decode(&b[..n], 9), Err(BAD));
    }
    let mut long = b.clone();
    long.push(0);
    assert_eq!(Loss::decode(&long, 9), Err(BAD));
    for (i, v) in [(0, 0), (0, 2), (1, 1), (7, 128), (8, 0)] {
        let mut bad = b.clone();
        bad[i] = v;
        assert_eq!(Loss::decode(&bad, 9), Err(BAD), "byte {i}");
    }
    let mut empty = b.clone();
    empty[16..].fill(0);
    assert_eq!(Loss::decode(&empty, 9), Err(BAD));
    let mut records = Records::default();
    assert_eq!(records.add_integrity(LOST, &[1], 9), Err(BAD));
    records.add_integrity(LOST, &b, 9).unwrap();
    assert_eq!(records.add_integrity(LOST, &b, 9), Err(BAD));
    assert_eq!(records.integrity_loss, Some(loss));
    // Only (0, 38, 0) is the marker.
    let mut records = Records::default();
    let alias = Key { off: 1, ..LOST };
    assert_eq!(records.add_integrity(alias, &b, 9), Err(BAD));
}

#[test]
fn the_unsaved_filter_is_canonical() {
    let keys = [
        (VolId(1), [1; 16], ObjId(2)),
        (VolId(9), [3; 16], ObjId(77)),
    ];
    let unsaved = Unsaved(Marks::of(&keys));
    let b = unsaved.encode();
    assert_eq!(b.len(), 520);
    assert_eq!(&b[..8], &[1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(b[8..].iter().map(|x| x.count_ones()).sum::<u32>(), 2);
    assert_eq!(Unsaved::decode(&b), Ok(unsaved.clone()));
    for n in 0..b.len() {
        assert_eq!(Unsaved::decode(&b[..n]), Err(BAD));
    }
    let mut long = b.clone();
    long.push(0);
    assert_eq!(Unsaved::decode(&long), Err(BAD));
    for (i, v) in [(0, 0), (0, 2), (1, 1), (7, 128)] {
        let mut bad = b.clone();
        bad[i] = v;
        assert_eq!(Unsaved::decode(&bad), Err(BAD), "byte {i}");
    }
    let mut empty = b.clone();
    empty[8..].fill(0);
    assert_eq!(Unsaved::decode(&empty), Err(BAD));
    let mut records = Records::default();
    records.add_integrity(UNSAVED, &b, 1).unwrap();
    assert_eq!(records.add_integrity(UNSAVED, &b, 1), Err(BAD));
    assert_eq!(records.integrity_unsaved, Some(unsaved));
    // Neither marker decodes as the other.
    let loss = Loss {
        commit: 1,
        marks: Marks::of(&keys),
    };
    assert_eq!(
        Records::default().add_integrity(UNSAVED, &loss.encode(), 1),
        Err(BAD)
    );
    assert_eq!(Records::default().add_integrity(LOST, &b, 1), Err(BAD));
}

#[test]
fn corrupt_items_never_panic_and_never_decode_noncanonically() {
    let (_, stored) = rows();
    let row = stored.encode().unwrap();
    let marker = Loss {
        commit: 5,
        marks: Marks::of(&[(VolId(1), [1; 16], ObjId(2))]),
    }
    .encode();
    let unsaved = Unsaved(Marks::of(&[(VolId(1), [1; 16], ObjId(2))])).encode();
    let mut rng = Rng(0x5eed);
    let mut admitted = 0;
    for round in 0..8000 {
        let (key, mut b) = match round % 4 {
            0 => (KEY, row.clone()),
            1 => (LOST, marker.clone()),
            2 => (UNSAVED, unsaved.clone()),
            _ => {
                let mut b = vec![0; rng.next(1100) as usize];
                b.iter_mut().for_each(|x| *x = rng.next(256) as u8);
                ([KEY, LOST, UNSAVED][rng.next(3) as usize], b)
            }
        };
        for _ in 0..=rng.next(4) {
            if b.is_empty() {
                break;
            }
            let i = rng.next(b.len() as u64) as usize;
            match rng.next(4) {
                0 => b[i] ^= 1 << rng.next(8),
                1 => b[i] = rng.next(256) as u8,
                2 => b.truncate(i),
                _ => b.insert(i, rng.next(256) as u8),
            }
        }
        let mut records = Records::default();
        if records.add_integrity(key, &b, u64::MAX).is_ok() {
            admitted += 1;
            // Whatever decodes re-encodes to exactly the same bytes.
            let again = match key {
                LOST => records.integrity_loss.unwrap().encode(),
                UNSAVED => records.integrity_unsaved.unwrap().encode(),
                _ => records.integrity[&(KEY.obj, KEY.off)].encode().unwrap(),
            };
            assert_eq!(again, b, "round {round}");
        }
    }
    // Mutations of the filter's bits and of a mask stay admissible.
    assert!(admitted > 0);
}

#[test]
fn every_reachable_row_projects_to_a_storable_row() {
    let file = FileRange {
        length: 5 * PAGE + 9,
        ..FILE
    };
    let k = Key {
        obj: 7,
        ty: TY_INTEGRITY,
        off: file.object.0,
    };
    for seed in 1..=200u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let mut row = IntegrityRecord::new(file).unwrap();
        for _ in 0..40 {
            let unit = rng.next(6);
            let at = FileRange {
                offset: unit * PAGE,
                ..file
            };
            let ptr = BlockPtr {
                addr: 128 + unit + 16 * rng.next(2),
                ..PTR
            };
            let replica = rng.next(2) as u8;
            let _ = match rng.next(7) {
                0 => row.read(at, 1 + rng.next(PAGE), NOW + seed),
                1 | 2 => row.fault(at, ptr, replica, rng.next(2) == 0),
                3 => row.repaired(at, ptr, replica, NOW),
                4 => row.confirmed(at, ptr, replica, 0),
                5 => row.failed(at, ptr, replica),
                _ if rng.next(6) == 0 => row.lose_coverage(),
                _ => row.mark_known_good(file, NOW),
            };
            let Some(stored) = row.durable() else {
                assert!(!row.unresolved(), "seed {seed}");
                continue;
            };
            assert!(
                stored.is_durable() && stored.wire_consistent(),
                "seed {seed}"
            );
            // Damage and the repair outcome survive; coverage does not.
            assert_eq!(
                stored.state() == State::Damaged,
                row.state() == State::Damaged,
                "seed {seed}"
            );
            if matches!(row.repair(), Repair::Pending | Repair::Failed) {
                assert_eq!(stored.repair(), row.repair(), "seed {seed}");
            }
            assert_eq!(stored.verified_bytes(), 0);
            let b = stored.encode().unwrap();
            assert_eq!(IntegrityRecord::decode(k, &b), Ok(stored), "seed {seed}");
        }
    }
}
