//! Observe every attempted mutation across foreground reads, proof turns and
//! the final repair. Check durable bytes independently of the worker's result.
#![cfg(feature = "stage6-fixtures")]

mod conversion;
mod durable;
mod evacuation;
mod fallback;
mod fault;
mod health;
mod integrity;
mod pressure;
mod quarantine;
mod scan;
mod scrub;
mod stale;
mod subject;

use super::pool::{S, copies, opts};
use super::volume::ROOT;
use crate::{
    BLOCK, Disk, DiskError, Error, MIN_POOL_BYTES, Mode, ObjId, ObjKind, Pool, ROOT_OBJ,
    RepairProgress, RepairWorker, VolId, VolumeKind,
    format::history::fence_blocks,
    sim::{Attempt, Rng, SimDisk},
};
use std::{cell::RefCell, rc::Rc, vec::Vec};

const PAGE: u64 = BLOCK as u64;
const CONTENT: [u8; BLOCK] = [0x73; BLOCK];

// Like kurafsd's device, cloned readers see live storage but cannot write.
struct Shared {
    disk: Rc<RefCell<SimDisk>>,
    writer: bool,
}

impl Clone for Shared {
    fn clone(&self) -> Self {
        Self {
            disk: self.disk.clone(),
            writer: false,
        }
    }
}

impl Disk for Shared {
    fn size(&self) -> u64 {
        self.disk.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        assert!(self.writer, "write through cloned reader");
        self.disk.borrow_mut().write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        assert!(self.writer, "flush through cloned reader");
        self.disk.borrow_mut().flush()
    }
}

struct Job {
    disk: Rc<RefCell<SimDisk>>,
    pool: Pool<Shared>,
    worker: RepairWorker,
    vol: VolId,
    file: ObjId,
    target: u64,
    source: u64,
}

fn reads_only(attempts: &[Attempt]) {
    assert!(
        attempts.iter().all(|op| matches!(op, Attempt::Read(..))),
        "{attempts:?}"
    );
}

