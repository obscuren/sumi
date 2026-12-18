//! No ordinary DATA room remains. Both service copies and all their
//! replacement metadata must fit in the reserved tail or nothing changes.
use super::*;
use crate::{
    allocator::Purpose,
    chunks::{ChunkKind, DATA_TAIL},
};

fn pressured(blocked_stripe: Option<u64>) -> Job {
    pressure(queued(), blocked_stripe)
}

fn pressure(mut job: Job, blocked_stripe: Option<u64>) -> Job {
    let map = job.pool.store.chunks();
    let cb = map.chunk_blocks();
    let base = BLOCKS - DATA_TAIL - 4 * cb;
    assert_eq!(map.data_region().1, base);
    let mut ranges = map.free_extents();
    let target = job.target / PAGE;
    ranges.push((target, target + 1));
    if let Some(stripe) = blocked_stripe {
        // One blocked position at the far end of a required stripe
        // prevents reserving the entire replacement.
        let end = base + (stripe + 1) * cb;
        ranges.push((end - 1, end));
    }
    ranges.sort_unstable();
    let ledger = Ledger {
        generation: ranges.len() as u64 + 1,
        exclusions: ranges
            .into_iter()
            .enumerate()
            .map(|(i, (start, end))| Exclusion {
                start,
                blocks: end - start,
                incident: i as u64 + 1,
                occurrences: 2,
                reason: Reason::Checksum,
            })
            .collect(),
    };
    let device = Device {
        pool: opts(0).pool_uuid,
        device: opts(0).device_uuid,
        blocks: BLOCKS,
    };
    let mut disk = job.pool.into_disk();
    for at in device.pages().unwrap() {
        disk.write(at * PAGE, &ledger.encode(device, at).unwrap())
            .unwrap();
        disk.flush().unwrap();
    }
    job.disk.borrow_mut().start_attempts();
    job.pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    let mut read = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, CONTENT);
    reads_only(&job.disk.borrow_mut().take_attempts());
    assert_eq!(job.pool.repair_status().pending, 1);
    let old = pointer(&mut job);
    let map = job.pool.store.chunks();
    assert!(map.retired(old.addr / cb));
    assert!(map.free_extents().is_empty());
    assert_eq!(map.place(ChunkKind::DataDup), Err(Error::NoSpace));
    assert_unclaimed(&mut job);
    job
}

fn assert_unclaimed(job: &mut Job) {
    let map = job.pool.store.chunks();
    assert!(!map.iter().any(|c| map.is_claim(c)));
    let capacity = job.pool.capacity(job.pool.last_commit()).unwrap();
    assert_eq!(capacity.emergency_claimed, 0);
}

