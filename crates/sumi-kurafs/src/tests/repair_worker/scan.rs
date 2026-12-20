//! An online pass certifies its original cut. Foreground publication can
//! retire slots while it runs, and only the writer can change the disk.
use super::*;
use crate::{
    health::Cut,
    ring::{RECENT_SLOTS, recent_pos, slot_block},
    scan::{Observation, Scan},
};

fn fixture() -> Job {
    let mut job = queued();
    // Undo the fixture's single flipped bit and discard its queued repair.
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    assert!(job.pool.store.repairs.pop().is_some());
    assert_eq!(job.durable(job.target), CONTENT);
    job
}

fn finish(scan: &mut Scan, job: &mut Job) -> (Observation, Vec<Attempt>) {
    let before = job.pool.repair_status();
    job.disk.borrow_mut().start_attempts();
    for _ in 0..5000 {
        if let Some(obs) = scan.step(&mut job.pool, 8).unwrap() {
            let ops = job.disk.borrow_mut().take_attempts();
            reads_only(&ops);
            assert_eq!(job.pool.repair_status(), before);
            return (obs, ops);
        }
    }
    panic!("scan never finished");
}

fn begin(job: &mut Job) -> Scan {
    let mut scan = Scan::default();
    job.disk.borrow_mut().start_attempts();
    assert!(scan.step(&mut job.pool, 1).unwrap().is_none());
    let ops = job.disk.borrow_mut().take_attempts();
    reads_only(&ops);
    // A single checkpoint must not have read even one complete ring.
    assert!(ops.len() < RECENT_SLOTS);
    scan
}

#[test]
fn gone_at_scan_start_is_unavailable_and_releases_the_pin() {
    let mut job = fixture();
    let mut scan = Scan::default();
    {
        let mut disk = job.disk.borrow_mut();
        disk.arm_cut_after(0);
        assert_eq!(disk.write(0, &[0; BLOCK]), Err(DiskError::Gone));
        disk.start_attempts();
    }
    let outcome = scan.step(&mut job.pool, 1);
    let ops = job.disk.borrow_mut().take_attempts();
    assert!(!ops.is_empty());
    reads_only(&ops);
    assert!(job.pool.pin_scrub().is_ok());
    assert!(
        matches!(outcome, Err(Error::Disk(DiskError::Gone))),
        "{outcome:?}"
    );
}

#[test]
fn bad_secondary_is_observed_without_repair_or_queueing() {
    let mut job = fixture();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    let expected = job.pool.check().unwrap();
    let (obs, ops) = finish(&mut Scan::default(), &mut job);
    assert_eq!(obs.report, expected);
    assert_eq!(obs.report.replica_faults.len(), 1);
    assert_eq!(
        obs.report.replica_faults[0].fault.physical * PAGE,
        job.source
    );
    assert!(!obs.clean());
    assert!(!obs.header_fault);
    for off in [job.target, job.source] {
        assert!(ops.contains(&Attempt::Read(off, BLOCK)));
    }
    assert_eq!(job.pool.repair_status().pending, 0);
    assert_ne!(job.durable(job.source), CONTENT);
}

