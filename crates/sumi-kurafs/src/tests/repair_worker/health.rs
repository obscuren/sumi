//! A health publication carries the pool-level integrity items as an ordinary commit would
//! (integrity/carry.rs): a restart after a durable health event never shows a healthier pool.
//! It sets a known-fault mark but never moves or retires one, grows the unsaved filter, fails
//! as a whole without room, and leaves the repair queue, its epoch and the scrub record alone
//! (K-M1).
use super::*;
use crate::{
    Reason,
    allocator::Purpose,
    integrity::CARRY_RESERVED,
    scrub::{Phase, ScrubProgress, ScrubWorker},
};

const NOW: u64 = 1_800_000_000_000_000_000;

fn reopen(job: Job) -> Pool<Shared> {
    Pool::open(job.pool.into_disk(), Mode::ReadWrite).unwrap()
}

/// The service fixture after a refused repair: a known fault, nothing pending, no mark yet.
fn refused() -> Job {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    assert_eq!(job.pool.repair_status().pending, 0);
    assert_eq!(job.pool.history.records.integrity_fault, None);
    assert!(job.pool.fault_unwritten());
    job
}

fn alert(p: &mut Pool<Shared>, reason: Reason) -> Result<u64, Error> {
    let before = p.events_since(0).count();
    p.record_health(reason, None, NOW)?;
    assert_eq!(p.events_since(0).count(), before + 1);
    Ok(p.last_commit())
}

#[test]
fn a_health_event_carries_the_mark_and_nothing_of_the_queue() {
    let mut job = refused();
    let p = &mut job.pool;
    let (epoch, status, scrub) = (p.repair_epoch(), p.repair_status(), p.scrub_status());
    CARRY_RESERVED.with(|r| r.borrow_mut().clear());
    let n = alert(p, Reason::HealthAlert).unwrap();
    // An event's carry draws on the normal allowance, as the event does.
    assert_eq!(CARRY_RESERVED.take(), [Purpose::Normal]);
    assert_eq!(p.history.records.integrity_fault, Some(n));
    assert!(!p.fault_unwritten(), "the event's commit wrote it");
    assert!(
        !p.store.repairs.fault_noted(),
        "the standing mark carries it"
    );
    assert_eq!(p.repair_epoch(), epoch);
    assert_eq!(p.repair_status().refused, status.refused);
    assert_eq!(p.repair_status().pending, 0);
    assert_eq!(p.scrub_status(), scrub);
    let again = reopen(job);
    assert!(again.fault_recorded(), "a restart cannot improve health");
    assert_eq!(
        again.events_since(0).last().map(|a| (a.reason, a.number)),
        Some((Reason::HealthAlert, n))
    );
}

#[test]
fn without_room_for_the_mark_nothing_is_published() {
    let mut job = refused();
    let p = &mut job.pool;
    let (last, events) = (p.last_commit(), p.events_since(0).count());
    crate::integrity::FAULT_NO_ROOM.with(|c| c.set(true));
    let r = p.record_health(Reason::HealthAlert, None, NOW);
    crate::integrity::FAULT_NO_ROOM.with(|c| c.set(false));
    assert_eq!(r, Err(Error::NoSpace));
    assert_eq!(p.last_commit(), last);
    assert_eq!(p.events_since(0).count(), events);
    assert_eq!(p.history.records.integrity_fault, None);
    assert!(p.fault_unwritten(), "still owed");
    let n = alert(p, Reason::HealthAlert).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(n));
}

