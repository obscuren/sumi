//! Exercise durable progress through the public worker and check the
//! independent physical mappings in live, saved and retained trees.
use super::*;
use crate::{
    SnapshotKind, SnapshotRequest,
    format::BlockPtr,
    protection::{Conversion, ConversionAction, ConversionProgress as P, ConversionWorker},
    quota::Limits,
};

pub(super) fn fresh(copies: u8) -> (Pool<Shared>, VolId, ObjId) {
    let device = Shared {
        disk: Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES))),
        writer: true,
    };
    let mut pool = Pool::format(device, &opts(0)).unwrap();
    let v = pool
        .create_volume("data", [1; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    if copies == 2 {
        pool.commit(S).unwrap();
        pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 2, false, S)
            .unwrap();
    }
    let file = pool
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    pool.write(v, file, 0, &CONTENT, S).unwrap();
    pool.commit(S).unwrap();
    (pool, v, file)
}

fn start(pool: &mut Pool<Shared>, v: VolId, target: u8) -> Conversion {
    let policy = pool.copy_policy(v).unwrap();
    pool.set_copy_policy(v, policy, target, target == 1, S)
        .unwrap();
    let plan = pool.preview_conversion(v).unwrap();
    pool.start_conversion(v, &plan, [6; 16], target == 1, S)
        .unwrap()
}

fn after_one(initial: Conversion, object: ObjId) -> Conversion {
    Conversion {
        object,
        extents: 1,
        bytes: PAGE,
        ..initial
    }
}

fn step(worker: &mut ConversionWorker, pool: &mut Pool<Shared>, v: VolId) -> P {
    let disk = pool.disk_mut().disk.clone();
    for _ in 0..500 {
        disk.borrow_mut().start_attempts();
        let progress = worker.step(pool, v, 16).unwrap();
        let ops = disk.borrow_mut().take_attempts();
        if !matches!(progress, P::Converted(_) | P::Complete) {
            reads_only(&ops);
        }
        if progress != P::Checking {
            return progress;
        }
    }
    panic!("conversion never left the proof phase");
}

fn reopen(pool: Pool<Shared>) -> Pool<Shared> {
    let device = pool.into_disk();
    let cut = device.disk.borrow().power_cut(&mut Rng::new(73));
    *device.disk.borrow_mut() = cut;
    Pool::open(device, Mode::ReadWrite).unwrap()
}

pub(super) fn pointer(pool: &mut Pool<Shared>, v: VolId, file: ObjId) -> BlockPtr {
    pool.file_reference(v, file, 0).unwrap().unwrap().0
}