fn assert_claims(job: &mut Job, old: BlockPtr, new: BlockPtr) {
    let pool = &mut job.pool;
    let space = pool.store.space();
    let map = space.chunks();
    let cb = map.chunk_blocks();
    let base = BLOCKS - DATA_TAIL - 4 * cb;
    assert!(map.retired(old.addr / cb));
    assert!(space.wipes(old.addr));
    assert_eq!(
        space.pending().get(&(new.birth, old.addr)),
        Some(&old.blocks)
    );
    assert_eq!(map.iter().filter(|c| map.is_claim(c)).count(), 2);
    let data = map.get(new.addr / cb).unwrap();
    assert!(map.claimed(data.index));
    assert_eq!(data.kind, ChunkKind::DataDup);
    assert_eq!(data.stripes, [base, base + 2 * cb]);
    let meta = map
        .iter()
        .find(|c| c.kind == ChunkKind::Meta && map.is_claim(c))
        .unwrap();
    assert_eq!(meta.stripes, [base + cb, base + 3 * cb]);
    assert!(space.bitmap(meta.index).unwrap().iter().any(|&b| b != 0));
    // The only ordinary free positions are in the original SYSTEM and
    // META pairs. Count actual bitmap holes independently of the allocator.
    let mut free = 0u64;
    let mut ordinary = space.clone();
    for c in map
        .iter()
        .filter(|c| c.stripes[0] < base && matches!(c.kind, ChunkKind::System | ChunkKind::Meta))
    {
        let holes = space
            .bitmap(c.index)
            .unwrap()
            .iter()
            .map(|b| u64::from(b.count_zeros()))
            .sum::<u64>();
        free += holes;
        if c.kind == ChunkKind::Meta {
            for _ in 0..holes {
                let at = ordinary
                    .alloc(ChunkKind::Meta, 1, Purpose::Freeing)
                    .unwrap();
                assert!(!map.claimed(at / cb));
            }
        }
    }
    for kind in [ChunkKind::DataDup, ChunkKind::Meta] {
        assert_eq!(
            ordinary.alloc(kind, 1, Purpose::Freeing),
            Err(Error::NoSpace)
        );
    }
    assert_eq!(space.free_blocks(), free);
    let capacity = pool.capacity(pool.last_commit()).unwrap();
    assert_eq!(capacity.available, free * 2 * PAGE);
    assert_eq!(capacity.emergency_claimed, 4 * cb * PAGE);
    let report = pool.check().unwrap();
    assert_eq!((report.doubly_used, report.leaked), (0, 0));
    assert_eq!((report.free_recorded, report.free_recomputed), (free, free));
    assert!(report.damaged.is_empty(), "{report:?}");
    assert!(
        report
            .replica_faults
            .iter()
            .any(|f| f.fault.physical == job.target / PAGE)
    );
}

fn restart(mut job: Job) -> Job {
    let disk = job.pool.into_disk();
    let restart = job.disk.borrow().power_cut(&mut Rng::new(73));
    *job.disk.borrow_mut() = restart;
    job.disk.borrow_mut().start_attempts();
    job.pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    job.worker = RepairWorker::default();
    job
}

#[test]
fn emergency_claims_persist_without_lending_their_unused_positions() {
    let mut job = pressured(None);
    let old = pointer(&mut job);
    let prior = job.pool.last_commit();
    let damaged = job.durable(job.target);
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Relocated));
    assert_eq!(job.pool.last_commit(), prior + 1);
    let new = pointer(&mut job);
    assert_ne!(old.addr, new.addr);
    assert_eq!(
        (new.birth, new.checksum, new.blocks),
        (prior + 1, old.checksum, old.blocks)
    );
    let pair: [u64; 2] = copies(&job.pool, &new).try_into().unwrap();
    let offsets = pair.map(|at| at * PAGE);
    assert_publication_order(&ops, new.birth, job.source, offsets);
    for at in offsets {
        assert_eq!(job.durable(at), CONTENT);
    }
    // Existing SYSTEM nodes may be replaced to publish the new chunk
    // tree. No ordinary data or metadata stripe may fund this operation.
    let map = job.pool.store.chunks();
    let cb = map.chunk_blocks();
    for op in ops {
        if let Write(off, len) = op
            && !slot(off)
        {
            assert!(map.iter().any(|c| {
                (c.kind == ChunkKind::System || map.is_claim(c))
                    && c.used_stripes()
                        .iter()
                        .any(|&a| a * PAGE <= off && off + len as u64 <= (a + cb) * PAGE)
            }));
        }
    }
    assert_claims(&mut job, old, new);
    let mut job = restart(job);
    assert_eq!(pointer(&mut job), new);
    assert_claims(&mut job, old, new);
    assert_eq!(job.durable(job.target), damaged);
    assert_eq!(job.durable(job.source), CONTENT);
    let mut earlier = Pool::open_at(job.pool.into_disk(), prior, Mode::ReadOnly).unwrap();
    assert_eq!(
        earlier.file_reference(job.vol, job.file, 0),
        Ok(Some((old, 1)))
    );
    let mut read = [0; BLOCK];
    assert_eq!(earlier.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, CONTENT);
    reads_only(&job.disk.borrow_mut().take_attempts());
}

