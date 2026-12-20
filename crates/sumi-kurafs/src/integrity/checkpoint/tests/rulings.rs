//! Rulings of 2026-12-18: saved findings follow their commit, so a rewind
//! drops them; a finding clears only with matching evidence, so a new
//! generation or owner keeps an incomplete marker, never the old findings
//! and never a clean slate; findings leave with their object.
use super::*;

#[test]
fn a_rewind_drops_findings_saved_after_its_root() {
    let (mut p, v, f, _) = pending();
    let before = p.last_commit();
    assert_eq!(p.checkpoint_integrity(NOW), Ok(true));
    let saved = p.last_commit();
    let disk = p.into_disk();
    // The commit that saved it shows it, even read-only and stopped.
    let image = SimDisk::from_image(disk.image().to_vec());
    let mut at = Pool::open_at(image, saved, Mode::ReadOnly).unwrap();
    assert_eq!(at.integrity(v, f.object).unwrap().state(), State::Damaged);
    let mut older = Pool::open_at(
        SimDisk::from_image(disk.image().to_vec()),
        before,
        Mode::ReadOnly,
    )
    .unwrap();
    assert_eq!(
        older.integrity(v, f.object).unwrap().state(),
        State::Unknown
    );
    // A rewind below it drops it for good.
    let mut p = Pool::open_at(disk, before, Mode::ReadWrite).unwrap();
    assert!(p.history.records.integrity.is_empty());
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Unknown);
    assert!(!p.integrity_pending());
    p.write(v, f.object, 0, &[1; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    let p = reopen(p);
    assert!(p.history.records.integrity.is_empty());
    assert!(!p.integrity_pending());
}

#[test]
fn a_rewrite_keeps_a_marker_and_reads_find_a_persistent_fault_again() {
    let (mut p, v, f, _) = pool("home", VolumeKind::File);
    p.write(v, f.object, PAGE, &[0x77; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    let tail = p.file_reference(v, f.object, PAGE).unwrap().unwrap().0;
    let copies = p.store.chunks().locate(tail.addr, 1).unwrap();
    for copy in copies.into_iter().flatten() {
        p.disk_mut().corrupt(copy * PAGE, &[1]);
    }
    let mut buf = [0; BLOCK];
    assert!(p.read(v, f.object, PAGE, &mut buf).is_err());
    let first = p.integrity(v, f.object).unwrap();
    assert_eq!(first.state(), State::Damaged);
    // The repair worker would find no source (tests/repair_worker/durable.rs).
    p.store.repairs = Default::default();
    drain(&mut p);
    assert_eq!(p.history.records.integrity.len(), 1);
    // The saved row carries the finding: no pool-level mark yet.
    assert_eq!(p.history.records.integrity_fault, None);

    // Rewrite only the first page. The new generation still maps the
    // bad unit: the stored finding becomes a marker, not a clean slate.
    p.write(v, f.object, 0, &[0x78; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    // Reading the new generation supersedes the finding in the table at once.
    p.read(v, f.object, 0, &mut buf).unwrap();
    assert!(p.fault_recorded());
    assert!(p.integrity_pending());
    assert_eq!(drain(&mut p), 1);
    let stored = p.history.records.integrity[&(v.0, f.object.0)].clone();
    assert_ne!(stored.file().data_generation, first.file().data_generation);
    assert!(stored.incomplete());
    assert_eq!(stored.details().count(), 0);
    // The marker names no finding, so the same publication records the
    // known fault the old generation's blocks may still hold (K-I2).
    assert!(p.history.records.integrity_fault.is_some());
    // The damage is real, so the check is not clean.
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert!(p.fault_recorded());
    let fresh = p.integrity(v, f.object).unwrap();
    assert_eq!(fresh.file(), stored.file());
    assert_eq!(fresh.state(), State::Unknown);
    // A clean partial read cannot clear the marker.
    p.read(v, f.object, 0, &mut buf).unwrap();
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Unknown);
    // The fault is still on disk: the next read finds it again.
    assert!(p.read(v, f.object, PAGE, &mut buf).is_err());
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Damaged);
    p.store.repairs = Default::default();
    assert_eq!(drain(&mut p), 1);
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    let again = p.integrity(v, f.object).unwrap();
    assert_eq!(again.state(), State::Damaged);
    assert!(again.incomplete());
    assert_eq!(again.file(), fresh.file());
    assert_eq!(again.details().next().unwrap().offset, PAGE);
}

#[test]
fn a_rewrite_committed_after_the_checkpoint_becomes_a_marker_at_review() {
    let (mut p, v, f, _) = pending();
    drain(&mut p);
    p.write(v, f.object, 0, &[0x79; BLOCK], NOW).unwrap();
    p.commit(NOW).unwrap();
    // Stop before the next checkpoint: the open must not start clean.
    let mut p = reopen(p);
    let now = p.integrity(v, f.object).unwrap();
    assert_ne!(now.file(), f);
    assert_eq!(now.state(), State::Unknown);
    p.read(v, f.object, 0, &mut [0; BLOCK]).unwrap();
    assert_eq!(p.integrity(v, f.object).unwrap().state(), State::Unknown);
    assert_eq!(drain(&mut p), 1);
    let stored = &p.history.records.integrity[&(v.0, f.object.0)];
    assert_eq!(stored.file(), now.file());
    assert!(stored.incomplete());
    assert_eq!(stored.details().count(), 0);
    // A whole verification of the new generation clears it: here every
    // copy of the file's only unit verifies after a repair.
    let ptr = p.file_reference(v, f.object, 0).unwrap().unwrap().0;
    p.store.integrity.note_fault(v, now.file(), ptr, 0, false);
    p.store.integrity.verified(v, now.file(), ptr, 0, true, NOW);
    assert_eq!(
        p.integrity(v, f.object).unwrap().state(),
        State::RepairedAndVerified
    );
    assert_eq!(drain(&mut p), 1);
    assert!(p.history.records.integrity.is_empty());
}

#[test]
fn a_new_owner_gets_a_marker_never_the_old_findings() {
    let (mut p, v, f, _) = pending();
    drain(&mut p);
    assert_eq!(p.history.records.integrity_fault, None);
    p.set_owner(v, f.object, 502, 502, NOW).unwrap();
    p.commit(NOW).unwrap();
    assert!(p.integrity_pending());
    assert_eq!(drain(&mut p), 1);
    // The review replaced the saved finding with a marker, unseen by any
    // read: the same publication records the known fault.
    assert_eq!(p.history.records.integrity_fault, Some(p.last_commit()));
    let stored = &p.history.records.integrity[&(v.0, f.object.0)];
    assert_eq!(stored.file().owner, 502);
    assert_eq!(stored.details().count(), 0);
    assert!(stored.incomplete());
    let mut p = reopen(p);
    let row = p.integrity(v, f.object).unwrap();
    assert_eq!((row.state(), row.details().count()), (State::Unknown, 0));
    // The same numeric owner back again cannot replay the findings.
    p.set_owner(v, f.object, f.owner, f.owner, NOW).unwrap();
    p.commit(NOW).unwrap();
    drain(&mut p);
    let mut p = reopen(p);
    let row = p.integrity(v, f.object).unwrap();
    assert_eq!(row.file(), f);
    assert_eq!((row.state(), row.details().count()), (State::Unknown, 0));
}

#[test]
fn findings_leave_with_an_unlinked_object_in_its_own_commit() {
    for restart in [false, true] {
        let (mut p, v, _, _) = pending();
        drain(&mut p);
        assert_eq!(p.history.records.integrity.len(), 1);
        p.unlink(v, ROOT_OBJ, b"a", NOW).unwrap();
        assert_eq!(p.checkpoint_integrity(NOW), Err(Error::Busy));
        let before = p.last_commit();
        p.commit(NOW).unwrap();
        assert_eq!(p.last_commit(), before + 1);
        // The unlink's own commit took the row and left nothing pending,
        // and recorded the fault a retained root may still hold (K-I2).
        assert!(p.history.records.integrity.is_empty());
        assert_eq!(p.history.records.integrity_fault, Some(before + 1));
        assert!(p.history.records.integrity_unsaved.is_none());
        if restart {
            p = reopen(p);
        }
        assert!(!p.integrity_pending());
        let p = reopen(p);
        assert!(p.history.records.integrity.is_empty());
    }
    // An unsaved finding of an unlinked object is never named either.
    let (mut p, v, _, _) = pending();
    p.unlink(v, ROOT_OBJ, b"a", NOW).unwrap();
    p.commit(NOW).unwrap();
    assert!(p.history.records.integrity_unsaved.is_none());
    assert!(!p.integrity_pending());
}

#[test]
fn a_pending_home_keeps_its_rows_until_its_removal() {
    let (mut p, v, f, _) = pool("home/a", VolumeKind::File);
    let root = p.stat(v, ROOT_OBJ).unwrap().uid;
    let ptr = p.file_reference(v, f.object, 0).unwrap().unwrap().0;
    p.store.integrity.note_fault(v, f, ptr, 1, false);
    drain(&mut p);
    p.prepare_home(v, root, NOW).unwrap();
    let mut p = reopen(p);
    assert_eq!(p.history.records.integrity.len(), 1);
    // Its review waits for the account decision.
    assert!(!p.integrity_pending());
    let ticket = p.pending_homes().unwrap().remove(0);
    p.resolve_home(&ticket, true, NOW).unwrap();
    let p = reopen(p);
    assert!(p.history.records.integrity.is_empty());
}

#[test]
fn rows_must_name_a_live_file_volume_and_an_allocated_object() {
    let (mut p, v, f, _) = pending();
    drain(&mut p);
    let records = p.history.records.clone();
    assert_eq!(records.validate_integrity(&p.vols), Ok(()));
    for mutate in 0..4 {
        let mut vols = p.vols.clone();
        let vol = vols.live.get_mut(&v.0).unwrap();
        match mutate {
            0 => vol.uuid = [4; 16],
            1 => vol.kind = VolumeKind::Service,
            2 => vol.next_obj = f.object.0,
            _ => vol.name = alloc::string::String::from("service/x"),
        }
        assert!(records.validate_integrity(&vols).is_err(), "{mutate}");
    }
    let mut vols = p.vols.clone();
    vols.live.remove(&v.0);
    assert!(records.validate_integrity(&vols).is_err());
}