#[test]
fn quota_steps_read_one_node_at_a_time_and_can_be_cancelled() {
    use core::{
        future::Future,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    let (mut pool, v, file) = fresh(2);
    // Force several leaves in both the live tree and the retained list.
    for i in 1..96 {
        pool.write(v, file, 2 * i * PAGE, &CONTENT, S).unwrap();
        if i % 8 == 7 {
            pool.commit(S).unwrap();
        }
    }
    let saved = pool
        .create_snapshot_set(
            SnapshotRequest {
                members: &[v],
                principal: 7,
                set: [4; 16],
                kind: SnapshotKind::Manual,
                label: b"",
                utc_ns: Some(S),
                bucket: 0,
            },
            S,
            || Ok([5; 16]),
        )
        .unwrap()
        .members[0];
    for i in 0..64 {
        pool.write(v, file, 2 * i * PAGE, &[17; BLOCK], S).unwrap();
        if i % 8 == 7 {
            pool.commit(S).unwrap();
        }
    }
    let commit = pool.last_commit();
    let disk = pool.disk_mut().disk.clone();
    disk.borrow_mut().start_attempts();
    let expected = pool.measure(v).unwrap();
    let baseline = disk.borrow_mut().take_attempts();
    reads_only(&baseline);
    assert!(baseline.len() > 8);
    assert_eq!(expected.logical, 191 * PAGE);
    assert!(expected.live > 96 * 2 * PAGE);
    assert!(expected.history > 64 * 2 * PAGE);
    assert_eq!(expected.unique[&saved.number], expected.history);

    // Cancel late in the scan, then retry from scratch. Every physical read
    // must reoccur in the same order, always outside the writable store.
    let mut cx = Context::from_waker(Waker::noop());
    for cancel in [true, false] {
        let mut view = pool.repair_read_view().unwrap();
        let mut task = pin!(view.measure_steps(v));
        let mut trace = Vec::new();
        for turn in 0..1000 {
            disk.borrow_mut().start_attempts();
            let result = task.as_mut().poll(&mut cx);
            let ops = disk.borrow_mut().take_attempts();
            // The first stripe of each metadata page is good in this image.
            assert!(ops.len() <= 1, "read {} pages in one poll", ops.len());
            trace.extend(ops);
            if cancel && trace.len() + 1 == baseline.len() {
                assert!(result.is_pending());
                break;
            }
            if let Poll::Ready(usage) = result {
                assert!(!cancel);
                assert_eq!(usage, Ok(expected.clone()));
                assert_eq!(trace, baseline);
                break;
            }
            assert!(turn < 999, "measurement stalled");
        }
        assert_eq!(pool.last_commit(), commit);
        assert!(baseline.starts_with(&trace));
    }
    assert_eq!(pool.volume_usage(v, commit), Ok(expected));

    // The full preflight must use the stepped measurement too. Other
    // proof polls can read more than one node, including a header pair.
    start(&mut pool, v, 1);
    let mut worker = ConversionWorker::default();
    for _ in 0..65536 {
        disk.borrow_mut().start_attempts();
        let progress = worker.step(&mut pool, v, 1).unwrap();
        let ops = disk.borrow_mut().take_attempts();
        if progress != P::Checking {
            assert!(matches!(progress, P::Converted(_)));
            return;
        }
        reads_only(&ops);
        assert!(ops.len() < baseline.len(), "unbounded quota poll");
    }
    panic!("worker never left the proof phase");
}

#[test]
fn shared_extent_converts_one_mapping_per_commit_in_both_directions() {
    for target in [1, 2] {
        let (mut pool, v, file) = fresh(3 - target);
        let clone = pool
            .clone_file(v, file, ROOT_OBJ, b"clone", ROOT, S)
            .unwrap();
        let old = pointer(&mut pool, v, file);
        let old_copies = copies(&pool, &old);
        assert_eq!(old_copies.len(), 3 - target as usize);
        assert_eq!(pool.file_reference(v, clone, 0), Ok(Some((old, 2))));
        let snapshot = pool
            .create_snapshot_set(
                SnapshotRequest {
                    members: &[v],
                    principal: 7,
                    set: [4; 16],
                    kind: SnapshotKind::Manual,
                    label: b"",
                    utc_ns: Some(S),
                    bucket: 0,
                },
                S,
                || Ok([5; 16]),
            )
            .unwrap()
            .members[0];
        let saved_root = pool.history.catalogue.rows[&(v.0, snapshot.number)].root;
        let reader = pool.open_snapshot(snapshot).unwrap();
        let stat = pool.stat(v, file).unwrap();
        let initial = start(&mut pool, v, target);
        let before = pool.last_commit();
        let mut worker = ConversionWorker::default();
        let first = after_one(initial, file);
        assert_eq!(step(&mut worker, &mut pool, v), P::Converted(first));
        let new = pointer(&mut pool, v, file);
        assert_ne!(new.addr, old.addr);
        assert_eq!(new.birth, before + 1);
        assert_eq!(new.checksum, old.checksum);
        assert_eq!(copies(&pool, &new).len(), target as usize);
        let mut buf = [0; BLOCK];
        assert_eq!(pool.snapshot_read(&reader, file, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, CONTENT);
        drop(reader);

        let mut pool = reopen(pool);
        assert_eq!(pool.last_commit(), before + 1);
        assert_eq!(pool.conversion(v), Ok(Some(first)));
        assert_eq!(pool.file_reference(v, file, 0), Ok(Some((new, 1))));
        assert_eq!(pool.file_reference(v, clone, 0), Ok(Some((old, 1))));
        let partial = pool.preview_conversion(v).unwrap();
        assert_eq!((partial.single, partial.duplicate), (PAGE, PAGE));
        assert_eq!(
            (partial.remaining_extents, partial.replacement_data),
            (1, PAGE * u64::from(target))
        );
        assert_eq!(partial.snapshot_held, old_copies.len() as u64 * PAGE);
        assert_eq!((partial.shared_data, partial.physical_data), (0, 3 * PAGE));
        let reader = pool.open_snapshot(snapshot).unwrap();
        let mut worker = ConversionWorker::default();
        let last = Conversion {
            object: clone,
            extents: 2,
            bytes: 2 * PAGE,
            ..initial
        };
        assert_eq!(step(&mut worker, &mut pool, v), P::Converted(last));
        assert_eq!(pool.conversion(v), Ok(Some(last)));
        let replaced = pointer(&mut pool, v, clone);
        assert_ne!(replaced.addr, old.addr);
        assert_eq!(replaced.birth, before + 2);
        assert_eq!(copies(&pool, &replaced).len(), target as usize);
        assert_eq!(pool.stat(v, file), Ok(stat));
        let end = pool.preview_conversion(v).unwrap();
        assert_eq!((end.remaining_extents, end.snapshot_held), (0, 0));
        assert_eq!(end.physical_data, 2 * PAGE * u64::from(target));
        assert_eq!(step(&mut worker, &mut pool, v), P::Complete);
        assert_eq!(
            pool.history.catalogue.rows[&(v.0, snapshot.number)].root,
            saved_root
        );
        for object in [file, clone] {
            buf.fill(0);
            assert_eq!(pool.snapshot_read(&reader, object, 0, &mut buf), Ok(BLOCK));
            assert_eq!(buf, CONTENT);
            buf.fill(0);
            assert_eq!(pool.read(v, object, 0, &mut buf), Ok(BLOCK));
            assert_eq!(buf, CONTENT);
        }
        drop(reader);
        let mut pool = reopen(pool);
        assert_eq!(pool.conversion(v), Ok(None));
        assert!(pool.check().unwrap().is_clean());
        let mut device = pool.into_disk();
        let held = crate::tests::pool::verify_with_history(&mut device);
        assert!(old_copies.iter().all(|block| held.contains(block)));
        let mut earlier = Pool::open_at(device, before, Mode::ReadOnly).unwrap();
        assert_eq!(earlier.conversion(v), Ok(Some(initial)));
        assert_eq!(earlier.file_reference(v, file, 0), Ok(Some((old, 2))));
        assert_eq!(earlier.file_reference(v, clone, 0), Ok(Some((old, 2))));
        assert_eq!(copies(&earlier, &old), old_copies);
    }
}

#[test]
fn quota_refusal_preserves_the_cut_and_progress_until_space_is_available() {
    let (mut pool, v, file) = fresh(1);
    let initial = start(&mut pool, v, 2);
    let original = pointer(&mut pool, v, file);
    let limit = pool.volume_usage(v, pool.last_commit()).unwrap().charged();
    pool.set_limits(
        v,
        Limits {
            limit,
            ..Limits::default()
        },
        S,
    )
    .unwrap();
    let before = pool.preview_conversion(v).unwrap();
    let mut worker = ConversionWorker::default();
    assert_eq!(step(&mut worker, &mut pool, v), P::NoSpace);
    assert_eq!(pool.preview_conversion(v).unwrap(), before);
    let mut pool = reopen(pool);
    assert_eq!(pool.conversion(v), Ok(Some(initial)));
    assert_eq!(pointer(&mut pool, v, file), original);
    assert_eq!(pool.preview_conversion(v), Ok(before));
    pool.set_limits(v, Limits::default(), S).unwrap();
    let next = after_one(initial, file);
    assert_eq!(step(&mut worker, &mut pool, v), P::Converted(next));
    assert_eq!(step(&mut worker, &mut pool, v), P::Complete);
    assert!(pool.check().unwrap().is_clean());
}

#[test]
fn missing_parent_during_a_suspended_conversion_prevents_publication() {
    use crate::ring::{recent_pos, slot_block};
    let (mut pool, v, _) = fresh(1);
    start(&mut pool, v, 2);
    let mut worker = ConversionWorker::default();
    assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Checking));
    let before = pool.last_commit();
    let disk = pool.disk_mut().disk.clone();
    for copy in 0..2 {
        let block = slot_block(MIN_POOL_BYTES / PAGE, copy, recent_pos(before));
        disk.borrow_mut().corrupt(block * PAGE, &[1]);
    }
    disk.borrow_mut().start_attempts();
    let outcome = (0..256)
        .map(|_| worker.step(&mut pool, v, 1))
        .find(|r| *r != Ok(P::Checking));
    assert_eq!(outcome, Some(Err(Error::ReadOnly)));
    assert!(pool.is_failed());
    assert_eq!(pool.last_commit(), before);
    reads_only(&disk.borrow_mut().take_attempts());
}

