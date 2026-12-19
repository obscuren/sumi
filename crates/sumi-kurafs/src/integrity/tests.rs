use super::*;
use crate::{
    BLOCK, FileRange, ObjId, VolId,
    format::{BlockPtr, CSUM_BLAKE3, KIND_DATA},
};

#[cfg(feature = "stage6-fixtures")]
mod read_only_mount;

const PTR: BlockPtr = BlockPtr {
    addr: 128,
    blocks: 1,
    birth: 2,
    kind: KIND_DATA,
    level: 0,
    csum_alg: CSUM_BLAKE3,
    checksum: [1; 32],
};
const VOL: VolId = VolId(1);
const NOW: u64 = 1_800_000_000_000_000_000;
const PAGE: u64 = BLOCK as u64;

fn file(n: usize) -> FileRange {
    FileRange {
        volume: [2; 16],
        object: ObjId(n as u64 + 2),
        owner: 501,
        data_generation: 3,
        length: PAGE,
        offset: 0,
        snapshot: None,
    }
}

fn state(cache: &Cache, f: FileRange) -> State {
    cache.lookup(VOL, f, false).unwrap().state()
}

fn consistent(cache: &Cache) {
    assert!(cache.rows().all(IntegrityRecord::wire_consistent));
}

#[test]
fn a_full_table_affects_only_the_identities_it_dropped() {
    let mut cache = Cache::default();
    for n in 0..=ROWS {
        cache.read(VOL, file(n), PAGE, NOW);
    }
    assert_eq!(cache.len(), ROWS);
    // The least recently changed positive row made room. Its file is
    // unknown, not never verified and not verified.
    assert_eq!(state(&cache, file(0)), State::Unknown);
    assert!(cache.lookup(VOL, file(0), false).unwrap().incomplete());
    assert_eq!(state(&cache, file(ROWS)), State::Verified);
    // A file nobody read is untouched by the others' loss.
    let never = file(ROWS + 10);
    assert_eq!(state(&cache, never), State::NeverVerified);
    cache.read(VOL, never, PAGE, NOW);
    assert_eq!(state(&cache, never), State::Verified);
    assert_eq!(
        cache.lookup(VOL, never, false).unwrap().verified(),
        Verified::At(NOW)
    );
    // Dropped positive evidence is rebuilt by the next read in full.
    cache.read(VOL, file(0), PAGE, NOW);
    assert_eq!(state(&cache, file(0)), State::Verified);
    assert_eq!(cache.len(), ROWS);
    consistent(&cache);
}

#[test]
fn bounded_cache_preserves_unresolved_failures_and_marks_only_the_lost_file() {
    let mut cache = Cache::default();
    for n in 0..ROWS {
        cache.read(VOL, file(n), PAGE, 0);
    }
    assert_eq!(state(&cache, file(0)), State::Verified);
    // A finding takes the place of the oldest positive row.
    cache.note_fault(VOL, file(ROWS), PTR, 0, true);
    assert_eq!(cache.len(), ROWS);
    assert_eq!(state(&cache, file(ROWS)), State::Damaged);
    assert_eq!(state(&cache, file(0)), State::Unknown);
    for n in 1..ROWS {
        cache.note_fault(VOL, file(n), PTR, 0, true);
    }
    assert_eq!(cache.len(), ROWS);
    assert!(cache.rows().all(|r| r.state() == State::Damaged));
    // No positive row is left. Reads and findings are dropped and mark
    // only their own files; no finding is evicted.
    let lost = file(ROWS + 1);
    cache.note_fault(VOL, lost, PTR, 0, true);
    let unread = file(ROWS + 2);
    cache.read(VOL, unread, PAGE, NOW);
    assert_eq!(cache.len(), ROWS);
    assert!(cache.rows().all(|r| r.state() == State::Damaged));
    let row = cache.lookup(VOL, lost, false).unwrap();
    assert_eq!(row.state(), State::Unknown);
    assert!(row.incomplete());
    assert_eq!(state(&cache, unread), State::Unknown);
    assert_eq!(state(&cache, file(ROWS + 50)), State::NeverVerified);
    consistent(&cache);
}

