use super::codec::TY_INTEGRITY;
use super::*;
use crate::{
    BIG, BLOCK, DamageKind, FileRange, ObjId,
    format::{CSUM_BLAKE3, KIND_DATA, Key},
};
const BAD: DamageKind = DamageKind::Decode;
const PAGE: u64 = BLOCK as u64;
const NOW: u64 = 1_800_000_000_000_000_000;
const FILE: FileRange = FileRange {
    volume: [1; 16],
    object: ObjId(21),
    owner: 42,
    data_generation: 0,
    length: 3 * PAGE,
    offset: 0,
    snapshot: None,
};

mod codec;
mod discharge;
mod random;

fn at(offset: u64) -> FileRange {
    FileRange { offset, ..FILE }
}

#[test]
fn overlapping_and_duplicate_reads_do_not_certify_an_unread_gap() {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    assert_eq!(row.state(), State::NeverVerified);
    assert!(row.read(at(PAGE), 2 * PAGE, NOW).unwrap());
    assert_eq!(row.state(), State::PartiallyVerified);
    assert!(!row.read(at(PAGE + 1), PAGE, NOW + 1).unwrap());
    assert_eq!(row.verified_bytes(), 2 * PAGE);
    assert_eq!(row.verified(), Verified::Absent);
    assert!(row.read(at(0), PAGE - 1, NOW + 2).unwrap());
    assert_eq!(row.verified_bytes(), FILE.length - 1);
    assert_eq!(row.state(), State::PartiallyVerified);
    assert!(row.read(at(PAGE - 1), 2, NOW + 3).unwrap());
    assert_eq!(row.state(), State::Verified);
    assert_eq!(row.verified(), Verified::At(NOW + 3));
    assert_eq!(row.revision(), 3);
    assert_eq!(row.replicas(), Replicas::Unknown);
}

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

fn reopen(row: &IntegrityRecord) -> IntegrityRecord {
    let b = row.encode().unwrap();
    assert!(b.len() <= crate::format::VALUE_MAX);
    let restored = IntegrityRecord::decode(KEY, &b).unwrap();
    assert_eq!(restored, *row);
    assert_eq!(restored.encode().unwrap(), b);
    restored
}

#[test]
fn one_replica_repair_never_resolves_its_twin() {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    let x = at(PAGE);
    row.read(FILE, FILE.length, NOW).unwrap();
    row.fault(x, PTR, 0, true).unwrap();
    assert!(!row.fault(x, PTR, 0, true).unwrap());
    assert_eq!(row.replicas(), Replicas::Unavailable);
    assert_eq!(row.verified_bytes(), 2 * PAGE);
    assert!(!row.read(FILE, FILE.length, NOW + 1).unwrap());
    assert_eq!(row.state(), State::Damaged);
    for ptr in [
        BlockPtr {
            birth: PTR.birth + 1,
            ..PTR
        },
        BlockPtr {
            addr: PTR.addr + 1,
            ..PTR
        },
        BlockPtr {
            checksum: [6; 32],
            ..PTR
        },
        BlockPtr { blocks: BIG, ..PTR },
    ] {
        assert!(!row.repaired(x, ptr, 0, NOW).unwrap());
    }
    assert!(!row.repaired(FILE, PTR, 0, NOW).unwrap());
    assert!(!row.repaired(x, PTR, 1, NOW).unwrap());
    row.fault(x, PTR, 1, true).unwrap();
    row.failed(x, PTR, 1).unwrap();
    let mut row = reopen(&row);
    assert_eq!(row.repair(), Repair::Failed);
    assert_eq!(row.details().next().unwrap().issue, Issue::Damaged);
    row.repaired(x, PTR, 0, NOW + 2).unwrap();
    assert_eq!(row.state(), State::Verified);
    assert_eq!(row.replicas(), Replicas::Degraded);
    assert_eq!(row.repair(), Repair::Failed);
    assert_eq!(row.details().next().unwrap().issue, Issue::Degraded);
    assert!(!row.repaired(x, PTR, 0, NOW + 3).unwrap());
    row.repaired(x, PTR, 1, NOW + 4).unwrap();
    assert_eq!(row.verified_bytes(), FILE.length);
    assert_eq!(row.verified(), Verified::At(NOW + 4));
    assert_eq!(row.state(), State::RepairedAndVerified);
    assert_eq!(row.repair(), Repair::Verified);
    assert_eq!(row.details().next().unwrap().issue, Issue::Repaired);
    reopen(&row);
}

