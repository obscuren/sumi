//! Confirm a fault after a flushed repair before publishing a device hold.
use super::*;
use crate::{
    BIG, Event,
    format::ledger::{Device, Ledger, Reason},
    sim::Attempt::{Flush, Read, Write},
};
use std::vec;

fn device() -> Device {
    Device {
        pool: opts(0).pool_uuid,
        device: opts(0).device_uuid,
        blocks: MIN_POOL_BYTES / PAGE,
    }
}

fn pages(disk: &mut SimDisk) -> [[u8; BLOCK]; 2] {
    device().pages().unwrap().map(|at| {
        let mut bytes = [0; BLOCK];
        disk.read(at * PAGE, &mut bytes).unwrap();
        bytes
    })
}

fn writes(ops: &[Attempt]) -> Vec<(u64, usize)> {
    ops.iter()
        .filter_map(|op| match *op {
            Write(at, len) => Some((at, len)),
            _ => None,
        })
        .collect()
}

// Damage only the last byte. The expected digest covers the entire 128 KiB.
fn big_job(body: &[u8]) -> Job {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    job.pool.write(job.vol, job.file, 0, body, 2 * S).unwrap();
    job.pool.commit(2 * S).unwrap();
    let ptr = job
        .pool
        .file_reference(job.vol, job.file, 0)
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(ptr.blocks, BIG);
    let [a, b]: [u64; 2] = copies(&job.pool, &ptr).try_into().unwrap();
    job.target = a * PAGE;
    job.source = b * PAGE;
    job.disk
        .borrow_mut()
        .corrupt(job.target + body.len() as u64 - 1, &[1]);
    let mut read = [0; 1];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(1));
    assert_eq!(read[0], body[0]);
    assert_eq!(job.pool.repair_status().pending, 1);
    job
}

#[test]
fn repeated_failed_readback_retires_the_whole_replica_across_power_loss() {
    let [a, b] = device().pages().unwrap().map(|at| at * PAGE);
    for reason in [Reason::Checksum, Reason::Io] {
        let (mut job, body) = match reason {
            Reason::Checksum => {
                let body = vec![0x67; BIG as usize * BLOCK];
                (big_job(&body), body)
            }
            Reason::Io => (queued(), CONTENT.to_vec()),
        };
        let len = body.len();
        let commit = job.pool.last_commit();
        // SimDisk normally heals read errors on write. Losing this write
        // leaves both readbacks faulty even after a successful flush.
        job.disk.borrow_mut().lose_next_write_at = Some(job.target);
        if reason == Reason::Io {
            job.disk.borrow_mut().fail_reads(job.target, PAGE);
        }
        let (progress, ops) = job.finish();
        assert!(progress.is_err() && job.pool.is_failed(), "{progress:?}");
        assert!(
            !job.pool
                .take_events()
                .iter()
                .any(|e| matches!(e, Event::Repaired { .. }))
        );
        assert_eq!(writes(&ops), [(job.target, len), (a, BLOCK), (b, BLOCK)]);
        let attempt = ops
            .iter()
            .position(|op| *op == Write(job.target, len))
            .unwrap();
        let publish = ops.iter().position(|op| *op == Write(a, BLOCK)).unwrap();
        assert_eq!(ops[attempt + 1], Flush);
        assert!(
            ops[attempt + 2..publish]
                .iter()
                .filter(|op| **op == Read(job.target, len))
                .count()
                >= 2
        );
        let (retry, attempts) = job.step();
        assert_eq!(retry, Err(Error::Failed));
        reads_only(&attempts);

        let mut after = job.disk.borrow().power_cut(&mut Rng::new(72));
        let [first, last] = pages(&mut after);
        let ledger = Ledger::decode_pair(device(), &first, &last).unwrap();
        assert_eq!(ledger.generation, 2);
        let [entry] = ledger.exclusions.as_slice() else {
            panic!("{ledger:?}")
        };
        assert_eq!(
            (entry.start, entry.blocks),
            (job.target / PAGE, len as u64 / PAGE)
        );
        assert_eq!(entry.reason, reason);
        assert_eq!(
            (entry.occurrences, entry.incident),
            (2, ledger.generation - 1)
        );
        let source = job.source as usize;
        assert_eq!(&after.image()[source..source + len], body.as_slice());

        let disk = job.pool.into_disk();
        *job.disk.borrow_mut() = after;
        job.disk.borrow_mut().start_attempts();
        job.pool = Pool::open(disk, Mode::ReadWrite).unwrap();
        assert_eq!(job.pool.last_commit(), commit);
        let mut read = vec![0; len];
        assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(len));
        assert_eq!(read, body);
        reads_only(&job.disk.borrow_mut().take_attempts());
        let (retry, ops) = job.finish();
        assert_eq!(retry, Ok(RepairProgress::Relocated));
        assert!(
            writes(&ops)
                .iter()
                .all(|&(at, n)| at + n as u64 <= job.target || at >= job.target + len as u64)
        );
        assert_eq!(job.pool.read(job.vol, job.file, 0, &mut read), Ok(len));
        assert_eq!(read, body);
        assert!(job.pool.repair_status().needs_rescan);
    }
}

#[test]
fn loss_of_second_ledger_write_stops_open_and_rewind_before_any_mutation() {
    let mut job = queued();
    let [a, b] = device().pages().unwrap().map(|at| at * PAGE);
    let old = pages(&mut job.disk.borrow_mut());
    job.disk.borrow_mut().lose_next_write_at = Some(job.target);
    // The disk counts the lost repair and first ledger page as accepted.
    job.disk.borrow_mut().arm_cut_after(2);
    let (progress, ops) = job.finish();
    assert!(progress.is_err() && job.pool.is_failed(), "{progress:?}");
    assert_eq!(writes(&ops), [(job.target, BLOCK), (a, BLOCK), (b, BLOCK)]);
    let mut after = job.disk.borrow().power_cut(&mut Rng::new(73));
    let [first, last] = pages(&mut after);
    assert_ne!(first, old[0]);
    assert_eq!(last, old[1]);
    assert!(Ledger::decode_pair(device(), &first, &last).is_err());
    assert_eq!(job.durable(job.source), CONTENT);
    after.start_attempts();
    assert!(Pool::open(&mut after, Mode::ReadWrite).is_err());
    assert!(Pool::open_at(&mut after, 0, Mode::ReadWrite).is_err());
    reads_only(&after.take_attempts());
}

#[test]
fn recovered_target_and_interrupted_repair_never_publish_a_hold() {
    for healed in [true, false] {
        let mut job = queued();
        let old = pages(&mut job.disk.borrow_mut());
        if healed {
            job.disk.borrow_mut().corrupt(job.target, &[1]);
        } else {
            job.disk.borrow_mut().arm_cut_after(0);
        }
        let (progress, ops) = job.finish();
        if healed {
            assert_eq!(progress, Ok(RepairProgress::AlreadyGood));
            reads_only(&ops);
        } else {
            assert_eq!(progress, Err(Error::Disk(DiskError::Gone)));
            assert_eq!(writes(&ops), [(job.target, BLOCK)]);
        }
        let mut after = job.disk.borrow().power_cut(&mut Rng::new(74));
        assert_eq!(pages(&mut after), old);
    }
}
