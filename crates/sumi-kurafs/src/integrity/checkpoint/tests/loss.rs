//! A finding the table or the stored rows cannot hold is never treated
//! as clean: its identity enters the loss filter, which the checkpoint
//! saves at (0, 38, 0) and only a later clean scrub retires.
use super::*;
use crate::{format::history::POLICY_RO, scrub::Phase};

/// Fill the table with findings for objects that do not exist, then
/// lose a finding of the real file.
pub(super) fn overflowed() -> (P, VolId, FileRange) {
    let (mut p, v, f, ptr) = pool("home", VolumeKind::File);
    for n in 1..=crate::integrity::ROWS as u64 {
        let ghost = FileRange {
            object: ObjId(f.object.0 + 1000 + n),
            ..f
        };
        p.store.integrity.note_fault(v, ghost, ptr, 0, true);
    }
    assert!(!p.integrity_incomplete());
    p.store.integrity.note_fault(v, f, ptr, 0, true);
    assert!(p.integrity_incomplete());
    (p, v, f)
}

pub(super) fn clean_scrub(p: &mut P, cut_at: u64, started: crate::scrub::ScrubRecord) {
    let cut = crate::scrub::ScrubCut {
        commit: cut_at,
        digest: [5; 32],
    };
    p.finish_scrub(started, Phase::Clean, Some(cut), 1, 0, NOW)
        .unwrap();
}

#[test]
fn a_lost_finding_stays_lost_across_reopen_until_a_later_clean_scrub() {
    let (mut p, v, f) = overflowed();
    let early = p.start_scrub([7; 16], NOW).unwrap();
    // The marker, naming the unsaved ghost rows too. They leave without
    // a commit of their own, and one more removes the unsaved filter.
    assert_eq!(drain(&mut p), 2);
    let marker = p.history.records.integrity_loss.clone().unwrap();
    assert_eq!(marker.commit, p.last_commit() - 1);
    assert!(p.history.records.integrity_unsaved.is_none());
    assert!(p.history.records.integrity.is_empty());
    let mut p = reopen(p);
    assert!(p.integrity_incomplete());
    // The lost identity starts incomplete; another file does not.
    let mut buf = [0; BLOCK];
    p.read(v, f.object, 0, &mut buf).unwrap();
    let row = p.integrity(v, f.object).unwrap();
    assert_eq!(row.state(), State::Unknown);
    assert!(row.incomplete());
    let g = p
        .create(v, ROOT_OBJ, b"b", ObjKind::File, OWNER, NOW)
        .unwrap();
    p.write(v, g, 0, &[2; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    p.read(v, g, 0, &mut buf).unwrap();
    assert_eq!(p.integrity(v, g).unwrap().state(), State::Verified);

    // A clean pass of a cut before the marker cannot retire it.
    let cut = early.started;
    clean_scrub(&mut p, cut, early);
    assert!(!p.integrity_pending());
    // A clean pass at or after it can.
    let late = p.start_scrub([8; 16], NOW).unwrap();
    let at = p.last_commit();
    clean_scrub(&mut p, at, late);
    assert!(p.integrity_pending());
    assert_eq!(drain(&mut p), 1);
    assert!(!p.integrity_incomplete());
    let mut p = reopen(p);
    assert!(p.history.records.integrity_loss.is_none());
    assert!(!p.integrity_incomplete());
    p.read(v, g, 0, &mut buf).unwrap();
    assert_eq!(p.integrity(v, g).unwrap().state(), State::Verified);
}

#[test]
fn a_loss_after_the_marker_republishes_it_before_any_retirement() {
    let (mut p, v, f) = overflowed();
    drain(&mut p);
    let first = p.history.records.integrity_loss.clone().unwrap();
    let scrub = p.start_scrub([7; 16], NOW).unwrap();
    // The same identity loses another finding: its bit is already set.
    let ptr = p.file_reference(v, f.object, 0).unwrap().unwrap().0;
    for n in 1..=crate::integrity::ROWS as u64 {
        let ghost = FileRange {
            object: ObjId(f.object.0 + 5000 + n),
            ..f
        };
        p.store.integrity.note_fault(v, ghost, ptr, 1, false);
    }
    p.store.integrity.note_fault(v, f, ptr, 1, false);
    let at = p.last_commit();
    clean_scrub(&mut p, at, scrub);
    drain(&mut p);
    // Republished with a later commit, so this clean pass is too old.
    let second = p.history.records.integrity_loss.clone().unwrap();
    assert_eq!(second.marks, first.marks);
    assert!(second.commit > first.commit);
    assert!(p.integrity_incomplete());
}

#[test]
fn a_finding_without_room_among_the_stored_rows_becomes_a_loss() {
    let (mut p, v, f, ptr) = pool("home", VolumeKind::File);
    // Rows saved by earlier mounts for other objects of this volume.
    for i in 0..LIMIT as u64 {
        let name = alloc::format!("f{i}");
        let obj = p
            .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, OWNER, NOW)
            .unwrap();
        let id = p.integrity(v, obj).unwrap().file();
        let mut row = IntegrityRecord::new(id).unwrap();
        row.lose_coverage().unwrap();
        let key = ItemKey {
            obj: v.0,
            ty: TY_INTEGRITY,
            off: obj.0,
        };
        p.pool_tree
            .insert(&mut p.cache, &mut p.store, key, &row.encode().unwrap())
            .unwrap();
        p.history.records.integrity.insert((v.0, obj.0), row);
        p.ro_compat |= POLICY_RO;
        if i % 8 == 7 {
            p.commit(NOW).unwrap();
        }
    }
    p.commit(NOW).unwrap();
    p.store.integrity.note_fault(v, f, ptr, 0, true);
    assert_eq!(p.checkpoint_integrity(NOW), Ok(true));
    assert!(!p.history.records.integrity.contains_key(&(v.0, f.object.0)));
    assert!(p.history.records.integrity_loss.is_some());
    let mut p = reopen(p);
    assert_eq!(p.history.records.integrity.len(), LIMIT);
    assert!(p.integrity_incomplete());
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Unknown);
}

