//! The service reads the front request's subject before each step and
//! reports that step's outcome to the file's owner (6I-8).
use super::*;
use crate::RepairSubject;

#[test]
fn the_subject_names_the_queued_file_until_its_repair_is_done() {
    let mut job = queued();
    let Some(RepairSubject::File(file)) = job.pool.repair_subject() else {
        panic!("{:?}", job.pool.repair_subject());
    };
    assert_eq!(file.object, job.file);
    assert_eq!(file.owner, ROOT.uid);
    assert_eq!(file.snapshot, None);
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    assert_eq!(job.pool.repair_subject(), None);
}

/// With two files queued, the subject is the front request's: the one the next step works on.
#[test]
fn the_subject_is_the_front_request() {
    let mut job = queued();
    let other = job
        .pool
        .create(job.vol, ROOT_OBJ, b"other", ObjKind::File, ROOT, S)
        .unwrap();
    job.pool.write(job.vol, other, 0, &CONTENT, S).unwrap();
    job.pool.commit(2 * S).unwrap();
    // The commit dropped the first request; the record's copy is still bad, so a read
    // queues it again; then damage and read the other file.
    assert_eq!(job.pool.repair_status().pending, 0);
    job.pool
        .read(job.vol, job.file, 0, &mut [0; BLOCK])
        .unwrap();
    let ptr = job
        .pool
        .file_reference(job.vol, other, 0)
        .unwrap()
        .unwrap()
        .0;
    let at = copies(&job.pool, &ptr)[0];
    job.disk.borrow_mut().corrupt(at * PAGE, &[1]);
    job.pool.read(job.vol, other, 0, &mut [0; BLOCK]).unwrap();
    assert_eq!(job.pool.repair_status().pending, 2);
    let Some(RepairSubject::File(first)) = job.pool.repair_subject() else {
        panic!("{:?}", job.pool.repair_subject());
    };
    assert_eq!(first.object, job.file);
}
