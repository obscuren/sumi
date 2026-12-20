//! Reads of unrecoverable data on an unchanged cut cannot keep the queue
//! busy forever, even with more targets than the refusal record holds.
use super::*;

#[test]
fn rotating_more_unrecoverable_targets_than_refusals_lets_the_queue_drain() {
    // Two replicas each: 66 targets, beyond both the queue and the record.
    const FILES: u8 = 33;
    let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
    let device = Shared {
        disk: disk.clone(),
        writer: true,
    };
    let mut pool = Pool::format(device, &opts(0)).unwrap();
    let vol = pool
        .create_volume("files", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    pool.commit(S).unwrap();
    pool.set_copy_policy(vol, pool.copy_policy(vol).unwrap(), 2, false, S)
        .unwrap();
    let mut files = Vec::new();
    for n in 0..FILES {
        let name = std::format!("r{n}");
        let f = pool
            .create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::File, ROOT, S)
            .unwrap();
        pool.write(vol, f, 0, &[0x80 | n; BLOCK], S).unwrap();
        if n % 10 == 9 {
            pool.commit(S).unwrap();
        }
        files.push(f);
    }
    pool.commit(S).unwrap();
    for &f in &files {
        let ptr = pool.file_reference(vol, f, 0).unwrap().unwrap().0;
        let replicas = copies(&pool, &ptr);
        assert_eq!(replicas.len(), 2);
        for at in replicas {
            disk.borrow_mut().corrupt(at * PAGE, &[1]);
        }
    }
    let commit = pool.last_commit();
    let mut worker = RepairWorker::default();
    let mut buf = [0; BLOCK];
    let mut proofs = 0;
    loop {
        for &f in &files {
            assert!(pool.read(vol, f, 0, &mut buf).is_err());
        }
        if pool.repair_status().pending == 0 {
            break;
        }
        assert!(proofs < 2 * 2 * usize::from(FILES), "queue never drained");
        proofs += 1;
        let outcome = (0..1000)
            .map(|_| worker.step(&mut pool, 64))
            .find(|p| *p != Ok(RepairProgress::Checking));
        assert_eq!(outcome, Some(Ok(RepairProgress::NoSource)));
    }
    // Nothing was certified or published. Coverage stays incomplete.
    assert!(pool.repair_status().needs_rescan);
    assert_eq!(pool.last_commit(), commit);
    assert!(!pool.is_failed());
    // A commit keeps them refused. Only a finished scrub retries them.
    pool.write(vol, files[0], 0, &[0x7f; BLOCK], S).unwrap();
    pool.commit(S).unwrap();
    for &f in &files[1..] {
        assert!(pool.read(vol, f, 0, &mut buf).is_err());
    }
    assert_eq!(pool.repair_status().pending, 0);
    pool.store.repairs.retry_refused();
    for &f in &files[1..] {
        assert!(pool.read(vol, f, 0, &mut buf).is_err());
    }
    assert!(pool.repair_status().pending > 0);
}