#[test]
fn a_health_event_neither_moves_nor_retires_a_mark() {
    let mut job = refused();
    let n = job.pool.commit(2 * S).unwrap();
    assert_eq!(job.pool.history.records.integrity_fault, Some(n));
    alert(&mut job.pool, Reason::MetadataRepaired).unwrap();
    assert_eq!(
        job.pool.history.records.integrity_fault,
        Some(n),
        "not moved"
    );
    // The storage turns good again and a clean scrub covers the mark.
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let mut p = reopen(job);
    assert_eq!(scrub(&mut p, 0x71), Phase::Clean);
    assert!(!p.fault_recorded());
    alert(&mut p, Reason::ScrubVerified).unwrap();
    assert_eq!(
        p.history.records.integrity_fault,
        Some(n),
        "only a checkpoint retires it"
    );
    while p.integrity_pending() {
        p.checkpoint_integrity(NOW).unwrap();
    }
    assert_eq!(p.history.records.integrity_fault, None);
    alert(&mut p, Reason::HealthAlert).unwrap();
    assert_eq!(p.history.records.integrity_fault, None, "nothing known");
}

fn scrub(p: &mut Pool<Shared>, id: u8) -> Phase {
    let mut worker = ScrubWorker::default();
    p.start_scrub([id; 16], NOW).unwrap();
    loop {
        match worker.step(p, 64, NOW).unwrap() {
            ScrubProgress::Finished(phase) => return phase,
            ScrubProgress::Checking | ScrubProgress::Stale | ScrubProgress::Blocked => {}
            other => panic!("{other:?}"),
        }
    }
}

/// A metadata fault the worker repaired stays noted until a mark stands. The event's mark
/// carries it, so one clean scrub after the event makes the pool healthy again.
#[test]
fn the_event_mark_carries_a_noted_fault() {
    let mut job = queued();
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    job.pool.commit(2 * S).unwrap();
    let root = job.pool.vol(job.vol).unwrap().disk_root.unwrap();
    let first = copies(&job.pool, &root)[0];
    job.disk.borrow_mut().corrupt(first * PAGE + 9, &[1]);
    job.pool.cache = crate::btree::NodeCache::new();
    job.pool.stat(job.vol, job.file).unwrap();
    assert!(job.pool.store.repairs.fault_noted());
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    let p = &mut job.pool;
    assert_eq!(p.repair_status().pending, 0);
    let n = alert(p, Reason::MetadataRepaired).unwrap();
    assert_eq!(p.history.records.integrity_fault, Some(n));
    assert!(
        !p.store.repairs.fault_noted(),
        "the standing mark carries it"
    );
    assert_eq!(scrub(p, 0x72), Phase::Clean);
    assert!(!p.fault_recorded(), "one clean scrub covers the mark");
}