#[test]
fn holder_quota_or_session_changes_discard_a_volume_walk_before_reading() {
    for case in 0..3 {
        let (mut pool, v, file) = fresh(1);
        let initial = start(&mut pool, v, 2);
        let root = pool.vol(v).unwrap().disk_root;
        let mut worker = ConversionWorker::default();
        assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Checking));
        match case {
            0 => {
                pool.create_snapshot_set(
                    SnapshotRequest {
                        members: &[v],
                        principal: 7,
                        set: [4; 16],
                        kind: SnapshotKind::Manual,
                        label: b"",
                        utc_ns: Some(S),
                        bucket: 0,
                    },
                    S,
                    || Ok([5; 16]),
                )
                .unwrap();
            }
            1 => {
                let limit = pool.volume_usage(v, pool.last_commit()).unwrap().charged();
                pool.set_limits(
                    v,
                    Limits {
                        limit,
                        ..Limits::default()
                    },
                    S,
                )
                .unwrap();
            }
            _ => pool = reopen(pool),
        }
        assert_eq!(pool.vol(v).unwrap().disk_root, root);
        let disk = pool.disk_mut().disk.clone();
        disk.borrow_mut().start_attempts();
        assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Stale));
        assert!(disk.borrow_mut().take_attempts().is_empty());
        assert_eq!(pool.conversion(v), Ok(Some(initial)));
        let expected = if case == 1 {
            P::NoSpace
        } else {
            P::Converted(after_one(initial, file))
        };
        assert_eq!(step(&mut worker, &mut pool, v), expected);
        assert!(pool.check().unwrap().is_clean());
    }
}