#[test]
fn malformed_items_fail_check_and_admission() {
    for mutate in 0..5 {
        let (mut p, v, f, _) = pending();
        let row = p.integrity(v, f.object).unwrap().durable().unwrap();
        let mut b = row.encode().unwrap();
        let mut key = ItemKey {
            obj: v.0,
            ty: TY_INTEGRITY,
            off: f.object.0,
        };
        match mutate {
            0 => b[8] ^= 1,
            1 => key.off += 1,
            2 => b[0] += 1,
            3 => (key, b) = (LOST, alloc::vec![1]),
            _ => {
                // An object the volume never allocated.
                key.off = 10_000;
                b[24..32].copy_from_slice(&key.off.to_le_bytes());
            }
        }
        p.pool_tree
            .insert(&mut p.cache, &mut p.store, key, &b)
            .unwrap();
        p.ro_compat |= POLICY_RO;
        p.commit(NOW).unwrap();
        assert!(!p.check().unwrap().is_clean(), "{mutate}");
        let disk = p.into_disk();
        let mut stopped = SimDisk::from_image(disk.image().to_vec());
        stopped.start_attempts();
        assert!(Pool::open(&mut stopped, Mode::ReadWrite).is_err());
        assert!(
            stopped
                .take_attempts()
                .iter()
                .all(|op| matches!(op, Attempt::Read(..)))
        );
        assert!(Pool::open(disk, Mode::ReadOnly).is_err());
    }
}