/// A damaged home file with a refused repair: a live finding no saved row holds yet.
fn home() -> Job {
    let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
    let device = Shared {
        disk: disk.clone(),
        writer: true,
    };
    let mut pool = Pool::format(device, &opts(0)).unwrap();
    let vol = pool
        .create_volume("home/u", [3; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let file = pool
        .create(vol, ROOT_OBJ, b"f", ObjKind::File, ROOT, S)
        .unwrap();
    pool.write(vol, file, 0, &CONTENT, S).unwrap();
    pool.commit(S).unwrap();
    let ptr = pool.file_reference(vol, file, 0).unwrap().unwrap().0;
    // A file volume keeps one copy: damage it, so no repair has a source.
    let [a]: [u64; 1] = copies(&pool, &ptr).try_into().unwrap();
    disk.borrow_mut().corrupt(a * PAGE, &[1]);
    let mut job = Job {
        disk,
        pool,
        worker: RepairWorker::default(),
        vol,
        file,
        target: a * PAGE,
        source: a * PAGE,
    };
    assert!(job.pool.read(vol, file, 0, &mut [0; BLOCK]).is_err());
    assert_eq!(job.pool.repair_status().pending, 1);
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    assert_eq!(job.pool.integrity_unresolved(), 1);
    assert_eq!(job.pool.history.records.integrity_unsaved, None);
    job
}

/// Without room for the unsaved filter alone the whole event fails: the mark it would also
/// set stays unwritten, and the retry writes both.
#[test]
fn without_room_for_the_unsaved_filter_nothing_is_published() {
    let mut job = home();
    let p = &mut job.pool;
    let (last, events) = (p.last_commit(), p.events_since(0).count());
    crate::integrity::UNSAVED_NO_ROOM.with(|c| c.set(true));
    let r = p.record_health(Reason::HealthAlert, None, NOW);
    crate::integrity::UNSAVED_NO_ROOM.with(|c| c.set(false));
    assert_eq!(r, Err(Error::NoSpace));
    assert_eq!((p.last_commit(), p.events_since(0).count()), (last, events));
    assert_eq!(p.history.records.integrity_unsaved, None);
    assert_eq!(p.history.records.integrity_fault, None);
    let n = alert(p, Reason::HealthAlert).unwrap();
    assert!(p.history.records.integrity_unsaved.is_some());
    assert_eq!(p.history.records.integrity_fault, Some(n));
}

#[test]
fn a_health_event_names_unsaved_findings_for_the_next_open() {
    let mut job = home();
    let n = alert(&mut job.pool, Reason::HealthAlert).unwrap();
    let p = &job.pool;
    assert_eq!(p.history.records.integrity_fault, Some(n));
    assert!(p.history.records.integrity_unsaved.is_some());
    assert!(p.integrity_pending(), "the checkpoint still saves the row");
    let again = reopen(job);
    assert!(again.integrity_incomplete(), "the open counts it lost");
    assert!(again.fault_recorded());
}

#[test]
fn health_waits_while_a_repair_is_pending() {
    let mut job = queued();
    let (epoch, last) = (job.pool.repair_epoch(), job.pool.last_commit());
    assert_eq!(
        job.pool.record_health(Reason::HealthAlert, None, NOW),
        Err(Error::Busy)
    );
    assert_eq!(job.pool.repair_status().pending, 1, "nothing dropped");
    assert_eq!(
        (job.pool.repair_epoch(), job.pool.last_commit()),
        (epoch, last)
    );
}

/// An acknowledgement alone only removes a notice: what it carries (here a mark and the unsaved
/// filter, both owed since a damaged file's refused repair) draws on the freeing allowance too,
/// so a full pool can still take it.
#[test]
fn an_acknowledgement_carries_from_the_freeing_allowance() {
    let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
    let device = Shared {
        disk: disk.clone(),
        writer: true,
    };
    let mut pool = Pool::format(device, &opts(0)).unwrap();
    let vol = pool
        .create_volume("home/u", [3; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let mut files = Vec::new();
    for name in [&b"good"[..], b"bad"] {
        let f = pool
            .create(vol, ROOT_OBJ, name, ObjKind::File, ROOT, S)
            .unwrap();
        pool.write(vol, f, 0, &CONTENT, S).unwrap();
        files.push(f);
    }
    pool.commit(S).unwrap();
    let good = pool.integrity(vol, files[0]).unwrap().file();
    pool.record_health(Reason::FileRepaired, Some(&good), NOW)
        .unwrap();
    assert_eq!(pool.history.records.integrity_fault, None, "nothing known");
    let seq = pool.notice(ROOT.uid).unwrap().seq;
    let ptr = pool.file_reference(vol, files[1], 0).unwrap().unwrap().0;
    let [a]: [u64; 1] = copies(&pool, &ptr).try_into().unwrap();
    disk.borrow_mut().corrupt(a * PAGE, &[1]);
    let mut job = Job {
        disk,
        pool,
        worker: RepairWorker::default(),
        vol,
        file: files[1],
        target: a * PAGE,
        source: a * PAGE,
    };
    assert!(job.pool.read(vol, files[1], 0, &mut [0; BLOCK]).is_err());
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    let p = &mut job.pool;
    CARRY_RESERVED.with(|r| r.borrow_mut().clear());
    p.acknowledge(ROOT.uid, seq, NOW).unwrap();
    assert_eq!(CARRY_RESERVED.take(), [Purpose::Freeing, Purpose::Freeing]);
    assert_eq!(p.history.records.integrity_fault, Some(p.last_commit()));
    assert!(p.history.records.integrity_unsaved.is_some());
    assert_eq!(p.notice(ROOT.uid), None);
}