#[test]
fn foreground_overwrite_invalidates_the_scan_and_keeps_its_new_data() {
    let (mut pool, v, file) = fresh(1);
    let offset = crate::BIG as u64 * PAGE;
    pool.write(v, file, offset, &CONTENT, S).unwrap();
    pool.commit(S).unwrap();
    let initial = start(&mut pool, v, 2);
    let mut worker = ConversionWorker::default();
    assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Checking));
    let changed = [4; BLOCK];
    pool.write(v, file, 0, &changed, 2 * S).unwrap();
    pool.commit(2 * S).unwrap();
    let current = pointer(&mut pool, v, file);
    assert_eq!(copies(&pool, &current).len(), 2);
    assert_eq!(step(&mut worker, &mut pool, v), P::Stale);
    assert_eq!(pool.conversion(v), Ok(Some(initial)));
    let next = Conversion {
        offset,
        ..after_one(initial, file)
    };
    assert_eq!(step(&mut worker, &mut pool, v), P::Converted(next));
    let mut pool = reopen(pool);
    assert_eq!(pool.conversion(v), Ok(Some(next)));
    let second = pool.file_reference(v, file, offset).unwrap().unwrap().0;
    assert_eq!(copies(&pool, &second).len(), 2);
    assert_eq!(step(&mut worker, &mut pool, v), P::Complete);
    let mut pool = reopen(pool);
    assert_eq!(pointer(&mut pool, v, file), current);
    let mut buf = [0; BLOCK];
    assert_eq!(pool.read(v, file, 0, &mut buf), Ok(BLOCK));
    assert_eq!(buf, changed);
    assert_eq!(pool.read(v, file, offset, &mut buf), Ok(BLOCK));
    assert_eq!(buf, CONTENT);
    assert!(pool.check().unwrap().is_clean());
}

