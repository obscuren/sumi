//! A retired replica can only be replaced through a new live logical pointer.
use super::*;
mod capped;
mod emergency;
use crate::{
    SnapshotKind, SnapshotRequest,
    format::{
        BlockPtr,
        ledger::{Device, Exclusion, Ledger, Reason},
    },
    pool::written_root,
    ring::{RING_SLOTS, recent_pos, slot_block},
    sim::{
        Attempt::{Flush, Read, Write},
        Step,
    },
};

const BLOCKS: u64 = MIN_POOL_BYTES / PAGE;

fn retired(mut job: Job) -> Job {
    let device = Device {
        pool: opts(0).pool_uuid,
        device: opts(0).device_uuid,
        blocks: BLOCKS,
    };
    let ledger = Ledger {
        generation: 2,
        exclusions: std::vec![Exclusion {
            start: job.target / PAGE,
            blocks: 1,
            incident: 7,
            occurrences: 2,
            reason: Reason::Checksum,
        }],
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
    job
}

fn pointer(job: &mut Job) -> BlockPtr {
    job.pool
        .file_reference(job.vol, job.file, 0)
        .unwrap()
        .unwrap()
        .0
}

fn slot(off: u64) -> bool {
    (0..2).any(|copy| {
        (slot_block(BLOCKS, copy, 0)..=slot_block(BLOCKS, copy, RING_SLOTS - 1))
            .contains(&(off / PAGE))
    })
}

fn assert_publication_order(ops: &[Attempt], next: u64, source: u64, locations: [u64; 2]) {
    let begin = ops
        .iter()
        .position(|op| matches!(op, Write(off, _) if slot(*off)))
        .unwrap();
    let (staging, publication) = ops.split_at(begin);
    let first = staging
        .iter()
        .position(|op| matches!(op, Write(..)))
        .unwrap();
    assert!(staging[..first].contains(&Read(source, BLOCK)));
    let flushed = staging.iter().rposition(|op| *op == Flush).unwrap();
    for at in locations {
        assert!(staging[..flushed].contains(&Write(at, BLOCK)));
    }
    // Both data stripes and every staged metadata block need independent
    // raw readback after the data flush, before the first slot write.
    for op in &staging[..flushed] {
        if let Write(off, len) = *op {
            assert!(
                staging[flushed + 1..].contains(&Read(off, len)),
                "missing readback for {off}"
            );
        }
    }
    reads_only(&staging[flushed + 1..]);
    let end = publication.iter().rposition(|op| *op == Flush).unwrap();
    for copy in 0..2 {
        let off = slot_block(BLOCKS, copy, recent_pos(next)) * PAGE;
        assert!(publication[..end].contains(&Write(off, BLOCK)));
    }
}

fn assert_view(mut disk: SimDisk, job: &Job, commit: u64, expected: BlockPtr) {
    let mut p = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
    assert_eq!(p.last_commit(), commit);
    assert_eq!(
        p.file_reference(job.vol, job.file, 0),
        Ok(Some((expected, 1)))
    );
    let mut bytes = [0; BLOCK];
    assert_eq!(p.read(job.vol, job.file, 0, &mut bytes), Ok(BLOCK));
    assert_eq!(bytes, CONTENT);
    assert!(p.store.chunks().excluded(job.target / PAGE, 1));
    let report = p.check().unwrap();
    assert!(report.damaged.is_empty(), "{report:?}");
    assert_eq!((report.doubly_used, report.leaked), (0, 0));
    assert_eq!(report.free_recorded, report.free_recomputed);
    assert!(
        report
            .replica_faults
            .iter()
            .any(|f| f.fault.physical == job.target / PAGE)
    );
}

#[test]
fn flushed_replacement_publishes_all_copies_without_changing_the_previous_root() {
    let mut job = retired(queued());
    let old = pointer(&mut job);
    let prior = job.pool.last_commit();
    let stat = job.pool.stat(job.vol, job.file).unwrap();
    let damaged = job.durable(job.target);
    let mut replay = SimDisk::from_image(job.disk.borrow().image().to_vec());
    job.disk.borrow_mut().start_trace();

    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Relocated));
    let next = job.pool.last_commit();
    assert_eq!(next, prior + 1);
    let new = pointer(&mut job);
    assert_ne!(new.addr, old.addr);
    assert_eq!(new.birth, next);
    assert_eq!((new.blocks, new.checksum), (old.blocks, old.checksum));
    assert_eq!(job.pool.stat(job.vol, job.file), Ok(stat));
    assert!(job.pool.store.space().wipes(old.addr));
    assert_eq!(
        job.pool.store.space().pending().get(&(next, old.addr)),
        Some(&old.blocks)
    );
    let locations = copies(&job.pool, &new);
    let pair: [u64; 2] = locations.try_into().unwrap();
    let offsets = pair.map(|at| at * PAGE);
    assert_ne!(offsets[0], offsets[1]);
    for at in offsets {
        assert_eq!(job.durable(at), CONTENT);
    }
    assert_publication_order(&ops, next, job.source, offsets);
    // Even the free holes on the unaffected twin's stripe stay retired.
    let map = job.pool.store.chunks();
    let cb = map.chunk_blocks();
    for &start in map.get(old.addr / cb).unwrap().used_stripes() {
        for op in &ops {
            if let Write(off, len) = *op {
                assert!(off + len as u64 <= start * PAGE || off >= (start + cb) * PAGE);
            }
        }
    }
    assert_eq!(job.durable(job.target), damaged);
    assert_eq!(job.durable(job.source), CONTENT);
    let mut published = job.disk.borrow_mut();
    let mut earlier = Pool::open_at(&mut *published, prior, Mode::ReadOnly).unwrap();
    assert_eq!(
        earlier.file_reference(job.vol, job.file, 0),
        Ok(Some((old, 1)))
    );
    assert_eq!(
        copies(&earlier, &old),
        [job.target / PAGE, job.source / PAGE]
    );
    let mut bytes = [0; BLOCK];
    assert_eq!(earlier.read(job.vol, job.file, 0, &mut bytes), Ok(BLOCK));
    assert_eq!(bytes, CONTENT);
    let trace = published.take_trace();
    drop(published);

    // Cut at the data flush, then tear or persist just the first slot.
    // The alternate ring copy and final flush have not happened yet.
    let publish = trace
        .iter()
        .position(|op| matches!(op, Step::Write { off, .. } if slot(*off)))
        .unwrap();
    for step in &trace[..publish] {
        replay.replay(step);
    }
    assert_view(replay.power_cut(&mut Rng::new(1)), &job, prior, old);
    replay.replay(&trace[publish]);
    assert_view(replay.cut_single_write(0x55), &job, prior, old);
    assert_view(replay.cut_single_write(0xff), &job, next, new);
    for step in &trace[publish + 1..] {
        replay.replay(step);
    }
    assert_view(replay.power_cut(&mut Rng::new(2)), &job, next, new);
}