fn queued() -> Job {
    let disk = Rc::new(RefCell::new(SimDisk::new(MIN_POOL_BYTES)));
    let device = Shared {
        disk: disk.clone(),
        writer: true,
    };
    let mut pool = Pool::format(device, &opts(0)).unwrap();
    let vol = pool
        .create_volume("service", [1; 16], VolumeKind::Service, ROOT, S)
        .unwrap();
    let file = pool
        .create(vol, ROOT_OBJ, b"record", ObjKind::File, ROOT, S)
        .unwrap();
    pool.write(vol, file, 0, &CONTENT, S).unwrap();
    pool.commit(S).unwrap();
    let ptr = pool.file_reference(vol, file, 0).unwrap().unwrap().0;
    let [a, b]: [u64; 2] = copies(&pool, &ptr).try_into().unwrap();
    let (target, source) = (a * PAGE, b * PAGE);
    assert_ne!(target, source);
    disk.borrow_mut().corrupt(target, &[1]);
    disk.borrow_mut().start_attempts();
    let mut read = [0; BLOCK];
    assert_eq!(pool.read(vol, file, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, CONTENT);
    let ops = disk.borrow_mut().take_attempts();
    reads_only(&ops);
    assert!(ops.contains(&Attempt::Read(target, BLOCK)));
    assert!(ops.contains(&Attempt::Read(source, BLOCK)));
    assert_eq!(pool.repair_status().pending, 1);
    Job {
        disk,
        pool,
        worker: RepairWorker::default(),
        vol,
        file,
        target,
        source,
    }
}

impl Job {
    fn step(&mut self) -> (Result<RepairProgress, Error>, Vec<Attempt>) {
        self.disk.borrow_mut().start_attempts();
        let progress = self.worker.step(&mut self.pool, 1);
        let attempts = self.disk.borrow_mut().take_attempts();
        if progress == Ok(RepairProgress::Checking) {
            reads_only(&attempts);
        }
        (progress, attempts)
    }

    fn finish(&mut self) -> (Result<RepairProgress, Error>, Vec<Attempt>) {
        let mut attempts = Vec::new();
        for _ in 0..5000 {
            let (progress, turn) = self.step();
            attempts.extend(turn);
            if progress != Ok(RepairProgress::Checking) {
                return (progress, attempts);
            }
        }
        panic!("repair never completed");
    }

    fn durable(&self, off: u64) -> [u8; BLOCK] {
        let start = off as usize;
        self.disk.borrow().image()[start..start + BLOCK]
            .try_into()
            .unwrap()
    }
}

#[test]
fn repair_only_writes_the_bad_copy_then_flushes_and_reads_it_back() {
    let mut job = queued();
    let stat = job.pool.stat(job.vol, job.file).unwrap();
    let commit = job.pool.last_commit();
    let mut ops = Vec::new();
    for _ in 0..8 {
        let (progress, turn) = job.step();
        assert_eq!(progress, Ok(RepairProgress::Checking));
        ops.extend(turn);
    }
    let (result, rest) = job.finish();
    assert_eq!(result, Ok(RepairProgress::Verified));
    ops.extend(rest);
    let first = ops
        .iter()
        .position(|op| !matches!(op, Attempt::Read(..)))
        .unwrap();
    for at in [job.target, job.source] {
        assert!(ops[..first].contains(&Attempt::Read(at, BLOCK)));
    }
    assert_eq!(ops[first], Attempt::Write(job.target, BLOCK));
    assert_eq!(ops[first + 1], Attempt::Flush);
    reads_only(&ops[first + 2..]);
    assert!(ops[first + 2..].contains(&Attempt::Read(job.target, BLOCK)));
    assert_eq!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);
    assert_eq!(job.pool.repair_status().pending, 0);
    let (idle, attempts) = job.step();
    assert_eq!(idle, Ok(RepairProgress::Idle));
    reads_only(&attempts);
    let mut reopened = Pool::open(job.pool.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(reopened.last_commit(), commit);
    assert_eq!(reopened.stat(job.vol, job.file), Ok(stat));
    assert!(reopened.check().unwrap().is_clean());
}

#[test]
fn published_overwrite_cancels_even_a_still_retained_target() {
    let mut job = queued();
    assert_eq!(job.step().0, Ok(RepairProgress::Checking));
    job.pool
        .write(job.vol, job.file, 0, &[9; BLOCK], 2 * S)
        .unwrap();
    job.pool.commit(2 * S).unwrap();
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Stale));
    reads_only(&ops);
    assert_ne!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);
}

#[test]
fn a_guard_changed_during_the_ownership_walk_blocks_repair() {
    for guard in fence_blocks(MIN_POOL_BYTES / PAGE) {
        let mut job = queued();
        // Wait until the guard has actually been observed clear.
        let observed = (0..5000).any(|_| {
            let (progress, ops) = job.step();
            assert_eq!(progress, Ok(RepairProgress::Checking));
            ops.contains(&Attempt::Read(guard * PAGE, BLOCK))
        });
        assert!(observed);
        job.disk.borrow_mut().corrupt(guard * PAGE, &[1]);
        let (progress, ops) = job.finish();
        assert_eq!(progress, Ok(RepairProgress::Blocked));
        assert!(job.pool.is_failed());
        assert_eq!(job.pool.commit(2 * S), Err(Error::Failed));
        reads_only(&ops);
        assert!(ops.contains(&Attempt::Read(guard * PAGE, BLOCK)));
    }
}

#[test]
fn both_replicas_are_rechecked_after_foreground_fallback() {
    for healed in [false, true] {
        let mut job = queued();
        assert_eq!(job.step().0, Ok(RepairProgress::Checking));
        // Undo the original flip or invalidate the only verified source.
        let changed = if healed { job.target } else { job.source };
        job.disk.borrow_mut().corrupt(changed, &[1]);
        let (progress, ops) = job.finish();
        let expected = if healed {
            RepairProgress::AlreadyGood
        } else {
            RepairProgress::NoSource
        };
        assert_eq!(progress, Ok(expected));
        reads_only(&ops);
        assert!(ops.contains(&Attempt::Read(changed, BLOCK)));
    }
}

