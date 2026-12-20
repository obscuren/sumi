//! Only durable, live, verified bytes earn coverage. A read may
//! discover a fault, but never writes an evidence record on its own.
use super::*;
use crate::integrity::{Issue, Repair, Replicas, State, Verified};

const NOW: u64 = 1_800_000_000_000_000_000;

mod generation;

#[test]
fn one_good_copy_gives_verified_data_and_degraded_replicas() {
    let mut job = queued();
    job.disk.borrow_mut().start_attempts();
    let evidence = job.pool.integrity(job.vol, job.file).unwrap();
    reads_only(&job.disk.borrow_mut().take_attempts());
    assert_eq!(evidence.state(), State::Verified);
    assert_eq!(evidence.verified_bytes(), PAGE);
    assert_eq!(evidence.replicas(), Replicas::Degraded);
    assert_eq!(evidence.repair(), Repair::Pending);
    assert_eq!(evidence.details().next().unwrap().issue, Issue::Degraded);
    // The fixture read without a clock: complete, but undated.
    assert_eq!(evidence.verified(), Verified::ClockInvalid);
    let revision = evidence.revision();
    job.pool
        .read_at_time(job.vol, job.file, 0, &mut [0; BLOCK], NOW)
        .unwrap();
    assert_eq!(
        job.pool.integrity(job.vol, job.file).unwrap().revision(),
        revision
    );

    job.disk.borrow_mut().corrupt(job.source, &[1]);
    let mut byte = [0];
    assert!(job.pool.read(job.vol, job.file, 17, &mut byte).is_err());
    let evidence = job.pool.integrity(job.vol, job.file).unwrap();
    assert_eq!(evidence.state(), State::Damaged);
    assert_eq!(evidence.replicas(), Replicas::Unavailable);
    assert_eq!(evidence.verified_bytes(), 0);
    let d = evidence.details().next().unwrap();
    assert_eq!((d.offset, d.length, d.issue), (0, PAGE, Issue::Damaged));
    assert_ne!(evidence.revision(), revision);
}

fn clean_job() -> Job {
    let mut job = queued();
    // Resolve the finding first: an unresolved one would mark the next
    // generation incomplete.
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    // Publish a new generation of the same size, clearing the stale request.
    job.pool
        .write(job.vol, job.file, 0, &CONTENT, 2 * S)
        .unwrap();
    job.pool.commit(2 * S).unwrap();
    let ptr = job
        .pool
        .file_reference(job.vol, job.file, 0)
        .unwrap()
        .unwrap()
        .0;
    let [a, b]: [u64; 2] = copies(&job.pool, &ptr).try_into().unwrap();
    job.target = a * PAGE;
    job.source = b * PAGE;
    job
}

#[test]
fn ordinary_success_never_claims_an_unattempted_copy() {
    let mut job = clean_job();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    job.disk.borrow_mut().start_attempts();
    let p = &mut job.pool;
    p.read_at_time(job.vol, job.file, 1, &mut [0; BLOCK], NOW)
        .unwrap();
    let partial = p.integrity(job.vol, job.file).unwrap();
    assert_eq!(partial.state(), State::PartiallyVerified);
    assert_eq!(partial.verified_bytes(), PAGE - 1);
    assert_eq!(partial.verified(), Verified::Absent);
    p.read_at_time(job.vol, job.file, 0, &mut [0; 3], NOW + 1)
        .unwrap();
    let full = p.integrity(job.vol, job.file).unwrap();
    assert_eq!(full.state(), State::Verified);
    assert_eq!(full.verified(), Verified::At(NOW + 1));
    assert_eq!(full.replicas(), Replicas::Unknown);
    assert!(full.revision() > partial.revision());
    let ops = job.disk.borrow_mut().take_attempts();
    reads_only(&ops);
    assert!(ops.contains(&Attempt::Read(job.target, BLOCK)));
    assert!(!ops.contains(&Attempt::Read(job.source, BLOCK)));
    assert_eq!(p.repair_status().pending, 0);
}

