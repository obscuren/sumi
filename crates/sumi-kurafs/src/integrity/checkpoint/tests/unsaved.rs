//! A restart cannot improve health (design Q3). Each ordinary commit
//! names the identities whose evidence awaits a checkpoint at (0, 38, 1),
//! an open counts them as lost, and a checkpoint removes the filter in
//! the same commit that saves the last row.
use super::*;

/// A second file with no evidence, committed after the finding.
fn commit_other(p: &mut P, v: VolId) -> ObjId {
    let name = alloc::format!("other{}", p.last_commit());
    let g = p
        .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, OWNER, NOW)
        .unwrap();
    p.write(v, g, 0, &[9; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    g
}

#[test]
fn a_finding_committed_before_its_checkpoint_stays_incomplete_after_a_restart() {
    let (mut p, v, f, _) = pending();
    assert!(p.history.records.integrity_unsaved.is_none());
    let g = commit_other(&mut p, v);
    assert!(p.history.records.integrity_unsaved.is_some());
    assert!(p.history.records.integrity.is_empty());
    // Stop before any checkpoint. The finding is gone, but its file
    // never reads better than before; a file without one starts afresh.
    let mut p = reopen(p);
    let mut buf = [0; BLOCK];
    p.read(v, f.object, 0, &mut buf).unwrap();
    let row = p.integrity(v, f.object).unwrap();
    assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
    p.read(v, g, 0, &mut buf).unwrap();
    assert_eq!(p.integrity(v, g).unwrap().state(), State::Verified);
    assert!(p.integrity_incomplete());
    // One checkpoint turns it into a loss and removes the filter.
    assert!(p.integrity_pending());
    assert_eq!(drain(&mut p), 1);
    assert!(p.history.records.integrity_unsaved.is_none());
    assert!(p.history.records.integrity_loss.is_some());
    let mut p = reopen(p);
    p.read(v, f.object, 0, &mut buf).unwrap();
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Unknown);
}