#[test]
fn a_lost_finding_needs_a_whole_verification_but_dropped_coverage_does_not() {
    let mut cache = Cache::default();
    for n in 0..ROWS {
        cache.note_fault(VOL, file(n), PTR, 0, false);
    }
    let lost = file(ROWS);
    cache.note_fault(VOL, lost, PTR, 1, false);
    // Make room for the lost file by resolving one row.
    cache.verified(VOL, file(0), PTR, 0, true, NOW);
    assert_eq!(state(&cache, file(0)), State::RepairedAndVerified);
    cache.read(VOL, lost, PAGE, NOW);
    let row = cache.lookup(VOL, lost, false).unwrap();
    assert_eq!(row.state(), State::Unknown);
    assert_eq!(row.verified_bytes(), 0);
    // The resolved row it displaced lost only positive evidence: its next
    // read rebuilds a clean row. The lost file's row holds only a marker,
    // so it makes room by moving to the loss filter, same answer.
    assert_eq!(state(&cache, file(0)), State::Unknown);
    cache.read(VOL, file(0), PAGE, NOW);
    assert_eq!(state(&cache, file(0)), State::Verified);
    let row = cache.lookup(VOL, lost, false).unwrap();
    assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
    cache.verified(VOL, file(1), PTR, 0, false, NOW);
    // Only every copy of the lost file's only unit verifying clears it.
    cache.note_fault(VOL, lost, PTR, 1, false);
    assert_eq!(state(&cache, lost), State::Unknown);
    cache.verified(VOL, lost, PTR, 1, true, NOW + 1);
    let row = cache.lookup(VOL, lost, false).unwrap();
    assert_eq!(row.state(), State::RepairedAndVerified);
    assert_eq!(row.verified(), Verified::At(NOW + 1));
    assert!(!row.incomplete());
    consistent(&cache);
}

#[test]
fn volume_number_prevents_uuid_reuse_and_exhaustion_cannot_replay_a_positive_row() {
    let mut cache = Cache::default();
    cache.read(VOL, file(0), PAGE, 0);
    assert_eq!(
        cache.lookup(VolId(2), file(0), false).unwrap().state(),
        State::NeverVerified
    );
    cache.read(VOL, file(1), PAGE, 0);
    cache.exhaust();
    cache.note_fault(VOL, file(0), PTR, 0, true);
    assert_eq!(state(&cache, file(0)), State::Unknown);
    assert_eq!(state(&cache, file(1)), State::Verified);
    assert_eq!(state(&cache, file(2)), State::NeverVerified);
}

#[test]
fn a_new_owner_or_generation_gets_a_marker_not_findings() {
    let mut cache = Cache::default();
    let damaged = file(0);
    cache.note_fault(VOL, damaged, PTR, 0, true);
    let chown = FileRange {
        owner: 7,
        ..damaged
    };
    assert_eq!(state(&cache, chown), State::Unknown);
    cache.read(VOL, chown, PAGE, NOW);
    let row = cache.lookup(VOL, chown, false).unwrap();
    assert_eq!((row.state(), row.details().count()), (State::Unknown, 0));
    assert!(row.incomplete());
    // A clean row gives a new owner nothing to hide.
    let clean = file(1);
    cache.read(VOL, clean, PAGE, NOW);
    let chown = FileRange { owner: 7, ..clean };
    cache.read(VOL, chown, 1, NOW);
    assert_eq!(state(&cache, chown), State::PartiallyVerified);
    // Nor to a new generation. Positive evidence never carries over.
    let next = FileRange {
        data_generation: 4,
        ..chown
    };
    cache.read(VOL, next, PAGE, NOW);
    assert_eq!(state(&cache, next), State::Verified);
    // A rewrite may still map the bad unit: an unresolved finding marks
    // the next generation. A full read of one copy cannot clear it; a
    // whole verification of the new generation does.
    let old = file(2);
    let rewrite = FileRange {
        data_generation: 4,
        ..old
    };
    cache.note_fault(VOL, old, PTR, 0, true);
    assert!(!cache.lookup(VOL, old, false).unwrap().incomplete());
    assert_eq!(state(&cache, rewrite), State::Unknown);
    cache.read(VOL, rewrite, PAGE, NOW);
    let row = cache.lookup(VOL, rewrite, false).unwrap();
    assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
    cache.note_fault(VOL, rewrite, PTR, 1, false);
    cache.verified(VOL, rewrite, PTR, 1, true, NOW);
    assert_eq!(state(&cache, rewrite), State::RepairedAndVerified);
    consistent(&cache);
}

#[test]
fn a_reopen_never_improves_an_identity_its_root_names_unsaved() {
    use super::{Unsaved, cache::Marks};
    let mut cache = Cache::default();
    for n in 0..=ROWS {
        cache.read(VOL, file(n), PAGE, NOW);
    }
    let bad = file(ROWS);
    cache.note_fault(VOL, bad, PTR, 0, true);
    let before = cache.lookup(VOL, bad, false).unwrap().revision();
    // An ordinary commit names the finding that awaits its checkpoint
    // (unsaved.rs); positive evidence is never named.
    let unsaved = cache.unsaved(|_, _| false);
    assert_eq!(unsaved, Marks::of(&[(VOL, bad.volume, bad.object)]));
    let mut records = crate::snapshot::Records::default();
    records.integrity_unsaved = Some(Unsaved(unsaved));
    cache.restore(&records);
    assert_eq!(cache.len(), 0);
    assert_eq!(state(&cache, file(ROWS + 10)), State::Unknown);
    // The finding is gone with the mount, but its file never reads
    // better than it did: it stays incomplete until a whole verification.
    cache.read(VOL, bad, PAGE, NOW);
    let row = cache.lookup(VOL, bad, false).unwrap();
    assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
    // A file with no unsaved evidence starts afresh.
    cache.read(VOL, file(0), PAGE, NOW);
    let after = cache.lookup(VOL, file(0), false).unwrap();
    assert_eq!(after.state(), State::Verified);
    assert!(after.revision() > before);
    // A dirty or uncommitted file never reads as verified from a cache miss.
    assert_eq!(
        Cache::default().lookup(VOL, file(1), true).unwrap().state(),
        State::Unknown
    );
}