#[test]
fn only_actual_verified_repair_counts_as_repaired() {
    let mut job = queued();
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    let verified = job.pool.integrity(job.vol, job.file).unwrap();
    assert_eq!(verified.state(), State::RepairedAndVerified);
    assert_eq!(verified.repair(), Repair::Verified);
    assert_eq!(verified.replicas(), Replicas::Healthy);
    assert_eq!(verified.details().next().unwrap().issue, Issue::Repaired);

    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    assert_eq!(job.finish().0, Ok(RepairProgress::AlreadyGood));
    let confirmed = job.pool.integrity(job.vol, job.file).unwrap();
    assert_eq!(confirmed.state(), State::Verified);
    assert_eq!(confirmed.repair(), Repair::None);
    assert_eq!(confirmed.details().count(), 0);
}

#[test]
fn lost_or_newly_bad_twin_remains_explicit() {
    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    let damaged = job.pool.integrity(job.vol, job.file).unwrap();
    assert_eq!(damaged.state(), State::Damaged);
    assert_eq!(damaged.repair(), Repair::Failed);
    assert_eq!(damaged.verified_bytes(), 0);

    let mut job = queued();
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    assert_eq!(job.finish().0, Ok(RepairProgress::AlreadyGood));
    let degraded = job.pool.integrity(job.vol, job.file).unwrap();
    assert_eq!(degraded.repair(), Repair::Pending);
    assert_eq!(degraded.replicas(), Replicas::Degraded);
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    assert_eq!(
        job.pool.integrity(job.vol, job.file).unwrap().state(),
        State::RepairedAndVerified
    );
}

#[test]
fn rewrites_owner_changes_and_dirty_pages_do_not_inherit_coverage() {
    let mut job = queued();
    // A resolved finding leaves positive evidence only, which never carries.
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    let p = &mut job.pool;
    let v = job.vol;
    let f = job.file;
    let previous = p.integrity(v, f).unwrap();
    p.write(v, f, 0, &CONTENT, 2 * S).unwrap();
    p.read_at_time(v, f, 0, &mut [0; BLOCK], NOW).unwrap();
    let current = p.integrity(v, f).unwrap();
    assert_eq!(current.state(), State::Unknown);
    assert_eq!(current.file().length, previous.file().length);
    assert!(current.file().data_generation > previous.file().data_generation);
    assert_eq!(current.details().count(), 0);
    p.commit(2 * S).unwrap();
    assert_eq!(p.integrity(v, f).unwrap().verified_bytes(), 0);
    p.read(v, f, 0, &mut [0; BLOCK]).unwrap();
    assert_eq!(p.integrity(v, f).unwrap().state(), State::Verified);
    p.set_owner(v, f, 500, 20, 3 * S).unwrap();
    p.commit(3 * S).unwrap();
    let new_owner = p.integrity(v, f).unwrap();
    assert_eq!(new_owner.file().owner, 500);
    assert_eq!(new_owner.state(), State::Unknown);
    assert_eq!(new_owner.details().count(), 0);
    assert_eq!(p.integrity(v, ROOT_OBJ), Err(Error::IsDir));
    assert_eq!(p.integrity(v, ObjId(999)), Err(Error::NotFound));
}