#[test]
fn cancellation_and_reversal_discard_a_stalled_scan_but_keep_completed_work() {
    for cancel in [true, false] {
        let (mut pool, v, file) = fresh(1);
        let clone = pool
            .clone_file(v, file, ROOT_OBJ, b"clone", ROOT, S)
            .unwrap();
        let original = pointer(&mut pool, v, clone);
        let initial = start(&mut pool, v, 2);
        let mut worker = ConversionWorker::default();
        let first = after_one(initial, file);
        assert_eq!(step(&mut worker, &mut pool, v), P::Converted(first));
        let changed = pointer(&mut pool, v, file);
        assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Checking));
        if cancel {
            assert_eq!(
                pool.control_conversion(v, first, ConversionAction::Cancel, S),
                Ok(None)
            );
        } else {
            pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 1, true, S)
                .unwrap();
        }
        assert_eq!(step(&mut worker, &mut pool, v), P::Stale);
        assert_eq!(step(&mut worker, &mut pool, v), P::Idle);
        let mut pool = reopen(pool);
        assert_eq!(pool.conversion(v), Ok(None));
        assert_eq!(pointer(&mut pool, v, file), changed);
        assert_eq!(pointer(&mut pool, v, clone), original);
        let plan = pool.preview_conversion(v).unwrap();
        assert_eq!(plan.policy.copies, if cancel { 2 } else { 1 });
        assert_eq!(plan.remaining_extents, 1);
        assert_eq!(plan.replacement_data, PAGE * u64::from(plan.policy.copies));
        assert!(pool.check().unwrap().is_clean());
    }
}

#[test]
fn completion_requires_a_fresh_read_of_both_copies() {
    let (mut pool, v, file) = fresh(1);
    let initial = start(&mut pool, v, 2);
    let mut worker = ConversionWorker::default();
    let first = after_one(initial, file);
    assert_eq!(step(&mut worker, &mut pool, v), P::Converted(first));
    let ptr = pointer(&mut pool, v, file);
    let second = copies(&pool, &ptr)[1] * PAGE;
    pool.disk_mut().disk.borrow_mut().corrupt(second, &[1]);
    let done = pool.preview_conversion(v).unwrap();
    assert_eq!(done.remaining_extents, 0);
    assert_eq!(step(&mut worker, &mut pool, v), P::Blocked);
    assert!(pool.repair_status().needs_rescan);
    assert_eq!(pool.last_commit(), done.cut.commit);
    assert_eq!(pool.conversion(v), Ok(Some(first)));
}

#[test]
fn conversion_mapping_and_progress_have_one_publication_point() {
    use crate::{
        ring::{recent_pos, slot_block},
        sim::Step,
    };
    let (mut pool, v, file) = fresh(1);
    let initial = start(&mut pool, v, 2);
    let old = pointer(&mut pool, v, file);
    let before = pool.last_commit();
    let disk = pool.disk_mut().disk.clone();
    let mut replay = SimDisk::from_image(disk.borrow().image().to_vec());
    disk.borrow_mut().start_trace();
    let advanced = after_one(initial, file);
    assert_eq!(
        step(&mut ConversionWorker::default(), &mut pool, v),
        P::Converted(advanced)
    );
    let trace = disk.borrow_mut().take_trace();
    let new = pointer(&mut pool, v, file);
    let check = |d, changed| {
        let mut p = Pool::open(d, Mode::ReadOnly).unwrap();
        assert_eq!(p.last_commit(), before + u64::from(changed));
        assert_eq!(
            p.conversion(v),
            Ok(Some(if changed { advanced } else { initial }))
        );
        assert_eq!(
            p.file_reference(v, file, 0),
            Ok(Some((if changed { new } else { old }, 1)))
        );
        let mut buf = [0; BLOCK];
        assert_eq!(p.read(v, file, 0, &mut buf), Ok(BLOCK));
        assert_eq!(buf, CONTENT);
        assert!(p.check().unwrap().is_clean());
    };
    let slot = slot_block(MIN_POOL_BYTES / PAGE, 0, recent_pos(before + 1)) * PAGE;
    for off in copies(&pool, &new)
        .into_iter()
        .map(|pos| pos * PAGE)
        .chain([slot])
    {
        let media = Rc::new(RefCell::new(SimDisk::from_image(replay.image().to_vec())));
        let mut trial = Pool::open(
            Shared {
                disk: media.clone(),
                writer: true,
            },
            Mode::ReadWrite,
        )
        .unwrap();
        media.borrow_mut().lose_next_write_at = Some(off);
        let mut worker = ConversionWorker::default();
        for _ in 0..500 {
            match worker.step(&mut trial, v, 16) {
                Ok(P::Checking) => continue,
                Err(_) => break,
                other => panic!("lost write acknowledged: {other:?}"),
            }
        }
        assert!(trial.is_failed());
        assert_eq!(media.borrow().lose_next_write_at, None);
        // A second slot can independently publish the complete change.
        check(media.borrow().power_cut(&mut Rng::new(9)), off == slot);
    }
    let publish = trace
        .iter()
        .position(|op| matches!(op,Step::Write{off,..} if *off==slot))
        .unwrap();
    for op in &trace[..publish] {
        replay.replay(op);
    }
    check(replay.power_cut(&mut Rng::new(7)), false);
    replay.replay(&trace[publish]);
    check(replay.cut_single_write(0x55), false);
    check(replay.cut_single_write(0xff), true);
}

