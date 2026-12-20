//! The known-fault mark at (0, 38, 2): faults no saved live-file row can carry outlive a
//! restart, and only a clean scrub of a later cut retires them (design Q3).
use super::*;
use crate::{
    SnapshotKind, SnapshotRequest,
    scrub::{Phase, ScrubProgress, ScrubWorker},
};

const NOW: u64 = 1_800_000_000_000_000_000;

fn reopen(job: Job) -> Pool<Shared> {
    let disk = job.pool.into_disk();
    Pool::open(disk, Mode::ReadWrite).unwrap()
}

/// The repaired fixture with nothing pending and no mark.
fn quiet() -> Job {
    let mut job = queued();
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    job.pool.commit(2 * S).unwrap();
    assert!(!job.pool.fault_recorded());
    assert_eq!(job.pool.history.records.integrity_fault, None);
    job
}

fn scrub(p: &mut Pool<Shared>, id: u8, worker: &mut ScrubWorker) -> Phase {
    if worker.step(p, 1, NOW).unwrap() == ScrubProgress::Idle {
        p.start_scrub([id; 16], NOW).unwrap();
    }
    for _ in 0..5000 {
        match worker.step(p, 64, NOW).unwrap() {
            ScrubProgress::Finished(phase) => return phase,
            ScrubProgress::Checking | ScrubProgress::Stale | ScrubProgress::Blocked => {}
            other => panic!("{other:?}"),
        }
    }
    panic!("scrub did not finish")
}

#[test]
fn a_metadata_fault_pending_at_a_commit_outlives_a_restart() {
    let mut job = quiet();
    let p = &mut job.pool;
    let root = p.vol(job.vol).unwrap().disk_root.unwrap();
    let first = copies(p, &root)[0];
    job.disk.borrow_mut().corrupt(first * PAGE + 9, &[1]);
    p.cache = crate::btree::NodeCache::new();
    p.stat(job.vol, job.file).unwrap();
    assert_eq!(p.repair_status().pending, 1);
    assert!(p.store.repairs.unattributed(), "no file row carries it");
    let n = p.commit(3 * S).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(n));
    // The standing mark carries the request the commit dropped: nothing stays noted for a
    // later commit, so a clean scrub alone makes the pool healthy again.
    assert!(!p.store.repairs.fault_noted());
    let again = reopen(job);
    assert_eq!(again.repair_status().pending, 0);
    assert!(again.fault_recorded());
}

#[test]
fn a_snapshot_read_fault_pending_at_a_commit_outlives_a_restart() {
    let mut job = quiet();
    let p = &mut job.pool;
    let v = p
        .create_volume("home/test", [4; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"kept", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, f, 0, &CONTENT, S).unwrap();
    p.commit(2 * S).unwrap();
    let point = p
        .create_snapshot_set(
            SnapshotRequest {
                principal: 501,
                set: [5; 16],
                members: &[v],
                label: b"",
                kind: SnapshotKind::Manual,
                utc_ns: Some(3 * S),
                bucket: 0,
            },
            3 * S,
            || Ok([6; 16]),
        )
        .unwrap()
        .members[0];
    // The live file moves on, so only the snapshot still maps the old block.
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    p.write(v, f, 0, &[0x5e; BLOCK], 4 * S).unwrap();
    p.commit(4 * S).unwrap();
    for at in copies(p, &ptr) {
        job.disk.borrow_mut().corrupt(at * PAGE, &[1]);
    }
    let p = &mut job.pool;
    let reader = p.open_snapshot(point).unwrap();
    let mut buf = [0; BLOCK];
    assert!(p.snapshot_read(&reader, f, 0, &mut buf).is_err());
    drop(reader);
    assert!(p.store.repairs.unattributed());
    assert!(p.integrity_unresolved() == 0, "no live row");
    let n = p.commit(5 * S).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(n));
    assert!(reopen(job).fault_recorded());
}

#[test]
fn a_refused_repair_outlives_a_restart_until_a_later_clean_scrub() {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    assert_eq!(job.pool.repair_status().refused, 1);
    // A service file keeps no row (K9): only the mark remembers the fault.
    let n = job.pool.commit(2 * S).unwrap();
    assert_eq!(job.pool.history.records.integrity_fault, Some(n));
    // An ordinary commit never clears it, nor moves it while it stands.
    job.pool.commit(3 * S).unwrap();
    assert_eq!(job.pool.history.records.integrity_fault, Some(n));
    // Make the storage good again, as a transient fault would.
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let disk = job.disk.clone();
    let mut p = reopen(job);
    assert_eq!(p.repair_status().refused, 0);
    assert!(p.fault_recorded());
    assert_eq!(
        scrub(&mut p, 0x41, &mut ScrubWorker::default()),
        Phase::Clean
    );
    assert!(
        !p.fault_recorded(),
        "a clean scrub of a later cut covers it"
    );
    // The next checkpoint removes it; nothing else writes it again.
    assert!(p.integrity_pending());
    while p.integrity_pending() {
        p.checkpoint_integrity(NOW).unwrap();
    }
    assert_eq!(p.history.records.integrity_fault, None);
    p.commit(9 * S).unwrap();
    assert_eq!(p.history.records.integrity_fault, None);
    drop(disk);
}