#[test]
fn inline_and_sparse_reads_count_only_returned_bytes_and_clip_the_final_unit() {
    let mut job = clean_job();
    let p = &mut job.pool;
    let v = job.vol;
    let file = p
        .create(v, ROOT_OBJ, b"small", ObjKind::File, ROOT, 3 * S)
        .unwrap();
    p.write(v, file, 0, b"abc", 3 * S).unwrap();
    let sparse = p
        .create(v, ROOT_OBJ, b"sparse", ObjKind::File, ROOT, 3 * S)
        .unwrap();
    p.write(v, sparse, 2 * PAGE, b"abc", 3 * S).unwrap();
    p.commit(3 * S).unwrap();
    assert_eq!(p.integrity(v, file).unwrap().state(), State::NeverVerified);
    p.read(v, file, 0, &mut [0; 2]).unwrap();
    assert_eq!(p.integrity(v, file).unwrap().verified_bytes(), 2);
    assert_eq!(p.read(v, file, 2, &mut [0; 3]), Ok(1));
    assert_eq!(p.integrity(v, file).unwrap().state(), State::Verified);
    p.read(v, sparse, 0, &mut [0; 2 * BLOCK]).unwrap();
    assert_eq!(p.integrity(v, sparse).unwrap().verified_bytes(), 2 * PAGE);
    let ptr = p.file_reference(v, sparse, 2 * PAGE).unwrap().unwrap().0;
    for block in copies(p, &ptr) {
        job.disk.borrow_mut().corrupt(block * PAGE, &[1]);
    }
    assert!(p.read(v, sparse, 2 * PAGE, &mut [0; 1]).is_err());
    let damage = p.integrity(v, sparse).unwrap();
    assert_eq!(damage.verified_bytes(), 2 * PAGE);
    assert_eq!(damage.state(), State::Damaged);
    assert_eq!(damage.details().next().unwrap().length, 3);
}

#[test]
fn read_only_and_private_views_do_not_share_or_publish_evidence() {
    let mut job = clean_job();
    let v = job.vol;
    let f = job.file;
    job.pool.read(v, f, 0, &mut [0; 1]).unwrap();
    let partial = job.pool.integrity(v, f).unwrap();
    {
        let mut trial = job.pool.trial();
        trial.read(v, f, 0, &mut [0; BLOCK]).unwrap();
        assert_eq!(trial.integrity(v, f).unwrap().state(), State::Unknown);
    }
    let mut view = job.pool.recovery_read_view().unwrap();
    view.read(v, f, 0, &mut [0; BLOCK]).unwrap();
    assert_eq!(view.integrity(v, f).unwrap().state(), State::Unknown);
    assert_eq!(job.pool.integrity(v, f).unwrap(), partial);
    let mut ro = Pool::open(job.pool.into_disk(), Mode::ReadOnly).unwrap();
    ro.read(v, f, 0, &mut [0; BLOCK]).unwrap();
    assert_eq!(ro.integrity(v, f).unwrap().state(), State::Unknown);
    let mut rw = Pool::open(ro.into_disk(), Mode::ReadWrite).unwrap();
    let missing = rw.integrity(v, f).unwrap();
    assert_eq!(missing.state(), State::Unknown);
    assert!(missing.incomplete());
    rw.read(v, f, 0, &mut [0; BLOCK]).unwrap();
    let current = rw.integrity(v, f).unwrap();
    assert_eq!(current.state(), State::Verified);
    assert_eq!(current.replicas(), Replicas::Unknown);
    assert_ne!(current.revision(), missing.revision());
}

#[test]
fn snapshot_evidence_cannot_be_charged_to_the_live_file() {
    use crate::{SnapshotKind, SnapshotRequest};
    let mut job = clean_job();
    let p = &mut job.pool;
    let v = p
        .create_volume("home", [2; 16], VolumeKind::File, ROOT, 2 * S)
        .unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"copy", ObjKind::File, ROOT, 2 * S)
        .unwrap();
    let vol = p.vol_mut(v).unwrap();
    vol.room.copies = 2;
    vol.room.policy_generation += 1;
    vol.dirty = true;
    p.write(v, f, 0, &CONTENT, 2 * S).unwrap();
    p.commit(2 * S).unwrap();
    let ptr = p.file_reference(v, f, 0).unwrap().unwrap().0;
    let target = copies(p, &ptr)[0] * PAGE;
    p.create_snapshot_set(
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
    let id = p.snapshots(v).unwrap()[0].id;
    let reader = p.open_snapshot(id).unwrap();
    let before = p.integrity(v, f).unwrap();
    p.snapshot_read(&reader, f, 0, &mut [0; BLOCK]).unwrap();
    assert_eq!(p.integrity(v, f).unwrap(), before);
    job.disk.borrow_mut().corrupt(target, &[1]);
    p.snapshot_read(&reader, f, 0, &mut [0; BLOCK]).unwrap();
    assert_eq!(p.integrity(v, f).unwrap(), before);
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    assert_eq!(job.pool.integrity(v, f).unwrap(), before);
}

