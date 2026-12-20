use super::*;
mod delta;
use crate::{
    protection::{ConversionProgress as P, ConversionWorker},
    quota::Limits,
};

fn capped(convert: bool, reserve: u64) -> Job {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let v = job.vol;
    let pool = &mut job.pool;
    // Enough leaves that a full-tree accounting walk is distinguishable
    // from the single path needed for the replacement.
    for i in 1..160 {
        pool.write(v, job.file, 2 * i * PAGE, &CONTENT, S).unwrap();
        if i % 8 == 7 {
            pool.commit(S).unwrap();
        }
    }
    pool.set_limits(
        v,
        Limits {
            // Exercise a reservation even without an upper limit.
            limit: if reserve != 0 && convert {
                0
            } else {
                768 * PAGE
            },
            reserve,
            warning: 0,
        },
        S,
    )
    .unwrap();
    if convert {
        pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 1, true, S)
            .unwrap();
        let preview = pool.preview_conversion(v).unwrap();
        pool.start_conversion(v, &preview, [19; 16], true, S)
            .unwrap();
        job
    } else {
        job.disk.borrow_mut().corrupt(job.target, &[1]);
        retired(job)
    }
}

fn one_path_per_turn(convert: bool, reserve: u64) {
    let mut job = capped(convert, reserve);
    job.disk.borrow_mut().start_attempts();
    let before = job.pool.measure(job.vol).unwrap();
    let pages = job.disk.borrow_mut().take_attempts();
    assert!(pages.len() > 6);
    let count = |ops: &[Attempt]| pages.iter().filter(|op| ops.contains(op)).count();
    let mut worker = ConversionWorker::default();
    for _ in 0..10000 {
        job.disk.borrow_mut().start_attempts();
        let done = if convert {
            match worker.step(&mut job.pool, job.vol, 1).unwrap() {
                P::Checking => false,
                P::Converted(_) => true,
                other => panic!("unexpected conversion outcome {other:?}"),
            }
        } else {
            match job.worker.step(&mut job.pool, 1).unwrap() {
                RepairProgress::Checking => false,
                RepairProgress::Relocated => true,
                other => panic!("unexpected evacuation outcome {other:?}"),
            }
        };
        let ops = job.disk.borrow_mut().take_attempts();
        assert!(
            count(&ops) <= 3,
            "{} of {} live pages read in one turn, published={done}",
            count(&ops),
            pages.len()
        );
        if !done {
            reads_only(&ops);
            continue;
        }
        assert!(
            ops.contains(&Read(job.source, BLOCK)),
            "the writer must verify a fresh source"
        );
        let after = job.pool.measure(job.vol).unwrap();
        assert_eq!(
            before.charged() - after.charged(),
            u64::from(convert) * PAGE
        );
        let expected = reserve.saturating_sub(after.charged());
        let published = job.pool.last_commit();
        assert_eq!(job.pool.capacity(published).unwrap().guarantees, expected);
        let mut reopened = Pool::open(job.pool.into_disk(), Mode::ReadWrite).unwrap();
        assert_eq!(reopened.capacity(published).unwrap().guarantees, expected);
        return;
    }
    panic!("worker stalled");
}

#[test]
fn capped_conversion_spreads_quota_reads() {
    one_path_per_turn(true, 0);
}
#[test]
fn capped_evacuation_spreads_quota_reads() {
    one_path_per_turn(false, 0);
}
#[test]
fn reservation_updates_match_reopen_without_another_walk() {
    for convert in [false, true] {
        one_path_per_turn(convert, 532 * PAGE);
    }
}