#[test]
fn a_scrub_of_an_older_cut_leaves_the_mark() {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    // The storage turns good again before a scrub starts on the current cut.
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let p = &mut job.pool;
    let mut worker = ScrubWorker::default();
    p.start_scrub([0x51; 16], NOW).unwrap();
    worker.step(p, 1, NOW).unwrap();
    // The refusal is recorded by the first commit after the scrub's cut.
    let n = p.commit(3 * S).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(n));
    assert_eq!(scrub(p, 0x51, &mut worker), Phase::Clean);
    assert!(p.scrub_status().unwrap().successful.unwrap().commit < n);
    assert!(
        p.fault_recorded(),
        "an older cut proves nothing about the fault"
    );
    while p.integrity_pending() {
        p.checkpoint_integrity(NOW).unwrap();
    }
    assert_eq!(
        p.history.records.integrity_fault,
        Some(n),
        "nothing retires it"
    );
    // A scrub of a later cut does.
    assert_eq!(scrub(p, 0x52, &mut ScrubWorker::default()), Phase::Clean);
    assert!(!p.fault_recorded());
}

/// A service file keeps no saved row (K9), so only the live table holds its finding. After a
/// refusal on a transient fault, a clean scrub discharges it and retires the mark, without a
/// restart.
#[test]
fn a_clean_scrub_clears_a_service_finding_without_a_restart() {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    let n = job.pool.commit(2 * S).unwrap();
    assert_eq!(job.pool.history.records.integrity_fault, Some(n));
    assert_eq!(job.pool.integrity_unresolved(), 1);
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let p = &mut job.pool;
    assert_eq!(scrub(p, 0x61, &mut ScrubWorker::default()), Phase::Clean);
    assert_eq!(p.integrity_unresolved(), 0);
    assert_eq!(p.repair_status().refused, 0);
    assert!(!p.fault_recorded());
    while p.integrity_pending() {
        p.checkpoint_integrity(NOW).unwrap();
    }
    assert_eq!(p.history.records.integrity_fault, None);
    p.commit(9 * S).unwrap();
    assert_eq!(
        p.history.records.integrity_fault, None,
        "nothing sets it again"
    );
}

/// A commit with no room for the mark proceeds without it. The request it dropped (a dirty
/// file's: no row carries it) stays noted, so `fault_unwritten` holds and the next commit with
/// room writes it.
#[test]
fn a_mark_without_room_waits_for_the_next_commit() {
    let mut job = quiet();
    let p = &mut job.pool;
    job.disk.borrow_mut().corrupt(job.target + 9, &[1]);
    p.write(job.vol, job.file, BLOCK as u64, &[7; 16], 3 * S)
        .unwrap();
    let mut buf = [0; 16];
    p.read(job.vol, job.file, 0, &mut buf).unwrap();
    assert_eq!(p.repair_status().pending, 1);
    assert!(!p.store.repairs.unattributed() && !p.store.repairs.fault_noted());
    assert!(
        !p.fault_unwritten(),
        "only the commit that drops it records it"
    );
    crate::integrity::FAULT_NO_ROOM.with(|c| c.set(true));
    let r = p.commit(3 * S);
    crate::integrity::FAULT_NO_ROOM.with(|c| c.set(false));
    r.unwrap();
    assert_eq!(p.history.records.integrity_fault, None);
    assert_eq!(p.repair_status().pending, 0, "the commit dropped it");
    assert!(p.fault_unwritten());
    assert!(p.fault_recorded());
    let n = p.commit(4 * S).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(n));
    assert!(!p.fault_unwritten());
}

/// A conversion's observation queues a request with no row and notes nothing, so the timer
/// waits for the worker. No worker runs after a stop: the last commit before a clean stop
/// counts every pending request, and the reopened pool still knows the fault.
#[test]
fn the_last_commit_before_a_stop_records_a_conversion_fault() {
    use crate::protection::{ConversionProgress, ConversionWorker};
    let (mut pool, v, file) = super::conversion::fresh(1);
    let ptr = super::conversion::pointer(&mut pool, v, file);
    let at = copies(&pool, &ptr);
    let policy = pool.copy_policy(v).unwrap();
    pool.set_copy_policy(v, policy, 2, false, S).unwrap();
    let plan = pool.preview_conversion(v).unwrap();
    pool.start_conversion(v, &plan, [6; 16], false, S).unwrap();
    pool.disk_mut()
        .disk
        .borrow_mut()
        .corrupt(at[0] * PAGE, &[1]);
    let mut worker = ConversionWorker::default();
    let mut last = ConversionProgress::Checking;
    for _ in 0..500 {
        last = worker.step(&mut pool, v, 16).unwrap();
        if last != ConversionProgress::Checking {
            break;
        }
    }
    assert_eq!(last, ConversionProgress::Blocked);
    assert_eq!(pool.repair_status().pending, 1);
    assert_eq!(pool.integrity_unresolved(), 0, "no row carries it");
    assert!(
        !pool.dirty() && pool.dirty_blocks() == 0,
        "nothing else to commit"
    );
    assert!(!pool.fault_unwritten(), "the timer waits for the worker");
    assert!(pool.fault_unwritten_at_stop());
    let n = pool.commit(2 * S).unwrap();
    assert_eq!(pool.history.records.integrity_fault, Some(n));
    assert!(!pool.fault_unwritten_at_stop());
    let again = Pool::open(pool.into_disk(), Mode::ReadWrite).unwrap();
    assert!(again.fault_recorded());
}

mod diagnosed;