#[test]
fn damaged_verification_unit_is_clipped_to_eof_and_no_smaller() {
    let window = PAGE * u64::from(BIG);
    let x = FileRange {
        offset: window,
        length: window + PAGE + 7,
        ..FILE
    };
    let p = BlockPtr { blocks: BIG, ..PTR };
    let mut row = IntegrityRecord::new(x).unwrap();
    assert_eq!(row.file().offset, 0);
    row.fault(x, p, 0, true).unwrap();
    assert_eq!(
        row.details().next(),
        Some(Detail {
            offset: window,
            length: PAGE + 7,
            issue: Issue::Damaged
        })
    );
    assert!(!row.read(x, 1, NOW).unwrap());
    row.repaired(x, p, 0, NOW).unwrap();
    assert_eq!(row.state(), State::PartiallyVerified);
    assert_eq!(row.repair(), Repair::Verified);
    assert_eq!(row.verified_bytes(), PAGE + 7);
    assert_eq!(row.verified(), Verified::Absent);
    row.read(row.file(), window, NOW + 1).unwrap();
    assert_eq!(row.state(), State::RepairedAndVerified);
    assert_eq!(row.verified(), Verified::At(NOW + 1));
    reopen(&row);
}

#[test]
fn loss_of_continuity_preserves_faults_and_only_a_full_proof_restores_health() {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.mark_known_good(FILE, NOW).unwrap();
    assert_eq!(row.replicas(), Replicas::Healthy);
    row.fault(FILE, PTR, 0, false).unwrap();
    assert_eq!(row.state(), State::Verified);
    assert_eq!(row.replicas(), Replicas::Degraded);
    assert_eq!(row.repair(), Repair::Pending);
    let mut row = reopen(&row);
    row.lose_coverage().unwrap();
    assert_eq!(row.state(), State::Unknown);
    assert_eq!(row.replicas(), Replicas::Degraded);
    assert_eq!(row.verified(), Verified::Absent);
    row.fault(at(PAGE), PTR, 1, true).unwrap();
    assert_eq!(row.state(), State::Damaged);
    assert_eq!(row.replicas(), Replicas::Degraded);
    assert_eq!(row.details().count(), 2);
    row.lose_coverage().unwrap();
    assert_eq!(row.state(), State::Damaged);
    let mut row = reopen(&row);
    row.repaired(at(PAGE), PTR, 1, NOW + 1).unwrap();
    assert_eq!(row.state(), State::Unknown);
    assert!(!row.read(FILE, FILE.length, NOW + 2).unwrap());
    row.mark_known_good(FILE, NOW + 3).unwrap();
    assert_eq!(row.state(), State::RepairedAndVerified);
    assert!(!row.incomplete());
    assert_eq!(row.replicas(), Replicas::Healthy);
    assert_eq!(row.details().count(), 1);
    assert_eq!(row.details().next().unwrap().issue, Issue::Repaired);
    reopen(&row);
}

#[test]
fn detail_and_coverage_caps_cannot_turn_loss_into_success() {
    let file = FileRange {
        length: PAGE * (UNITS as u64 + 1),
        ..FILE
    };
    let mut row = IntegrityRecord::new(file).unwrap();
    for i in 0..SPANS as u64 {
        row.read(
            FileRange {
                offset: i * 2,
                ..file
            },
            1,
            NOW,
        )
        .unwrap();
    }
    for i in (0..UNITS as u64).rev() {
        row.fault(
            FileRange {
                offset: i * PAGE,
                ..file
            },
            BlockPtr {
                addr: 128 + i,
                ..PTR
            },
            0,
            false,
        )
        .unwrap();
    }
    assert!(!row.incomplete());
    assert_eq!(row.details().count(), UNITS);
    use crate::format::{Node, POOL_TREE, VALUE_MAX};
    let bytes = row.encode().unwrap();
    assert_eq!(bytes.len(), VALUE_MAX);
    let node = Node::Leaf {
        tree: POOL_TREE,
        birth: 42,
        items: alloc::vec![(KEY, bytes)],
    };
    assert_eq!(Node::decode(&node.encode().unwrap(), POOL_TREE), Ok(node));
    let mut over = reopen(&row);
    over.read(
        FileRange {
            offset: PAGE,
            ..file
        },
        1,
        NOW,
    )
    .unwrap();
    // Too many ranges shed coverage only; just the newest range counts.
    assert!(!over.incomplete());
    assert_eq!(over.state(), State::PartiallyVerified);
    assert_eq!(over.verified_bytes(), 1);
    assert_eq!(over.details().count(), UNITS);
    reopen(&over);

    // Reaching the limit is safe when a new range joins two others.
    row.read(FileRange { offset: 1, ..file }, 1, NOW).unwrap();
    assert_eq!(row.verified_bytes(), SPANS as u64 + 1);
    let last = FileRange {
        offset: UNITS as u64 * PAGE,
        ..file
    };
    row.fault(last, BlockPtr { addr: 999, ..PTR }, 0, true)
        .unwrap();
    assert!(row.incomplete());
    assert_eq!(row.details().count(), UNITS);
    let mut row = reopen(&row);
    for i in 0..UNITS as u64 {
        row.repaired(
            FileRange {
                offset: i * PAGE,
                ..file
            },
            BlockPtr {
                addr: 128 + i,
                ..PTR
            },
            0,
            NOW,
        )
        .unwrap();
    }
    assert_eq!(row.state(), State::Damaged);
    assert_eq!(row.verified_bytes(), 0);
    assert!(row.incomplete());
    assert!(!row.read(file, file.length, NOW).unwrap());
    row.mark_known_good(file, NOW).unwrap();
    assert_eq!(row.replicas(), Replicas::Healthy);
    assert!(!row.incomplete());
    reopen(&row);
}

