//! A suspended proof cannot cross publication, purge or mount boundaries.
use super::*;

fn suspended_file() -> (Job, u64) {
    // Use a file volume eligible for purge. Publish its two-copy policy
    // before creating the object, so rewind can recycle the object number.
    let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
    let device = Shared {
        disk: disk.clone(),
        writer: true,
    };
    let mut pool = Pool::format(device, &opts(0)).unwrap();
    let vol = pool
        .create_volume("home", [2; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let v = pool.vol_mut(vol).unwrap();
    v.room.copies = 2;
    v.room.policy_generation += 1;
    v.dirty = true;
    let before = pool.commit(S).unwrap();
    let file = pool
        .create(vol, ROOT_OBJ, b"record", ObjKind::File, ROOT, 2 * S)
        .unwrap();
    pool.write(vol, file, 0, &CONTENT, 2 * S).unwrap();
    pool.commit(2 * S).unwrap();
    let ptr = pool.file_reference(vol, file, 0).unwrap().unwrap().0;
    let [a, b]: [u64; 2] = copies(&pool, &ptr).try_into().unwrap();
    let (target, source) = (a * PAGE, b * PAGE);
    disk.borrow_mut().corrupt(target, &[1]);
    let mut job = Job {
        disk,
        pool,
        worker: RepairWorker::default(),
        vol,
        file,
        target,
        source,
    };
    read_and_queue(&mut job);
    assert_eq!(job.step().0, Ok(RepairProgress::Checking));
    (job, before)
}

fn read_and_queue(job: &mut Job) {
    let mut bytes = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut bytes), Ok(BLOCK));
    assert_eq!(bytes, CONTENT);
    assert_eq!(job.pool.repair_status().pending, 1);
}

fn rejected(job: &mut Job) {
    let (progress, attempts) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Stale));
    reads_only(&attempts);
    assert!(!job.pool.is_failed());
}

#[test]
fn purge_wipes_both_replicas_and_suspended_work_cannot_restore_them() {
    let (mut job, _) = suspended_file();
    // A transient failure clears. Purge still needs its ordinary clean
    // review and one-use approval, while the old repair is suspended.
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    assert_eq!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);
    let review = job.pool.review_purge("home", "record").unwrap();
    assert!(review.live);
    let mut op = [37; 16];
    op[..8].copy_from_slice(&job.pool.last_commit().to_le_bytes());
    job.pool
        .purge_authorized(crate::purge::Authorized {
            volume: "home",
            path: "record",
            review: &review,
            actor: ROOT.uid,
            op,
            now: 3 * S,
            request_hash: [39; 32],
        })
        .unwrap();
    assert_eq!(job.pool.lookup(job.vol, ROOT_OBJ, b"record"), Ok(None));
    for at in [job.target, job.source] {
        assert_eq!(job.durable(at), [0; BLOCK]);
    }
    rejected(&mut job);
    assert_eq!(job.pool.repair_status().pending, 0);
    for at in [job.target, job.source] {
        assert_eq!(job.durable(at), [0; BLOCK]);
    }
}

#[test]
fn rewind_preserving_the_pointer_does_not_transfer_a_proof_to_a_new_request() {
    let mut job = queued();
    let keep = job.pool.last_commit();
    job.pool.commit(2 * S).unwrap();
    read_and_queue(&mut job);
    assert_eq!(job.step().0, Ok(RepairProgress::Checking));
    job.pool = Pool::open_at(job.pool.into_disk(), keep, Mode::ReadWrite).unwrap();
    read_and_queue(&mut job);
    rejected(&mut job);
    assert_eq!(job.pool.repair_status().pending, 1);
    assert_ne!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);
}

#[test]
fn recycled_object_and_commit_numbers_cannot_authorize_the_old_bytes() {
    let (mut job, before) = suspended_file();
    let number = job.pool.last_commit();
    let generation = job.pool.stat(job.vol, job.file).unwrap().data_gen;
    job.pool = Pool::open_at(job.pool.into_disk(), before, Mode::ReadWrite).unwrap();
    let replacement = job
        .pool
        .create(job.vol, ROOT_OBJ, b"record", ObjKind::File, ROOT, 3 * S)
        .unwrap();
    assert_eq!(replacement, job.file);
    let changed = [0x9a; BLOCK];
    job.pool
        .write(job.vol, replacement, 0, &changed, 3 * S)
        .unwrap();
    assert_eq!(job.pool.commit(3 * S), Ok(number));
    assert_eq!(
        job.pool.stat(job.vol, replacement).unwrap().data_gen,
        generation
    );
    let ptr = job
        .pool
        .file_reference(job.vol, replacement, 0)
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(
        copies(&job.pool, &ptr),
        [job.target / PAGE, job.source / PAGE]
    );
    rejected(&mut job);
    for at in [job.target, job.source] {
        assert_eq!(job.durable(at), changed);
    }
    let mut reopened = Pool::open(job.pool.into_disk(), Mode::ReadOnly).unwrap();
    let mut read = [0; BLOCK];
    assert_eq!(reopened.read(job.vol, replacement, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, changed);
}

#[test]
fn published_policy_change_invalidates_work_even_when_the_mapping_survives() {
    let (mut job, _) = suspended_file();
    let ptr = job
        .pool
        .file_reference(job.vol, job.file, 0)
        .unwrap()
        .unwrap()
        .0;
    // Simulate the pending policy API using the same volume record as the
    // placement fixtures. The existing allocation stays duplicated.
    let v = job.pool.vol_mut(job.vol).unwrap();
    v.room.copies = 1;
    v.room.policy_generation += 1;
    v.dirty = true;
    job.pool.commit(3 * S).unwrap();
    assert_eq!(
        job.pool
            .file_reference(job.vol, job.file, 0)
            .unwrap()
            .unwrap()
            .0,
        ptr
    );
    assert_eq!(
        copies(&job.pool, &ptr),
        [job.target / PAGE, job.source / PAGE]
    );
    rejected(&mut job);
    assert_eq!(job.pool.repair_status().pending, 0);
    assert_ne!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);
}