#[test]
fn charge_cannot_authorize_another_mapping_even_at_the_same_cost() {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let (pool, v, file) = (&mut job.pool, job.vol, job.file);
    pool.write(v, file, 2 * PAGE, &CONTENT, S).unwrap();
    pool.commit(S).unwrap();
    pool.set_limits(
        v,
        Limits {
            limit: 32 * PAGE,
            ..Limits::default()
        },
        S,
    )
    .unwrap();
    let before = pool.last_commit();
    let prior = pool.measure(v).unwrap().charged();
    let first = pool.file_reference(v, file, 0).unwrap().unwrap().0;
    let second = pool.file_reference(v, file, 2 * PAGE).unwrap().unwrap().0;
    let kind = pool.data_kind(v).unwrap();
    job.disk.borrow_mut().start_attempts();
    let mut view = pool.repair_read_view().unwrap();
    let proof = crate::check::finish(view.project_charge(v, prior, |trial| {
        trial.replace_extent(v, file, 0, first, kind, &CONTENT)?;
        Ok(())
    }))
    .unwrap();
    for charge in [None, Some(proof)] {
        assert_eq!(
            pool.publish_verified(None, charge, |trial| {
                let to = trial.replace_extent(v, file, 2 * PAGE, second, kind, &CONTENT)?;
                Ok(Some((to, CONTENT.to_vec())))
            }),
            Err(Error::Busy)
        );
    }
    reads_only(&job.disk.borrow_mut().take_attempts());
    assert_eq!(pool.last_commit(), before);
    assert_eq!(pool.file_reference(v, file, 0), Ok(Some((first, 1))));
    assert_eq!(
        pool.file_reference(v, file, 2 * PAGE),
        Ok(Some((second, 1)))
    );
}

#[test]
fn metadata_maintenance_preserves_an_unrelated_promise_without_recounting() {
    let mut job = capped(true, 532 * PAGE);
    let pool = &mut job.pool;
    let other = pool
        .create_volume("other", [11; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    pool.commit(S).unwrap();
    let promised = pool.capacity(pool.last_commit()).unwrap().guarantees;
    assert!(promised > 0);
    job.disk.borrow_mut().start_attempts();
    pool.measure(job.vol).unwrap();
    let pages = job.disk.borrow_mut().take_attempts();
    assert!(pages.len() > 6);
    job.disk.borrow_mut().start_attempts();
    pool.set_copy_policy(other, pool.copy_policy(other).unwrap(), 2, false, S)
        .unwrap();
    let ops = job.disk.borrow_mut().take_attempts();
    assert!(ops.iter().any(|op| matches!(op, Write(..))));
    assert!(pages.iter().all(|page| !ops.contains(page)));
    assert_eq!(
        pool.capacity(pool.last_commit()).unwrap().guarantees,
        promised
    );
}

#[test]
fn a_reader_only_preflight_fault_fences_clean_evidence_and_blocks_the_writer() {
    // The writer can read this replica. Only the first preflight read
    // through the suspended read-only handle fails.
    #[derive(Clone)]
    struct Once(Shared, u64, Rc<std::cell::Cell<bool>>);
    impl Disk for Once {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
            if !self.0.writer && off == self.1 && !self.2.replace(true) {
                return Err(DiskError::Io);
            }
            self.0.read(off, buf)
        }
        fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
            self.0.write(off, buf)
        }
        fn flush(&mut self) -> Result<(), DiskError> {
            self.0.flush()
        }
    }
    for reserve in [0, 532 * PAGE] {
        let job = capped(true, reserve);
        let hit = Rc::new(std::cell::Cell::new(false));
        let disk = Once(job.pool.into_disk(), job.source, hit.clone());
        let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
        let before = pool.last_commit();
        let epoch = pool.store.repairs.epoch();
        let mut worker = ConversionWorker::default();
        job.disk.borrow_mut().start_attempts();
        let stop = (0..10000)
            .map(|_| worker.step(&mut pool, job.vol, 1).unwrap())
            .find(|p| *p != P::Checking);
        assert!(hit.get());
        assert_eq!(stop, Some(P::Blocked));
        reads_only(&job.disk.borrow_mut().take_attempts());
        assert_eq!(pool.last_commit(), before);
        assert!(pool.store.repairs.epoch() > epoch);
        let found = pool.store.repairs.front().unwrap().finding;
        assert_eq!(found.fault.physical * PAGE, job.source);
        assert_eq!(found.file.unwrap().object, job.file);
        let mut buf = [0; BLOCK];
        pool.disk_mut().read(job.source, &mut buf).unwrap();
        assert_eq!(buf, CONTENT);
    }
}