#[test]
fn a_repair_is_dated_only_by_the_validated_clock_it_was_given() {
    let mut job = queued();
    let progress = loop {
        match job.worker.step_at(&mut job.pool, 1, NOW) {
            Ok(RepairProgress::Checking) => continue,
            other => break other,
        }
    };
    assert_eq!(progress, Ok(RepairProgress::Verified));
    let dated = job.pool.integrity(job.vol, job.file).unwrap();
    assert_eq!(dated.state(), State::RepairedAndVerified);
    assert_eq!(dated.verified(), Verified::At(NOW));

    let mut job = queued();
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    let undated = job.pool.integrity(job.vol, job.file).unwrap();
    assert_eq!(undated.state(), State::RepairedAndVerified);
    assert_eq!(undated.verified(), Verified::ClockInvalid);
}

#[test]
fn a_status_query_never_queues_a_metadata_repair() {
    let mut job = clean_job();
    let p = &mut job.pool;
    let (v, f) = (job.vol, job.file);
    let before = p.repair_status();
    let root = p.vol(v).unwrap().disk_root.unwrap();
    let first = copies(p, &root)[0];
    job.disk.borrow_mut().corrupt(first * PAGE + 9, &[1]);
    p.cache = crate::btree::NodeCache::new();
    let evidence = p.integrity(v, f).unwrap();
    assert_eq!(evidence.file().object, f);
    assert_eq!(p.repair_status(), before);
    // An ordinary lookup of the same metadata does report the bad copy.
    p.cache = crate::btree::NodeCache::new();
    p.stat(v, f).unwrap();
    assert_eq!(p.repair_status().pending, before.pending + 1);
}

fn quarantined() -> Job {
    use crate::format::ledger::{Device, Exclusion, Ledger, Reason};
    let mut job = queued();
    let device = Device {
        pool: opts(0).pool_uuid,
        device: opts(0).device_uuid,
        blocks: MIN_POOL_BYTES / PAGE,
    };
    let exclusion = Exclusion {
        start: job.target / PAGE,
        blocks: 1,
        incident: 7,
        occurrences: 2,
        reason: Reason::Io,
    };
    let next = Ledger {
        generation: 2,
        exclusions: std::vec![exclusion],
    };
    let mut disk = job.pool.into_disk();
    for at in device.pages().unwrap() {
        disk.write(at * PAGE, &next.encode(device, at).unwrap())
            .unwrap();
        disk.flush().unwrap();
    }
    job.pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert_eq!(
        job.pool.read(job.vol, job.file, 0, &mut [0; BLOCK]),
        Ok(BLOCK)
    );
    job
}

// Evidence never feeds back into the queue: recording an outcome adds
// no rescan beyond the worker's own rule for that path. Losing the twin
// is one observation of the bad source plus the worker's one rescan.
#[test]
fn recording_evidence_never_moves_the_repair_epoch() {
    let mut no_source = queued();
    no_source.disk.borrow_mut().corrupt(no_source.source, &[1]);
    let mut rewrite = queued();
    let mut relocate = quarantined();
    for (job, progress, rescans) in [
        (&mut no_source, RepairProgress::NoSource, 2),
        (&mut rewrite, RepairProgress::Verified, 0),
        (&mut relocate, RepairProgress::Relocated, 1),
    ] {
        let epoch = job.pool.repair_epoch();
        assert_eq!(job.finish().0, Ok(progress));
        assert_eq!(job.pool.repair_epoch() - epoch, rescans, "{progress:?}");
    }
}