#[test]
fn the_checkpoint_saves_the_row_and_removes_the_filter_in_one_commit() {
    let (mut p, v, f, ptr) = pending();
    commit_other(&mut p, v);
    let named = p.history.records.integrity_unsaved.clone();
    // A later commit with nothing new leaves the filter as it was.
    commit_other(&mut p, v);
    assert_eq!(p.history.records.integrity_unsaved, named);
    assert_eq!(drain(&mut p), 1);
    assert!(p.history.records.integrity_unsaved.is_none());
    assert!(p.history.records.integrity_loss.is_none());
    let mut p = reopen(p);
    let row = p.integrity(v, f.object).unwrap();
    assert_eq!(row.state(), State::Damaged);
    assert!(!p.integrity_incomplete());
    // A finding settled while another waits keeps only the other named.
    let other = p
        .create(v, ROOT_OBJ, b"third", ObjKind::File, OWNER, NOW)
        .unwrap();
    p.write(v, other, 0, &[3; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    let id = p.integrity(v, other).unwrap().file();
    let optr = p.file_reference(v, other, 0).unwrap().unwrap().0;
    p.store.integrity.note_fault(v, id, optr, 1, false);
    p.store.integrity.note_fault(v, f, ptr, 1, false);
    commit_other(&mut p, v);
    let both = p.history.records.integrity_unsaved.clone().unwrap();
    assert_eq!(p.checkpoint_integrity(NOW), Ok(true));
    let one = p.history.records.integrity_unsaved.clone().unwrap();
    assert!(one.0.within(&both.0) && one != both);
    assert_eq!(drain(&mut p), 1);
    assert!(p.history.records.integrity_unsaved.is_none());
}

#[test]
fn a_finding_the_table_lost_is_named_by_the_next_commit() {
    let (mut p, v, f, ptr) = pool("home", VolumeKind::File);
    p.store.integrity.exhaust();
    p.store.integrity.note_fault(v, f, ptr, 0, true);
    assert!(p.integrity_incomplete());
    commit_other(&mut p, v);
    assert!(p.history.records.integrity_unsaved.is_some());
    let mut p = reopen(p);
    p.read(v, f.object, 0, &mut [0; BLOCK]).unwrap();
    let row = p.integrity(v, f.object).unwrap();
    assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
}

#[test]
fn service_storage_and_positive_evidence_are_never_named() {
    let (mut p, v, f, ptr) = pool("service/a", VolumeKind::Service);
    p.store.integrity.note_fault(v, f, ptr, 0, true);
    let (mut q, w, g, _) = pool("home", VolumeKind::File);
    q.read(w, g.object, 0, &mut [0; BLOCK]).unwrap();
    // A finding resolved before any commit leaves nothing unsaved.
    let (mut r, x, h, rptr) = pending();
    r.store.integrity.verified(x, h, rptr, 0, true, NOW);
    assert!(r.integrity_pending());
    for (p, v) in [(&mut p, v), (&mut q, w), (&mut r, x)] {
        commit_other(p, v);
        assert!(p.history.records.integrity_unsaved.is_none());
    }
}

#[test]
fn a_loss_named_unsaved_is_republished_before_an_older_scrub_retires_it() {
    let (mut p, v, f) = super::loss::overflowed();
    drain(&mut p);
    let first = p.history.records.integrity_loss.clone().unwrap();
    let scrub = p.start_scrub([7; 16], NOW).unwrap();
    let at = p.last_commit();
    super::loss::clean_scrub(&mut p, at, scrub);
    // A new finding of the same identity after that cut, committed but
    // never checkpointed. Its bit is already in the loss filter.
    let ptr = p.file_reference(v, f.object, 0).unwrap().unwrap().0;
    p.store.integrity.note_fault(v, f, ptr, 1, false);
    commit_other(&mut p, v);
    assert!(p.history.records.integrity_unsaved.is_some());
    let mut p = reopen(p);
    drain(&mut p);
    // Republished at a later commit, so the older clean pass is too old.
    let second = p.history.records.integrity_loss.clone().unwrap();
    assert!(second.commit > first.commit);
    assert!(p.history.records.integrity_unsaved.is_none());
    assert!(p.integrity_incomplete());
}

#[test]
fn positive_evidence_is_never_queued_or_lost_past_the_pending_bound() {
    let (mut p, v, _, _) = pool("home", VolumeKind::File);
    let mut files = alloc::vec::Vec::new();
    for i in 0..600u32 {
        let name = alloc::format!("n{i}");
        let g = p
            .create(v, ROOT_OBJ, name.as_bytes(), ObjKind::File, OWNER, NOW)
            .unwrap();
        p.write(v, g, 0, &[1; BLOCK], NOW).unwrap();
        files.push(g);
        if i % 16 == 15 {
            p.commit(NOW).unwrap();
        }
    }
    p.commit(NOW).unwrap();
    // Read every file, then rewrite it: a new generation of a row that
    // holds only positive evidence, over the pending bound.
    for batch in files.chunks(64) {
        for &g in batch {
            p.read(v, g, 0, &mut [0; BLOCK]).unwrap();
        }
        for (j, &g) in batch.iter().enumerate() {
            p.write(v, g, 0, &[2; BLOCK], NOW).unwrap();
            if j % 8 == 7 {
                p.commit(NOW).unwrap();
            }
        }
        p.commit(NOW).unwrap();
        for &g in batch {
            p.read(v, g, 0, &mut [0; BLOCK]).unwrap();
        }
    }
    assert!(!p.integrity_incomplete());
    assert!(!p.integrity_pending());
    assert_eq!(p.store.integrity.pending().count(), 0);
    assert!(p.history.records.integrity_unsaved.is_none());
    assert!(p.history.records.integrity_loss.is_none());
    let mut p = reopen(p);
    assert!(!p.integrity_incomplete());
    for &g in &files {
        p.read(v, g, 0, &mut [0; BLOCK]).unwrap();
        assert_eq!(p.integrity(v, g).unwrap().state(), State::Verified);
    }
}