#[test]
fn two_ring_wraps_leave_new_bytes_for_the_next_pass() {
    let mut job = fixture();
    let initial = Cut::of(&job.pool).unwrap();
    let (expected, _) = finish(&mut Scan::default(), &mut job);
    assert!(expected.clean());
    assert_ne!(expected.digest, [0; 32]);

    let mut scan = begin(&mut job);
    job.pool
        .write(job.vol, job.file, 0, &[9; BLOCK], 2 * S)
        .unwrap();
    // Both ring copies replace even the replacement for the starting
    // slot. The timed positions also rotate. Keep the pass suspended.
    let last = initial.commit + 2 * RECENT_SLOTS as u64 + 1;
    for k in initial.commit + 1..=last {
        assert_eq!(job.pool.commit(k * 10 * S), Ok(k));
    }
    assert!(
        job.pool
            .kept_roots()
            .iter()
            .all(|r| r.commit > initial.commit)
    );
    assert_eq!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);

    // A bad new replica belongs to the next pass. It must not be used
    // for the original one, nor acquire coverage from its predecessor.
    let ptr = job
        .pool
        .file_reference(job.vol, job.file, 0)
        .unwrap()
        .unwrap()
        .0;
    let new = copies(&job.pool, &ptr)[1] * PAGE;
    job.disk.borrow_mut().corrupt(new, &[1]);
    let (obs, ops) = finish(&mut scan, &mut job);
    assert_eq!(obs.cut, initial);
    assert_eq!(obs.digest, expected.digest);
    assert_eq!(obs.report, expected.report);
    assert!(obs.clean());
    for off in [job.target, job.source] {
        assert!(ops.contains(&Attempt::Read(off, BLOCK)));
    }
    assert!(!ops.contains(&Attempt::Read(new, BLOCK)));

    // Completion releases the pin, even while the worker remains alive.
    let next = last + 1;
    assert_eq!(job.pool.commit(next * 10 * S), Ok(next));
    assert_eq!(job.durable(job.target), [0; BLOCK]);
    assert_eq!(job.durable(job.source), [0; BLOCK]);
    let (later, _) = finish(&mut Scan::default(), &mut job);
    assert_eq!(later.cut, Cut::of(&job.pool).unwrap());
    assert_ne!(later.digest, obs.digest);
    assert!(!later.clean());
    assert!(
        later
            .report
            .replica_faults
            .iter()
            .any(|f| f.fault.physical * PAGE == new)
    );
}

#[test]
fn cancellation_releases_the_pin_and_bad_budgets_leave_it_alone() {
    let mut job = fixture();
    let mut scan = begin(&mut job);
    job.disk.borrow_mut().start_attempts();
    for budget in [0, 65] {
        assert!(matches!(
            scan.step(&mut job.pool, budget),
            Err(Error::Invalid)
        ));
    }
    assert!(matches!(job.pool.pin_scrub(), Err(Error::Busy)));
    drop(scan);
    assert!(job.pool.pin_scrub().is_ok());
    assert!(job.disk.borrow_mut().take_attempts().is_empty());
    assert!(finish(&mut Scan::default(), &mut job).0.clean());
}

#[test]
fn pressure_expiry_and_reopen_invalidate_before_the_next_read() {
    for reopen in [true, false] {
        let mut job = fixture();
        for k in 2..=6 {
            assert_eq!(job.pool.commit(k * S), Ok(k));
        }
        let mut scan = begin(&mut job);
        if reopen {
            let same = Cut::of(&job.pool).unwrap();
            job.pool = Pool::open(job.pool.into_disk(), Mode::ReadWrite).unwrap();
            assert_eq!(Cut::of(&job.pool).unwrap(), same);
        } else {
            job.pool.press();
            assert_eq!(job.pool.commit(7 * S), Ok(7));
            assert_eq!(job.pool.kept_roots().len(), 4);
        }
        job.disk.borrow_mut().start_attempts();
        assert!(matches!(scan.step(&mut job.pool, 64), Err(Error::Busy)));
        assert!(job.disk.borrow_mut().take_attempts().is_empty());
        assert!(finish(&mut Scan::default(), &mut job).0.clean());
    }
}

