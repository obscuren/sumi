//! A completed `kura check` with findings (owner ruling 2026-12-19): `note_diagnosed_fault`
//! makes the fault known, so the next commit or publication writes the mark, and only a
//! covering clean scrub retires it, never a verified repair ("Scrub as ZFS does").
use super::*;

#[test]
fn the_mark_is_set_at_the_next_commit() {
    let mut job = quiet();
    let p = &mut job.pool;
    p.note_diagnosed_fault();
    assert!(p.fault_recorded(), "degraded at once");
    assert!(p.fault_unwritten(), "the next commit is due for it");
    assert_eq!(p.history.records.integrity_fault, None);
    let n = p.commit(3 * S).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(n));
    assert!(!p.fault_unwritten());
    assert!(
        reopen(job).fault_recorded(),
        "a restart cannot improve health"
    );
}

#[test]
fn health_and_checkpoint_publications_carry_it() {
    let mut job = quiet();
    let p = &mut job.pool;
    p.note_diagnosed_fault();
    p.record_health(crate::Reason::HealthAlert, None, NOW)
        .unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(p.last_commit()));
    // A checkpoint saving a live finding writes no mark for that finding alone (its row
    // carries it); the diagnosed fault makes the same publication write one.
    for diagnosed in [false, true] {
        let mut job = quiet();
        let p = &mut job.pool;
        let v = p
            .create_volume("home/test", [4; 16], VolumeKind::File, ROOT, S)
            .unwrap();
        let f = p
            .create(v, ROOT_OBJ, b"kept", ObjKind::File, ROOT, S)
            .unwrap();
        p.write(v, f, 0, &CONTENT, S).unwrap();
        p.commit(3 * S).unwrap();
        let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
        let id = p.integrity(v, f).unwrap().file();
        p.store.integrity.note_fault(v, id, ptr, 0, true);
        if diagnosed {
            p.note_diagnosed_fault();
        }
        let last = p.last_commit();
        while p.integrity_pending() {
            p.checkpoint_integrity(NOW).unwrap();
        }
        assert_eq!(p.last_commit(), last + 1, "one checkpoint publication");
        let expected = diagnosed.then_some(last + 1);
        assert_eq!(p.history.records.integrity_fault, expected);
    }
}

#[test]
fn only_a_covering_clean_scrub_retires_it() {
    let mut job = quiet();
    job.pool.note_diagnosed_fault();
    let n = job.pool.commit(3 * S).unwrap();
    // A verified repair after it clears nothing.
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let mut read = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    job.pool.commit(4 * S).unwrap();
    assert_eq!(job.pool.history.records.integrity_fault, Some(n));
    assert!(job.pool.fault_recorded());
    // A clean scrub of a cut at or after the mark does.
    assert_eq!(
        scrub(&mut job.pool, 0x51, &mut ScrubWorker::default()),
        Phase::Clean
    );
    assert!(!job.pool.fault_recorded());
    assert!(!reopen(job).fault_recorded());
}

#[test]
fn a_preview_pool_notes_nothing() {
    let mut job = quiet();
    let p = &mut job.pool;
    p.policy.preview = true;
    p.note_diagnosed_fault();
    p.policy.preview = false;
    assert!(!p.fault_recorded());
    assert!(!p.fault_unwritten());
}

/// Run `worker` until it reports `until`, or panic.
fn step_until(
    p: &mut Pool<Shared>,
    worker: &mut ScrubWorker,
    until: fn(&ScrubProgress) -> bool,
) -> ScrubProgress {
    for _ in 0..5000 {
        let progress = worker.step(p, 64, NOW).unwrap();
        if until(&progress) {
            return progress;
        }
        assert!(
            matches!(
                progress,
                ScrubProgress::Checking | ScrubProgress::Blocked | ScrubProgress::Stale
            ),
            "{progress:?}"
        );
    }
    panic!("scrub did not get there")
}

/// A check that diagnoses damage while a scrub pass is open, after that pass walked past
/// it: the pass waits on a repair, the check finds a newly damaged copy, the repair drains
/// and a commit follows (with a standing mark, that commit lets the mark take over the
/// in-memory flag). The pass must not end clean, so it can neither discharge nor retire the
/// mark, and a restart still shows the fault.
fn check_during_an_open_scrub(standing: bool) {
    let mut job = quiet();
    let f2 = job
        .pool
        .create(job.vol, ROOT_OBJ, b"later", ObjKind::File, ROOT, 3 * S)
        .unwrap();
    job.pool.write(job.vol, f2, 0, &CONTENT, 3 * S).unwrap();
    if standing {
        job.pool.note_diagnosed_fault();
    }
    let x = job.pool.commit(3 * S).unwrap();
    assert_eq!(
        job.pool.history.records.integrity_fault,
        standing.then_some(x)
    );
    let mut worker = ScrubWorker::default();
    job.pool.start_scrub([0x61; 16], NOW).unwrap();
    // A repair request the pass waits on; the device then reads good again.
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let mut read = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(job.pool.repair_status().pending, 1);
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    step_until(&mut job.pool, &mut worker, |p| *p == ScrubProgress::Blocked);
    // Damage behind the walk, found by a check of the same cut.
    let ptr = job.pool.file_reference(job.vol, f2, 0).unwrap().unwrap().0;
    let a = copies(&job.pool, &ptr)[0];
    job.disk.borrow_mut().corrupt(a * PAGE, &[1]);
    let epoch = job.pool.store.repairs.epoch();
    let mut scan = crate::scan::Scan::default();
    let obs = loop {
        if let Some(obs) = scan.step(&mut job.pool, 64).unwrap() {
            break obs;
        }
    };
    assert!(!obs.clean());
    job.pool.note_diagnosed_fault();
    assert_eq!(
        job.pool.store.repairs.epoch(),
        epoch,
        "the note leaves the epoch (K-M1)"
    );
    // The device read good again, so the request drains with nothing to rewrite.
    assert_eq!(job.finish().0, Ok(RepairProgress::AlreadyGood));
    let n = job.pool.commit(5 * S).unwrap();
    assert_eq!(
        job.pool.history.records.integrity_fault,
        Some(if standing { x } else { n })
    );
    let end = step_until(&mut job.pool, &mut worker, |p| {
        matches!(p, ScrubProgress::Finished(_))
    });
    assert_eq!(end, ScrubProgress::Finished(Phase::Unresolved));
    assert!(job.pool.fault_recorded(), "the damage is still on disk");
    assert!(reopen(job).fault_recorded(), "and a restart still shows it");
}

#[test]
fn a_check_during_an_open_scrub_keeps_a_standing_mark() {
    check_during_an_open_scrub(true);
}

#[test]
fn a_check_during_an_open_scrub_leaves_that_pass_unresolved() {
    check_during_an_open_scrub(false);
}
