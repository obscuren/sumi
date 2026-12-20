//! A finding outlives its generation as a marker, and a stale proof
//! never writes over the live generation's row.
use super::*;

// Appending keeps the bad unit mapped under a new generation. Its row
// starts incomplete: no read of other bytes, nor a full reread of one
// copy, proves the twin. A repair of the new generation is recorded, but
// only a whole verification clears the marker.
#[test]
fn an_unresolved_finding_marks_the_next_generation() {
    let mut job = queued();
    let (v, f) = (job.vol, job.file);
    let p = &mut job.pool;
    p.write(v, f, PAGE, b"tail", 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    assert!(copies(p, &ptr).contains(&(job.target / PAGE)));
    let marked = |p: &mut Pool<Shared>| {
        let row = p.integrity(v, f).unwrap();
        assert_eq!((row.state(), row.incomplete()), (State::Unknown, true));
        row
    };
    marked(p);
    p.read_at_time(v, f, PAGE, &mut [0; 4], NOW).unwrap();
    assert_eq!(marked(p).verified_bytes(), 0);
    p.read_at_time(v, f, 0, &mut [0; BLOCK + 4], NOW).unwrap();
    // The reread meets the bad twin again and queues it for this generation.
    let row = marked(p);
    assert_eq!(
        (row.repair(), row.replicas()),
        (Repair::Pending, Replicas::Degraded)
    );
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    let row = marked(&mut job.pool);
    assert_eq!(row.repair(), Repair::Verified);
    assert_eq!(row.details().next().unwrap().issue, Issue::Repaired);
}

// A proof that finds no source records evidence only for the cut it ran
// on. A commit between its polls retires it before any note, so the new
// generation keeps its own row.
#[test]
fn a_commit_between_proof_polls_records_nothing_for_the_old_generation() {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    let (v, f) = (job.vol, job.file);
    let old = job.pool.integrity(v, f).unwrap().file().data_generation;
    assert_eq!(job.step().0, Ok(RepairProgress::Checking));
    job.pool.write(v, f, PAGE, b"tail", 2 * S).unwrap();
    job.pool.commit(2 * S).unwrap();
    job.pool.read_at_time(v, f, PAGE, &mut [0; 4], NOW).unwrap();
    let before = job.pool.integrity(v, f).unwrap();
    assert!(before.file().data_generation > old);
    assert_eq!(job.finish().0, Ok(RepairProgress::Stale));
    assert_eq!(job.pool.integrity(v, f).unwrap(), before);
}
