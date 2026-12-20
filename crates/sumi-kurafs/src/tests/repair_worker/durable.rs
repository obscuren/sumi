//! A repair that finds no source leaves a finding the checkpoint saves
//! after the queue drains, and the next open restores it (6I-3).
use super::*;
use crate::integrity::{Issue, Repair, State};

const NOW: u64 = 1_800_000_000_000_000_000;

#[test]
fn an_unreadable_live_range_survives_a_checkpoint_and_reopen() {
    let mut job = queued();
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    let p = &mut job.pool;
    let v = p
        .create_volume("home/test", [4; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"important", ObjKind::File, ROOT, S)
        .unwrap();
    p.write(v, f, 0, &CONTENT, S).unwrap();
    p.commit(S).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    for at in copies(p, &ptr) {
        job.disk.borrow_mut().corrupt(at * PAGE, &[1]);
    }
    let mut buf = [0; BLOCK];
    assert!(job.pool.read(v, f, 0, &mut buf).is_err());
    assert_eq!(job.pool.integrity(v, f).unwrap().state(), State::Damaged);
    // The repair goes first. Its proof survives the refusal.
    let before = job.pool.last_commit();
    job.disk.borrow_mut().start_attempts();
    assert_eq!(job.pool.checkpoint_integrity(NOW), Err(Error::Busy));
    reads_only(&job.disk.borrow_mut().take_attempts());
    assert_eq!(job.pool.last_commit(), before);
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    // The service file's finding is settled without a write (K9); the
    // home file's takes exactly one publication.
    let mut published = 0;
    while job.pool.integrity_pending() {
        published += u32::from(job.pool.checkpoint_integrity(NOW + 1).unwrap());
    }
    assert_eq!(published, 1);
    assert_eq!(job.pool.last_commit(), before + 1);
    // The saved row holds the finding; the same publication records the
    // refusal, which a verified repair would not undo.
    assert_eq!(job.pool.history.records.integrity_fault, Some(before + 1));
    let mut again = Pool::open(job.pool.into_disk(), Mode::ReadWrite).unwrap();
    let after = again.integrity(v, f).unwrap();
    assert_eq!(after.state(), State::Damaged);
    assert_eq!(after.repair(), Repair::Failed);
    assert_eq!(after.details().next().unwrap().issue, Issue::Damaged);
    assert_eq!(after.verified_bytes(), 0);
}

#[test]
fn a_failed_repair_records_its_target_even_if_no_read_saw_it() {
    let mut job = queued();
    // As for a scrub finding: the queue knows the bad copy, the evidence
    // table does not.
    let id = job.pool.integrity(job.vol, job.file).unwrap().file();
    job.pool.store.integrity.reopen();
    job.disk.borrow_mut().fail_writes(job.target, PAGE);
    assert!(job.finish().0.is_err());
    // Every failed rewrite stops the session, so only the table shows it.
    let row = job.pool.store.integrity.peek(job.vol, id);
    assert_eq!(row.repair(), Repair::Failed);
    assert_eq!(row.details().next().unwrap().issue, Issue::Degraded);
}