#[test]
fn failed_repair_stops_the_session_and_leaves_a_verified_source_after_power_loss() {
    for fault in ["write", "flush", "lost write"] {
        let mut job = queued();
        match fault {
            "write" => job.disk.borrow_mut().fail_writes(job.target, PAGE),
            "flush" => job.disk.borrow_mut().fail_flush_after(0),
            _ => job.disk.borrow_mut().lose_next_write_at = Some(job.target),
        }
        let (progress, ops) = job.finish();
        assert!(progress.is_err(), "{fault}: {progress:?}");
        assert!(job.pool.is_failed(), "{fault}");
        let writes: Vec<_> = ops
            .iter()
            .filter(|op| matches!(op, Attempt::Write(..)))
            .collect();
        let mut expected = std::vec![Attempt::Write(job.target, BLOCK)];
        if fault == "lost write" {
            let device = crate::format::ledger::Device {
                pool: opts(0).pool_uuid,
                device: opts(0).device_uuid,
                blocks: MIN_POOL_BYTES / PAGE,
            };
            expected.extend(
                device
                    .pages()
                    .unwrap()
                    .map(|at| Attempt::Write(at * PAGE, BLOCK)),
            );
        }
        assert_eq!(writes, expected.iter().collect::<Vec<_>>(), "{fault}");
        assert_eq!(job.durable(job.source), CONTENT);
        let (retry, attempts) = job.step();
        assert_eq!(retry, Err(Error::Failed));
        reads_only(&attempts);
        let after = job.disk.borrow().power_cut(&mut Rng::new(61));
        let mut reopened = Pool::open(after, Mode::ReadOnly).unwrap();
        let mut read = [0; BLOCK];
        assert_eq!(reopened.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
        assert_eq!(read, CONTENT);
    }
}

#[test]
fn a_proof_is_local_to_one_mount_even_with_identical_images() {
    let mut a = queued();
    let mut b = queued();
    assert_eq!(a.step().0, Ok(RepairProgress::Checking));
    b.worker = a.worker;
    let (progress, ops) = b.step();
    assert_eq!(progress, Ok(RepairProgress::Stale));
    assert!(ops.is_empty());
    assert_eq!(b.pool.repair_status().pending, 1);
    assert_ne!(b.durable(b.target), CONTENT);
    assert_eq!(b.finish().0, Ok(RepairProgress::Verified));
    assert_eq!(a.pool.repair_status().pending, 1);
}

#[test]
fn cancelled_proof_restarts_and_invalid_budget_cannot_consume_work() {
    let mut job = queued();
    for b in [0, 65, usize::MAX] {
        assert_eq!(job.worker.step(&mut job.pool, b), Err(Error::Invalid));
    }
    assert_eq!(job.step().0, Ok(RepairProgress::Checking));
    job.worker = RepairWorker::default();
    assert_eq!(job.pool.repair_status().pending, 1);
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Verified));
    assert_eq!(
        ops.iter()
            .filter(|op| matches!(op, Attempt::Write(..)))
            .count(),
        1
    );
}

#[test]
fn interlock_is_observed_again_after_the_final_yielding_slot_pass_starts() {
    let mut job = queued();
    let at = fence_blocks(MIN_POOL_BYTES / PAGE)[1] * PAGE;
    let mut observations = 0;
    for _ in 0..5000 {
        let (progress, ops) = job.step();
        assert_eq!(progress, Ok(RepairProgress::Checking));
        if ops.contains(&Attempt::Read(at, BLOCK)) {
            observations += 1;
            if observations == 2 {
                break;
            }
        }
    }
    assert_eq!(observations, 2);
    job.disk.borrow_mut().corrupt(at, &[1]);
    let (result, ops) = job.finish();
    assert_eq!(result, Ok(RepairProgress::Blocked));
    assert!(job.pool.is_failed());
    reads_only(&ops);
    assert!(ops.contains(&Attempt::Read(at, BLOCK)));
    assert_ne!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);
}