#[test]
fn contradictory_pointer_or_unmatched_identity_never_overwrites_a_finding() {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.fault(FILE, PTR, 0, true).unwrap();
    let before = row.clone();
    for stale in [
        FileRange {
            snapshot: Some(1),
            ..FILE
        },
        FileRange { owner: 1, ..FILE },
        FileRange {
            volume: [2; 16],
            ..FILE
        },
        FileRange {
            object: ObjId(22),
            ..FILE
        },
        FileRange {
            length: PAGE,
            ..FILE
        },
        FileRange {
            data_generation: 1,
            ..FILE
        },
    ] {
        assert!(!row.matches(stale));
        assert_eq!(row.read(stale, 1, NOW), Err(Error::Invalid));
        assert_eq!(row.repaired(stale, PTR, 0, NOW), Err(Error::Invalid));
        assert_eq!(row.mark_known_good(stale, NOW), Err(Error::Invalid));
        assert_eq!(row, before);
    }
    assert_eq!(row.fault(at(1), PTR, 1, true), Err(Error::Invalid));
    assert_eq!(row.read(at(u64::MAX), 1, NOW), Err(Error::Invalid));
    assert_eq!(row.fault(FILE, PTR, 2, true), Err(Error::Invalid));
    assert_eq!(row, before);
    row.fault(FILE, BlockPtr { addr: 256, ..PTR }, 0, false)
        .unwrap();
    assert_eq!(row.state(), State::Damaged);
    assert!(row.incomplete());
    assert_eq!(row.details().count(), 1);
    assert_eq!(row.units[0].ptr, PTR);
    reopen(&row);
}

#[test]
fn empty_files_clock_validity_and_revision_exhaustion() {
    let empty = FileRange { length: 0, ..FILE };
    let mut row = IntegrityRecord::new(empty).unwrap();
    assert!(!row.read(empty, 0, NOW).unwrap());
    assert_eq!(row.state(), State::NeverVerified);
    row.mark_known_good(empty, NOW).unwrap();
    assert_eq!(row.state(), State::Verified);
    assert_eq!(row.verified(), Verified::At(NOW));
    for ns in [NOW - 1, 0, FIRST - 1, u64::MAX] {
        row.mark_known_good(empty, ns).unwrap();
        assert_eq!(row.verified(), Verified::ClockInvalid);
        reopen(&row);
    }
    // A later valid time dates the next completion again. Losing the
    // evidence is absence, never an invalid clock.
    row.mark_known_good(empty, NOW + 1).unwrap();
    assert_eq!(row.verified(), Verified::At(NOW + 1));
    let mut lost = row.clone();
    lost.lose_coverage().unwrap();
    assert_eq!(lost.verified(), Verified::Absent);
    assert_eq!(lost.state(), State::Unknown);
    reopen(&lost);
    row.revision = u64::MAX;
    let before = reopen(&row);
    assert_eq!(row.lose_coverage(), Err(Error::Invalid));
    assert_eq!(row, before);
}

#[test]
fn clipping_many_reads_around_damage_matches_a_byte_map() {
    // Exercise every partial intersection of a read and one unreadable
    // verification unit, including a split into two separate intervals.
    let points = [
        0,
        1,
        PAGE - 1,
        PAGE,
        PAGE + 1,
        2 * PAGE - 1,
        2 * PAGE,
        2 * PAGE + 1,
        FILE.length,
    ];
    for start in points {
        for end in points.into_iter().filter(|&n| n >= start) {
            let mut row = IntegrityRecord::new(FILE).unwrap();
            row.read(at(start), end - start, NOW).unwrap();
            row.fault(at(PAGE), PTR, 0, true).unwrap();
            let expected = (start..end)
                .filter(|n| !(PAGE..2 * PAGE).contains(n))
                .count() as u64;
            assert_eq!(row.verified_bytes(), expected);
            assert!(!row.read(at(start), end - start, NOW + 1).unwrap());
            let mut row = reopen(&row);
            row.repaired(at(PAGE), PTR, 0, NOW + 2).unwrap();
            assert_eq!(row.verified_bytes(), expected + PAGE);
            reopen(&row);
        }
    }
}

#[test]
fn a_newly_unreadable_unit_can_split_coverage_past_its_bound() {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.read(FILE, 2 * PAGE + 1, NOW).unwrap();
    for i in 1..SPANS as u64 {
        row.read(at(2 * PAGE + 2 * i), 1, NOW).unwrap();
    }
    assert_eq!(row.covered.len(), SPANS);
    row.fault(at(PAGE), PTR, 0, true).unwrap();
    assert!(!row.incomplete());
    assert_eq!(row.state(), State::Damaged);
    assert_eq!(row.verified_bytes(), 0);
    row.repaired(at(PAGE), PTR, 0, NOW + 1).unwrap();
    assert_eq!(row.state(), State::PartiallyVerified);
    assert_eq!(row.verified_bytes(), PAGE);
    assert_eq!(row.verified(), Verified::Absent);
    reopen(&row);
}