fn at(f: FileRange, offset: u64) -> FileRange {
    FileRange { offset, ..f }
}

#[test]
fn scattered_reads_shed_coverage_but_never_fill_the_table_with_unknowns() {
    let mut cache = Cache::default();
    let big = |n| FileRange {
        length: 4 * PAGE,
        ..file(n)
    };
    // One disjoint range past the bound in every row of a full table.
    for n in 0..ROWS {
        for i in 0..=SPANS as u64 {
            cache.read(VOL, at(big(n), 2 * i), 1, NOW);
        }
    }
    assert_eq!(cache.len(), ROWS);
    // Only the newest range is still claimed; nothing is incomplete.
    for row in cache.rows() {
        assert_eq!(row.state(), State::PartiallyVerified);
        assert_eq!(row.verified_bytes(), 1);
        assert!(!row.incomplete());
    }
    // A fresh small file read in full is recorded.
    let small = file(ROWS + 1);
    cache.read(VOL, small, PAGE, NOW);
    assert_eq!(state(&cache, small), State::Verified);
    // An overflowed file is covered again by a later sequential read.
    let last = big(ROWS - 1);
    for i in 0..4 {
        cache.read(VOL, at(last, i * PAGE), PAGE, NOW + 1);
    }
    let row = cache.lookup(VOL, last, false).unwrap();
    assert_eq!(row.state(), State::Verified);
    assert_eq!(row.verified(), Verified::At(NOW + 1));
    consistent(&cache);
}

#[test]
fn shedding_keeps_a_repaired_unit_and_claims_only_bytes_read() {
    let mut cache = Cache::default();
    let f = FileRange {
        length: 4 * PAGE,
        ..file(0)
    };
    cache.note_fault(VOL, f, PTR, 0, true);
    cache.verified(VOL, f, PTR, 0, true, NOW);
    // The repaired unit's range and SPANS - 1 more.
    for i in 1..SPANS as u64 {
        cache.read(VOL, at(f, PAGE + 2 * i - 1), 1, NOW);
    }
    let row = cache.lookup(VOL, f, false).unwrap();
    assert_eq!(row.verified_bytes(), PAGE + SPANS as u64 - 1);
    cache.read(VOL, at(f, 3 * PAGE), 1, NOW);
    let row = cache.lookup(VOL, f, false).unwrap();
    assert_eq!(row.verified_bytes(), PAGE + 1);
    assert_eq!(row.state(), State::PartiallyVerified);
    assert_eq!(row.repair(), Repair::Verified);
    assert_eq!(row.details().next().unwrap().issue, Issue::Repaired);
    assert!(!row.incomplete());
    consistent(&cache);
}

#[test]
fn a_table_of_markers_without_findings_still_admits_new_evidence() {
    // Two pages, so a repair of the first is not a whole verification.
    let chown = |n| FileRange {
        owner: 7,
        length: 2 * PAGE,
        ..file(n)
    };
    for repaired in [false, true] {
        let mut cache = Cache::default();
        // A new owner of a damaged file gets a row with only a marker,
        // and keeps it through a repair of one unit.
        for n in 0..ROWS {
            cache.note_fault(
                VOL,
                FileRange {
                    owner: 501,
                    ..chown(n)
                },
                PTR,
                0,
                true,
            );
            cache.read(VOL, chown(n), PAGE, NOW);
            if repaired {
                cache.note_fault(VOL, chown(n), PTR, 0, false);
                cache.verified(VOL, chown(n), PTR, 0, true, NOW);
            }
        }
        assert!(cache.rows().all(|r| {
            r.incomplete() && r.repair() == [Repair::None, Repair::Verified][repaired as usize]
        }));
        let fresh = file(ROWS);
        cache.read(VOL, fresh, PAGE, NOW);
        assert_eq!(state(&cache, fresh), State::Verified);
        assert_eq!(cache.len(), ROWS);
        // The evicted marker answers the same from the loss filter, also
        // for its next row: incomplete until a whole verification.
        for _ in 0..2 {
            let row = cache.lookup(VOL, chown(0), false).unwrap();
            assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
            cache.read(VOL, chown(0), PAGE, NOW);
        }
        consistent(&cache);
    }
}