#[test]
fn damaged_unused_twin_stays_visible_after_foreground_replacement() {
    let mut job = fixture();
    // Neither copy of this position has ever counted.
    let before = job.pool.last_commit();
    let pos = recent_pos(before + 1);
    let at = slot_block(MIN_POOL_BYTES / PAGE, 1, pos) * PAGE;
    assert_eq!(job.durable(at), [0; BLOCK]);
    job.disk.borrow_mut().corrupt(at, &[1]);
    let (baseline, ops) = finish(&mut Scan::default(), &mut job);
    assert!(ops.contains(&Attempt::Read(at, BLOCK)));
    assert!(baseline.report.is_clean());
    assert!(baseline.header_fault);
    assert!(!baseline.clean());

    let mut scan = begin(&mut job);
    assert_eq!(job.pool.commit(2 * S), Ok(before + 1));
    let (obs, _) = finish(&mut scan, &mut job);
    assert_eq!(obs.cut, baseline.cut);
    assert!(obs.header_fault);
    assert!(!obs.clean());
    assert!(finish(&mut Scan::default(), &mut job).0.clean());
}

#[test]
fn digest_binds_retained_roots_even_when_the_selected_cut_is_identical() {
    let mut job = fixture();
    let older = job.pool.last_commit();
    job.pool
        .write(job.vol, job.file, 0, &[9; BLOCK], 2 * S)
        .unwrap();
    job.pool.commit(2 * S).unwrap();
    assert!(job.pool.kept_roots().iter().any(|r| r.commit == older));
    let (before, _) = finish(&mut Scan::default(), &mut job);
    assert!(before.clean());

    // Remove one older cut from the simulated image while it is closed.
    // The latest commit and both selected trees remain byte-identical.
    let mut device = job.pool.into_disk();
    for copy in 0..2 {
        let block = slot_block(MIN_POOL_BYTES / PAGE, copy, recent_pos(older));
        device.write(block * PAGE, &[0; BLOCK]).unwrap();
    }
    device.flush().unwrap();
    job.pool = Pool::open(device, Mode::ReadWrite).unwrap();
    assert!(job.pool.kept_roots().iter().all(|r| r.commit != older));
    let (after, _) = finish(&mut Scan::default(), &mut job);
    assert!(after.clean());
    assert_eq!(before.cut, after.cut);
    assert_ne!(before.digest, after.digest);
}

#[test]
fn data_io_is_not_a_header_failure() {
    let mut job = fixture();
    job.disk.borrow_mut().fail_reads(job.source, PAGE);
    let (obs, _) = finish(&mut Scan::default(), &mut job);
    assert!(!obs.clean());
    assert_eq!(obs.report.replica_faults.len(), 1);
    assert_eq!(
        obs.report.replica_faults[0].fault.physical * PAGE,
        job.source
    );
    assert!(!obs.header_fault);
}

#[test]
fn losing_a_counting_twin_to_zero_is_not_an_unused_position() {
    let mut job = fixture();
    let at = slot_block(MIN_POOL_BYTES / PAGE, 1, recent_pos(job.pool.last_commit())) * PAGE;
    let original = job.durable(at);
    assert_ne!(original, [0; BLOCK]);
    job.disk.borrow_mut().corrupt(at, &original);
    assert_eq!(job.durable(at), [0; BLOCK]);
    let (observation, _) = finish(&mut Scan::default(), &mut job);
    assert!(observation.report.is_clean());
    assert!(observation.header_fault);
    assert!(!observation.clean());
}

#[test]
fn the_scan_does_not_extend_a_reader_lease() {
    use crate::{SnapshotKind, SnapshotRequest};
    let mut job = fixture();
    let v = job
        .pool
        .create_volume("data", [17; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    job.pool.commit(S).unwrap();
    let point = job
        .pool
        .create_snapshot_set(
            SnapshotRequest {
                members: &[v],
                principal: 7,
                set: [11; 16],
                kind: SnapshotKind::Manual,
                label: b"",
                utc_ns: Some(S),
                bucket: 0,
            },
            S,
            || Ok([12; 16]),
        )
        .unwrap()
        .members[0];
    let reader = job.pool.open_snapshot(point).unwrap();
    let _proof = job.pool.repair_read_view().unwrap();
    let mut scan = begin(&mut job);
    assert!(job.pool.history.pinned());
    drop(reader);
    assert!(!job.pool.history.pinned());
    assert!(finish(&mut scan, &mut job).0.clean());
}