#[test]
fn losing_either_destination_or_its_new_parent_prevents_slot_publication() {
    let targets = {
        let mut sample = retired(queued());
        assert_eq!(sample.finish().0, Ok(RepairProgress::Relocated));
        let new = pointer(&mut sample);
        let root = written_root(&sample.pool.pool_tree).unwrap();
        let mut blocks = copies(&sample.pool, &new);
        blocks.extend(copies(&sample.pool, &root));
        blocks
    };
    assert_eq!(targets.len(), 4);
    for block in targets {
        let mut job = retired(queued());
        let prior = job.pool.last_commit();
        let old = pointer(&mut job);
        let at = block * PAGE;
        job.disk.borrow_mut().lose_next_write_at = Some(at);
        let (progress, ops) = job.finish();
        assert!(progress.is_err() && job.pool.is_failed(), "{progress:?}");
        let write = ops.iter().position(|op| *op == Write(at, BLOCK)).unwrap();
        let flush = ops[write..].iter().position(|op| *op == Flush).unwrap() + write;
        assert!(ops[flush + 1..].contains(&Read(at, BLOCK)));
        assert!(
            !ops.iter()
                .any(|op| matches!(op, Write(off, _) if slot(*off)))
        );
        assert_eq!(job.durable(job.source), CONTENT);
        let restart = job.disk.borrow().power_cut(&mut Rng::new(3));
        assert_view(restart, &job, prior, old);
    }
}

#[test]
fn live_relocation_leaves_the_clone_and_pinned_snapshot_on_the_old_mapping() {
    relocate_shared(false)
}

#[test]
fn quota_refusal_preserves_both_holders_and_attempts_no_writes() {
    relocate_shared(true)
}