#[test]
fn dirty_inode_cannot_lend_its_generation_to_an_unchanged_extent() {
    let mut job = queued();
    let _ = job.pool.store.repairs.pop().unwrap();
    // A write outside the old extent changes data_gen while the original
    // extent remains readable through its published pointer.
    job.pool
        .write(job.vol, job.file, 128 * 1024, &[4; BLOCK], 2 * S)
        .unwrap();
    let mut read = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, CONTENT);
    assert_eq!(job.pool.repair_status().pending, 1);
    let (progress, attempts) = job.step();
    assert_eq!(progress, Ok(RepairProgress::Blocked));
    reads_only(&attempts);
    assert!(!job.pool.is_failed());
    job.pool.commit(2 * S).unwrap();
    assert_eq!(job.pool.repair_status().pending, 0);
    assert!(job.pool.repair_status().needs_rescan);
    assert_eq!(job.step().0, Ok(RepairProgress::Idle));
    assert_ne!(job.durable(job.target), CONTENT);
}

#[test]
fn healed_target_cannot_hide_a_new_fault_on_the_other_copy() {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::AlreadyGood));
    reads_only(&ops);
    assert_eq!(job.pool.repair_status().pending, 1);
    let next = job.pool.store.repairs.front().unwrap().finding;
    assert_eq!(next.fault.physical * PAGE, job.source);
    assert_eq!(next.file.unwrap().object, job.file);
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Verified));
    assert!(ops.contains(&Attempt::Write(job.source, BLOCK)));
    assert!(!ops.contains(&Attempt::Write(job.target, BLOCK)));
    assert_eq!(job.durable(job.target), CONTENT);
    assert_eq!(job.durable(job.source), CONTENT);
}

#[test]
fn a_reader_cannot_start_a_repair() {
    let mut job = queued();
    let mut reader = job.pool.recovery_read_view().unwrap();
    job.disk.borrow_mut().start_attempts();
    assert_eq!(job.worker.step(&mut reader, 1), Err(Error::ReadOnly));
    assert!(job.disk.borrow_mut().take_attempts().is_empty());
    assert_eq!(job.pool.repair_status().pending, 1);
}

#[test]
fn a_new_ledger_generation_alone_invalidates_a_repair() {
    use crate::format::ledger::{Device, Ledger};
    let mut job = queued();
    let device = Device {
        pool: opts(0).pool_uuid,
        device: opts(0).device_uuid,
        blocks: MIN_POOL_BYTES / PAGE,
    };
    let pages = device.pages().unwrap();
    let read = (0..5000).any(|_| {
        let (progress, ops) = job.step();
        assert_eq!(progress, Ok(RepairProgress::Checking));
        ops.contains(&Attempt::Read(pages[1] * PAGE, BLOCK))
    });
    assert!(read);
    let next = Ledger {
        generation: 2,
        exclusions: Vec::new(),
    };
    for at in pages {
        job.disk
            .borrow_mut()
            .write(at * PAGE, &next.encode(device, at).unwrap())
            .unwrap();
        job.disk.borrow_mut().flush().unwrap();
    }
    let (progress, ops) = job.finish();
    reads_only(&ops);
    assert_eq!(progress, Ok(RepairProgress::Blocked));
    assert!(job.pool.is_failed());
}

#[test]
fn quarantined_target_forbids_rewrite_but_keeps_verified_twin_readable() {
    use crate::format::ledger::{Device, Exclusion, Ledger, Reason};
    let mut job = queued();
    let device = Device {
        pool: opts(0).pool_uuid,
        device: opts(0).device_uuid,
        blocks: MIN_POOL_BYTES / PAGE,
    };
    let next = Ledger {
        generation: 2,
        exclusions: std::vec![Exclusion {
            start: job.target / PAGE,
            blocks: 1,
            incident: 7,
            occurrences: 2,
            reason: Reason::Io,
        }],
    };
    let mut disk = job.pool.into_disk();
    for at in device.pages().unwrap() {
        disk.write(at * PAGE, &next.encode(device, at).unwrap())
            .unwrap();
        disk.flush().unwrap();
    }
    job.pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    let mut read = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(BLOCK));
    assert_eq!(read, CONTENT);
    let (progress, ops) = job.finish();
    assert_eq!(progress, Ok(RepairProgress::Relocated));
    assert!(!ops.iter().any(
        |op| matches!(op,Attempt::Write(at,len) if *at<=job.target && job.target<*at+*len as u64)
    ));
    assert!(job.pool.repair_status().needs_rescan);
    assert!(!job.pool.is_failed());
    assert_eq!(job.durable(job.source), CONTENT);
    assert_ne!(job.durable(job.target), CONTENT);
}
