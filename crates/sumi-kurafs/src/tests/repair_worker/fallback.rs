//! An unreachable twin never authorizes an older file version by itself.
use super::*;
use crate::{BIG, SnapshotKind, SnapshotRequest};
use std::vec;

const UNIT: usize = BIG as usize * BLOCK;
const OFFSET: u64 = UNIT as u64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum History {
    Saved,
    Ring,
    LateFailure,
    Alias,
    DifferentBytes,
    DifferentOwner,
    OtherVolume,
    Unreadable,
}

fn file(pool: &mut Pool<Shared>, name: &str, id: u8) -> (VolId, ObjId) {
    let v = pool
        .create_volume(name, [id; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let f = pool
        .create(v, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    let vol = pool.vol_mut(v).unwrap();
    vol.room.copies = 2;
    vol.room.policy_generation += 1;
    vol.dirty = true;
    (v, f)
}

fn addresses(pool: &mut Pool<Shared>, v: VolId, f: ObjId) -> [u64; 2] {
    let ptr = pool.file_reference(v, f, OFFSET).unwrap().unwrap().0;
    assert_eq!(ptr.blocks, BIG);
    let at: [u64; 2] = copies(pool, &ptr).try_into().unwrap();
    at.map(|block| block * PAGE)
}

fn extent(job: &Job, at: u64) -> Vec<u8> {
    let start = at as usize;
    job.disk.borrow().image()[start..start + UNIT].to_vec()
}

// Both target replicas are damaged. The old bytes match the current version
// except in the different-content case, where only the last byte differs.
fn damaged(history: History) -> (Job, [u64; 2]) {
    let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
    let mut pool = Pool::format(
        Shared {
            disk: disk.clone(),
            writer: true,
        },
        &opts(0),
    )
    .unwrap();
    let (vol, obj) = file(&mut pool, "home", 1);
    let (v, f) = if history == History::OtherVolume {
        let other = file(&mut pool, "other", 2);
        assert_eq!(other.1, obj);
        other
    } else {
        (vol, obj)
    };
    pool.commit(S).unwrap();
    let mut body = vec![0x73; UNIT];
    if history == History::DifferentBytes {
        body[UNIT - 1] ^= 1;
    }
    pool.write(v, f, OFFSET, &body, 2 * S).unwrap();
    pool.commit(2 * S).unwrap();
    let old = addresses(&mut pool, v, f);
    if history != History::Ring {
        pool.create_snapshot_set(
            SnapshotRequest {
                members: &[v],
                principal: 501,
                set: [10; 16],
                kind: SnapshotKind::Manual,
                utc_ns: Some(3 * S),
                bucket: 0,
                label: b"",
            },
            3 * S,
            || Ok([110; 16]),
        )
        .unwrap();
    }
    if history == History::DifferentOwner {
        pool.set_owner(vol, obj, 501, 20, 4 * S).unwrap();
    }
    if history != History::Alias {
        pool.write(vol, obj, OFFSET, &vec![0x73; UNIT], 4 * S)
            .unwrap();
    }
    let newest = pool.commit(4 * S).unwrap();
    let current = addresses(&mut pool, vol, obj);
    if history == History::Alias {
        assert_eq!(old, current);
    } else {
        assert!(old.iter().all(|off| !current.contains(off)));
    }
    if history == History::Saved {
        // Expire the original live roots so only the saved tree can supply it.
        for n in 1..=80 {
            pool.commit(10 * n * S).unwrap();
        }
        assert!(pool.kept_roots().iter().all(|root| root.commit >= newest));
    }
    if history == History::Unreadable {
        for off in old {
            disk.borrow_mut().fail_reads(off, UNIT as u64);
        }
    }
    disk.borrow_mut()
        .corrupt(current[0] + UNIT as u64 - 1, &[2]);
    if history != History::LateFailure {
        disk.borrow_mut()
            .corrupt(current[1] + UNIT as u64 - 1, &[2]);
    }
    disk.borrow_mut().start_attempts();
    // Even a one-byte read must authenticate the entire 128 KiB unit.
    let read = pool.read(vol, obj, OFFSET, &mut [0; 1]);
    if history == History::LateFailure {
        assert_eq!(read, Ok(1));
        assert_eq!(pool.repair_status().pending, 1);
        disk.borrow_mut()
            .corrupt(current[1] + UNIT as u64 - 1, &[2]);
    } else {
        assert!(matches!(read, Err(Error::Damaged(_))));
        assert_eq!(pool.repair_status().pending, 2);
    }
    reads_only(&disk.borrow_mut().take_attempts());
    (
        Job {
            disk,
            pool,
            worker: RepairWorker::default(),
            vol,
            file: obj,
            target: current[0],
            source: current[1],
        },
        old,
    )
}

#[test]
fn independent_matching_version_restores_one_replica_per_turn() {
    for history in [History::Saved, History::Ring, History::LateFailure] {
        let (mut job, old) = damaged(history);
        let stat = job.pool.stat(job.vol, job.file).unwrap();
        let commit = job.pool.last_commit();
        let expected = vec![0x73; UNIT];
        let second = extent(&job, job.source);
        for at in old {
            assert_eq!(extent(&job, at), expected);
        }
        for target in [job.target, job.source] {
            let (outcome, ops) = job.finish();
            assert_eq!(outcome, Ok(RepairProgress::Verified), "{history:?}");
            let write = ops
                .iter()
                .position(|op| matches!(op, Attempt::Write(..)))
                .unwrap();
            reads_only(&ops[..write]);
            assert_eq!(ops[write], Attempt::Write(target, UNIT));
            assert_eq!(ops[write + 1], Attempt::Flush);
            reads_only(&ops[write + 2..]);
            assert!(ops[write + 2..].contains(&Attempt::Read(target, UNIT)));
            if target == job.target {
                assert!(
                    old.iter()
                        .any(|&at| ops[..write].contains(&Attempt::Read(at, UNIT)))
                );
                assert_eq!(extent(&job, job.source), second);
                assert_eq!(job.pool.repair_status().pending, 1, "{history:?}");
            } else {
                assert!(ops[..write].contains(&Attempt::Read(job.target, UNIT)));
            }
            assert_eq!(extent(&job, target), expected);
            for at in old {
                assert_eq!(extent(&job, at), expected);
            }
        }
        assert_eq!(job.pool.repair_status().pending, 0);
        let mut view = Pool::open(job.pool.into_disk(), Mode::ReadOnly).unwrap();
        assert_eq!(view.last_commit(), commit);
        assert_eq!(view.stat(job.vol, job.file), Ok(stat));
        let mut data = vec![0; UNIT];
        assert_eq!(view.read(job.vol, job.file, OFFSET, &mut data), Ok(UNIT));
        assert_eq!(data, expected);
        assert!(view.check().unwrap().is_clean());
    }
}

#[test]
fn aliases_unavailable_or_different_versions_never_authorize_an_automatic_write() {
    for history in [
        History::Alias,
        History::DifferentBytes,
        History::DifferentOwner,
        History::OtherVolume,
        History::Unreadable,
    ] {
        let (mut job, old) = damaged(history);
        let locations = [old[0], old[1], job.target, job.source];
        let before = locations.map(|at| extent(&job, at));
        for _ in 0..2 {
            let (outcome, ops) = job.finish();
            assert_eq!(outcome, Ok(RepairProgress::NoSource), "{history:?}");
            reads_only(&ops);
        }
        assert!(!job.pool.is_failed());
        assert_eq!(locations.map(|at| extent(&job, at)), before);
        assert!(
            job.pool
                .read(job.vol, job.file, OFFSET, &mut [0; 1])
                .is_err()
        );
    }
}

#[test]
fn a_mixed_sparse_version_can_supply_a_full_window_but_not_one_changed_byte() {
    for different in [false, true] {
        let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
        let mut pool = Pool::format(
            Shared {
                disk: disk.clone(),
                writer: true,
            },
            &opts(0),
        )
        .unwrap();
        let (vol, obj) = file(&mut pool, "mixed", 6);
        pool.commit(S).unwrap();
        let mut expected = vec![0; UNIT];
        for i in [0, 3, 10, 31] {
            let at = i * BLOCK;
            let block = [i as u8 + 1; BLOCK];
            pool.write(vol, obj, OFFSET + at as u64, &block, 2 * S)
                .unwrap();
            expected[at..at + BLOCK].copy_from_slice(&block);
        }
        pool.commit(2 * S).unwrap();
        let small = pool.file_reference(vol, obj, OFFSET).unwrap().unwrap().0;
        assert_eq!(small.blocks, 1);
        let old = copies(&pool, &small);
        if different {
            expected[UNIT - 1] ^= 1;
        }
        pool.write(vol, obj, OFFSET, &expected, 3 * S).unwrap();
        pool.commit(3 * S).unwrap();
        let [target, source] = addresses(&mut pool, vol, obj);
        for at in [target, source] {
            disk.borrow_mut().corrupt(at + 7, &[1]);
        }
        assert!(pool.read(vol, obj, OFFSET, &mut [0; 1]).is_err());
        let mut job = Job {
            disk,
            pool,
            worker: RepairWorker::default(),
            vol,
            file: obj,
            target,
            source,
        };
        let (result, ops) = job.finish();
        if different {
            assert_eq!(result, Ok(RepairProgress::NoSource));
            reads_only(&ops);
        } else {
            assert_eq!(result, Ok(RepairProgress::Verified));
            assert_eq!(extent(&job, target), expected);
            for at in old {
                assert_eq!(
                    ops.iter()
                        .filter(|op| **op == Attempt::Read(at * PAGE, BLOCK))
                        .count(),
                    2
                );
            }
        }
    }
}

#[test]
fn independent_bytes_are_read_again_under_serialization() {
    let (mut job, old) = damaged(History::Ring);
    let mut found = false;
    for _ in 0..5000 {
        let (progress, ops) = job.step();
        assert_eq!(progress, Ok(RepairProgress::Checking));
        if ops.contains(&Attempt::Read(old[0], UNIT)) {
            found = true;
            break;
        }
    }
    assert!(found);
    for at in old {
        job.disk.borrow_mut().corrupt(at + 5, &[1]);
    }
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::NoSource));
    reads_only(&ops);
    for at in old {
        assert!(ops.contains(&Attempt::Read(at, UNIT)));
    }
}