fn relocate_shared(limited: bool) {
    let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
    let mut pool = Pool::format(
        Shared {
            disk: disk.clone(),
            writer: true,
        },
        &opts(0),
    )
    .unwrap();
    let vol = pool
        .create_volume("home", [3; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let file = pool
        .create(vol, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    let home = pool.vol_mut(vol).unwrap();
    home.room.copies = 2;
    home.room.policy_generation += 1;
    home.dirty = true;
    pool.commit(S).unwrap();
    pool.write(vol, file, 0, &CONTENT, 2 * S).unwrap();
    pool.commit(2 * S).unwrap();
    let clone = pool
        .clone_file(vol, file, ROOT_OBJ, b"copy", ROOT, 3 * S)
        .unwrap();
    let saved = pool
        .create_snapshot_set(
            SnapshotRequest {
                members: &[vol],
                principal: 501,
                set: [10; 16],
                kind: SnapshotKind::Manual,
                utc_ns: Some(4 * S),
                bucket: 0,
                label: b"",
            },
            4 * S,
            || Ok([11; 16]),
        )
        .unwrap()
        .members[0];
    if limited {
        let limit = pool
            .volume_usage(vol, pool.last_commit())
            .unwrap()
            .charged();
        assert_ne!(limit, 0);
        pool.set_limits(
            vol,
            crate::quota::Limits {
                limit,
                ..Default::default()
            },
            5 * S,
        )
        .unwrap();
    }
    let (old, count) = pool.file_reference(vol, file, 0).unwrap().unwrap();
    assert_eq!(count, 2);
    let [a, b]: [u64; 2] = copies(&pool, &old).try_into().unwrap();
    let target = a * PAGE;
    disk.borrow_mut().corrupt(target, &[1]);
    let mut job = retired(Job {
        disk,
        pool,
        worker: RepairWorker::default(),
        vol,
        file,
        target,
        source: b * PAGE,
    });
    let reader = job.pool.open_snapshot(saved).unwrap();
    let earlier = job.pool.last_commit();
    if limited {
        let (progress, ops) = job.finish();
        assert_eq!(progress, Ok(RepairProgress::Blocked));
        reads_only(&ops);
        assert!(!job.pool.is_failed());
        assert_eq!(job.pool.last_commit(), earlier);
        assert_eq!(job.pool.file_reference(vol, file, 0), Ok(Some((old, 2))));
        assert_eq!(job.pool.file_reference(vol, clone, 0), Ok(Some((old, 2))));
        return;
    }
    assert_eq!(job.finish().0, Ok(RepairProgress::Relocated));
    assert_ne!(pointer(&mut job).addr, old.addr);
    assert_eq!(job.pool.file_reference(vol, clone, 0), Ok(Some((old, 1))));
    let mut bytes = [0; BLOCK];
    assert_eq!(
        job.pool.snapshot_read(&reader, file, 0, &mut bytes),
        Ok(BLOCK)
    );
    assert_eq!(bytes, CONTENT);
    let mut current = Pool::open(job.pool.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(current.file_reference(vol, clone, 0), Ok(Some((old, 1))));
    assert_eq!(copies(&current, &old), [a, b]);
    let mut previous = Pool::open_at(current.into_disk(), earlier, Mode::ReadOnly).unwrap();
    assert_eq!(previous.file_reference(vol, file, 0), Ok(Some((old, 2))));
    assert_eq!(previous.file_reference(vol, clone, 0), Ok(Some((old, 2))));
}

#[test]
fn an_acknowledged_but_lost_slot_stops_relocation_before_release() {
    for copy in 0..2 {
        let mut job = retired(queued());
        let next = job.pool.last_commit() + 1;
        let lost = slot_block(BLOCKS, copy, recent_pos(next)) * PAGE;
        let kept = slot_block(BLOCKS, 1 - copy, recent_pos(next)) * PAGE;
        job.disk.borrow_mut().lose_next_write_at = Some(lost);
        let (progress, ops) = job.finish();
        assert!(progress.is_err() && job.pool.is_failed(), "{progress:?}");
        let boundary = ops.iter().position(|op| *op == Write(lost, BLOCK)).unwrap();
        let flush = ops[boundary..].iter().position(|op| *op == Flush).unwrap() + boundary;
        assert!(ops[flush + 1..].contains(&Read(lost, BLOCK)));
        reads_only(&ops[flush + 1..]);
        assert!(ops[..flush].contains(&Write(kept, BLOCK)));
        assert_eq!(job.durable(job.source), CONTENT);
        // The surviving slot is real. Only reopen decides which publication landed.
        let mut disk = job.disk.borrow().power_cut(&mut Rng::new(4));
        let mut pool = Pool::open(&mut disk, Mode::ReadOnly).unwrap();
        assert_eq!(pool.last_commit(), next);
        let mut buf = [0; BLOCK];
        assert_eq!(pool.read(job.vol, job.file, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, CONTENT);
    }
}