#[test]
fn cancelled_volume_can_disappear_while_a_proof_is_suspended() {
    let (mut pool, v, _) = fresh(1);
    let initial = start(&mut pool, v, 2);
    let mut worker = ConversionWorker::default();
    assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Checking));
    pool.control_conversion(v, initial, ConversionAction::Cancel, S)
        .unwrap();
    pool.remove_volume(v).unwrap();
    pool.commit(S).unwrap();
    let disk = pool.disk_mut().disk.clone();
    disk.borrow_mut().start_attempts();
    assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Stale));
    assert!(disk.borrow_mut().take_attempts().is_empty());
    assert_eq!(worker.step(&mut pool, v, 1), Err(Error::NotFound));
}

#[test]
fn drained_faults_invalidate_a_suspended_completion_on_the_same_cut() {
    let (mut pool, v, file) = fresh(1);
    pool.write(v, file, 32 * PAGE, &CONTENT, S).unwrap();
    pool.commit(S).unwrap();
    pool.set_copy_policy(v, pool.copy_policy(v).unwrap(), 2, false, S)
        .unwrap();
    // Only the live mapping holds this generation's first page.
    pool.write(v, file, 0, &[31; BLOCK], S).unwrap();
    pool.commit(S).unwrap();
    let plan = pool.preview_conversion(v).unwrap();
    pool.start_conversion(v, &plan, [5; 16], false, S).unwrap();
    let mut worker = ConversionWorker::default();
    let P::Converted(current) = step(&mut worker, &mut pool, v) else {
        panic!()
    };
    let before = pool.last_commit();
    let ptr = pointer(&mut pool, v, file);
    let at = copies(&pool, &ptr);
    let disk = pool.disk_mut().disk.clone();
    assert!((0..5000).any(|_| {
        disk.borrow_mut().start_attempts();
        assert_eq!(worker.step(&mut pool, v, 1), Ok(P::Checking));
        let ops = disk.borrow_mut().take_attempts();
        ops.contains(&Attempt::Read(at[1] * PAGE, BLOCK))
    }));
    for copy in at {
        disk.borrow_mut().corrupt(copy * PAGE, &[1]);
    }
    assert!(pool.read(v, file, 0, &mut [0; BLOCK]).is_err());
    assert_eq!(pool.repair_status().pending, 2);
    let mut repair = RepairWorker::default();
    for _ in 0..2 {
        let outcome = (0..500)
            .map(|_| repair.step(&mut pool, 16).unwrap())
            .find(|&r| r != RepairProgress::Checking);
        assert_eq!(outcome, Some(RepairProgress::NoSource));
    }
    assert_eq!(pool.repair_status().pending, 0);
    assert_eq!(step(&mut worker, &mut pool, v), P::Stale);
    assert_eq!(pool.last_commit(), before);
    assert_eq!(pool.conversion(v), Ok(Some(current)));
    assert_eq!(step(&mut worker, &mut pool, v), P::Blocked);
}