#[test]
fn a_partial_emergency_pair_blocks_before_either_copy_is_written() {
    for stripe in 0..4 {
        let mut job = pressured(Some(stripe));
        let old = pointer(&mut job);
        let prior = job.pool.last_commit();
        let free = job.pool.store.free_blocks();
        let damaged = job.durable(job.target);
        let (progress, ops) = job.finish();
        assert_eq!(progress, Ok(RepairProgress::Blocked));
        reads_only(&ops);
        assert!(job.pool.repair_status().needs_rescan);
        assert!(!job.pool.is_failed());
        assert_eq!(job.pool.last_commit(), prior);
        assert_eq!(pointer(&mut job), old);
        assert_eq!(job.pool.store.free_blocks(), free);
        assert_unclaimed(&mut job);
        assert_eq!(job.durable(job.target), damaged);
        assert_eq!(job.durable(job.source), CONTENT);
    }
}

#[test]
fn a_dropped_emergency_copy_leaves_no_claim_and_retry_rechecks_both_stripes() {
    dropped_copy(pressured(None));
}

#[test]
fn capped_emergency_rechecks_charge_and_retries_after_a_lost_copy() {
    let mut job = queued();
    job.pool
        .set_limits(
            job.vol,
            crate::quota::Limits {
                limit: 32 * PAGE,
                ..Default::default()
            },
            S,
        )
        .unwrap();
    dropped_copy(pressure(job, None));
}

fn dropped_copy(mut job: Job) {
    let old = pointer(&mut job);
    let prior = job.pool.last_commit();
    let cb = job.pool.store.chunks().chunk_blocks();
    // Fresh DATA claims have no previous allocations.
    let second = (BLOCKS - DATA_TAIL - 2 * cb) * PAGE;
    job.disk.borrow_mut().lose_next_write_at = Some(second);
    let (progress, ops) = job.finish();
    assert!(progress.is_err() && job.pool.is_failed(), "{progress:?}");
    assert!(ops.contains(&Write(second, BLOCK)));
    assert!(!ops.iter().any(|op| matches!(op,Write(off,_) if slot(*off))));
    assert_eq!(job.durable(job.source), CONTENT);

    let mut job = restart(job);
    assert_eq!(job.pool.last_commit(), prior);
    assert_eq!(pointer(&mut job), old);
    assert_unclaimed(&mut job);
    let mut read = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, CONTENT);
    reads_only(&job.disk.borrow_mut().take_attempts());
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Relocated));
    let new = pointer(&mut job);
    let pair: [u64; 2] = copies(&job.pool, &new).try_into().unwrap();
    assert_publication_order(&ops, prior + 1, job.source, pair.map(|at| at * PAGE));
    assert_claims(&mut job, old, new);
}

#[test]
fn rewind_drops_only_the_new_claim_and_a_fresh_evacuation_rechecks_the_ledger() {
    let mut job = pressured(None);
    let old = pointer(&mut job);
    let prior = job.pool.last_commit();
    let damaged = job.durable(job.target);
    assert_eq!(job.finish().0, Ok(RepairProgress::Relocated));
    let new = pointer(&mut job);
    assert_claims(&mut job, old, new);
    job.disk.borrow_mut().start_attempts();
    job.pool = Pool::open_at(job.pool.into_disk(), prior, Mode::ReadWrite).unwrap();
    let ops = job.disk.borrow_mut().take_attempts();
    assert!(ops.contains(&Flush));
    for op in ops {
        if let Write(off, _) = op {
            assert!(slot(off));
        }
    }
    let mut job = restart(job);
    assert_eq!(pointer(&mut job), old);
    assert_unclaimed(&mut job);
    assert!(job.pool.store.chunks().excluded(job.target / PAGE, 1));
    let mut read = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, CONTENT);
    reads_only(&job.disk.borrow_mut().take_attempts());
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Relocated));
    let fresh = pointer(&mut job);
    let pair: [u64; 2] = copies(&job.pool, &fresh).try_into().unwrap();
    assert_publication_order(
        &ops,
        job.pool.last_commit(),
        job.source,
        pair.map(|at| at * PAGE),
    );
    assert_claims(&mut job, old, fresh);
    assert_eq!(job.durable(job.target), damaged);
}