#[test]
fn a_row_the_table_lost_keeps_its_stored_finding_or_a_marker() {
    let (mut p, v, f, ptr) = pending();
    drain(&mut p);
    assert_eq!(
        p.integrity_unresolved(),
        1,
        "a saved live finding counts once"
    );
    // A tracking failure drops the live row of a saved finding.
    p.store.integrity.exhaust();
    p.store.integrity.note_fault(v, f, ptr, 1, false);
    assert!(!p.store.integrity.has_row(&(v, f.volume, f.object)));
    assert_eq!(drain(&mut p), 1);
    // The stored finding stands; only the loss filter was published.
    let stored = p.history.records.integrity[&(v.0, f.object.0)].clone();
    assert_eq!(stored.file(), f);
    assert_eq!(stored.state(), State::Damaged);
    assert!(p.history.records.integrity_loss.is_some());
    // It still keeps the pool degraded (pool state, design Q3).
    assert_eq!(p.integrity_unresolved(), 1);
    // A rewrite of that file keeps a marker for the new generation.
    p.write(v, f.object, 0, &[0x7a; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    assert_eq!(drain(&mut p), 1);
    let stored = &p.history.records.integrity[&(v.0, f.object.0)];
    assert_ne!(stored.file(), f);
    assert!(stored.incomplete());
    assert_eq!(stored.details().count(), 0);
    assert_eq!(p.integrity_unresolved(), 0, "a marker is not a finding");
}

#[test]
fn a_covered_fault_mark_retires_alone_and_keeps_a_later_loss() {
    let (mut p, _, _) = overflowed();
    // A known fault no row carries, recorded before the loss.
    p.store.integrity.set_fault();
    p.commit(NOW).unwrap();
    let mark = p.history.records.integrity_fault.unwrap();
    let early = p.start_scrub([7; 16], NOW).unwrap();
    drain(&mut p);
    let loss = p.history.records.integrity_loss.clone().unwrap();
    // A clean pass of a cut between them covers the mark, not the loss.
    let cut = early.started;
    assert!(mark <= cut && cut < loss.commit);
    clean_scrub(&mut p, cut, early);
    assert!(!p.fault_recorded());
    assert!(p.integrity_pending());
    assert_eq!(drain(&mut p), 1);
    assert_eq!(p.history.records.integrity_fault, None);
    assert_eq!(p.history.records.integrity_loss, Some(loss));
    let p = reopen(p);
    assert!(p.integrity_incomplete());
    assert!(!p.fault_recorded());
}

/// Lost evidence alone is no known fault (review D4): an identity in the loss filter with
/// no finding leaves the mark unset at a commit and through the checkpoint.
#[test]
fn lost_evidence_alone_never_sets_the_fault_mark() {
    let (mut p, v, f, _) = pool("home", VolumeKind::File);
    p.store.integrity.lose((v, f.volume, f.object));
    p.commit(NOW).unwrap();
    drain(&mut p);
    assert!(p.history.records.integrity_loss.is_some());
    assert_eq!(p.history.records.integrity_fault, None);
    let p = reopen(p);
    assert!(p.integrity_incomplete());
    assert!(!p.fault_recorded());
}

/// A fault that does not fit a table of findings is still a known fault, even when every
/// finding the table holds is saved.
#[test]
fn a_fault_the_full_table_cannot_hold_records_the_mark() {
    let (mut p, v, f, ptr) = pool("home", VolumeKind::File);
    for n in 1..=crate::integrity::ROWS as u64 {
        let ghost = FileRange {
            object: ObjId(f.object.0 + 1000 + n),
            ..f
        };
        p.store.integrity.note_fault(v, ghost, ptr, 0, true);
        // Stand in for a checkpoint that saved it (no reopen follows).
        let row = p.store.integrity.peek(v, ghost).durable().unwrap();
        p.history
            .records
            .integrity
            .insert((v.0, ghost.object.0), row);
    }
    assert!(!p.fault_recorded());
    p.store.integrity.note_fault(v, f, ptr, 0, true);
    assert!(p.integrity_incomplete());
    assert!(p.fault_recorded());
    p.commit(NOW).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(p.last_commit()));
}

/// A commit made while the live table holds a finding no saved row holds records the mark,
/// with no refusal and nothing unattributed: a restart cannot improve health.
#[test]
fn a_commit_with_an_unsaved_live_finding_records_the_mark() {
    let (mut p, ..) = pending();
    assert!(p.fault_unwritten());
    p.commit(NOW).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(p.last_commit()));
    assert!(!p.fault_unwritten());
    let p = reopen(p);
    assert!(p.fault_recorded());
}

/// An inode the checkpoint cannot read is kept as a loss, as a finding
/// without room is: never retried forever and never an error that stops
/// the service. Its live finding is a fault no saved row carries, so the
/// known-fault mark is set in the same publication and outlives a restart.
#[test]
fn an_unreadable_identity_becomes_a_loss_not_a_retry() {
    use crate::{DiskError, integrity::checkpoint::IDENTITY_FAULT};
    let (mut p, v, f, _) = pending();
    IDENTITY_FAULT.with(|c| c.set(Some(Error::Disk(DiskError::Io))));
    let before = p.last_commit();
    assert_eq!(p.checkpoint_integrity(NOW), Ok(true));
    assert_eq!(p.last_commit(), before + 1);
    assert!(!p.integrity_pending());
    assert!(p.integrity_incomplete());
    assert!(p.fault_recorded());
    let mut p = reopen(p);
    assert!(p.fault_recorded());
    assert!(p.integrity(v, f.object).unwrap().incomplete());
}
