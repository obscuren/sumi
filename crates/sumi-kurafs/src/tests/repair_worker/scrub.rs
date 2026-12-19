//! A scrub reports the cut that was actually inspected. A repair must
//! be followed by a new pass before the success record advances.
use super::*;
use crate::{
    scan::Scan,
    scrub::{Phase, ScrubAction::*, ScrubCut, ScrubProgress as P, ScrubRecord, ScrubWorker},
};

mod deletion;
mod escalation;
mod partial;

const NOW: u64 = 1_800_000_000_000_000_000;

fn fixture() -> Job {
    let mut job = queued();
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    assert_eq!(job.pool.repair_status().pending, 0);
    job
}

fn turn(
    worker: &mut ScrubWorker,
    job: &mut Job,
    budget: usize,
    now: u64,
) -> (Result<P, Error>, Vec<Attempt>) {
    let before = job.pool.scrub_status();
    job.disk.borrow_mut().start_attempts();
    let result = worker.step(&mut job.pool, budget, now);
    let ops = job.disk.borrow_mut().take_attempts();
    if let Ok(progress) = &result {
        match progress {
            P::Finished(phase) => assert_eq!(job.pool.scrub_status().unwrap().phase, *phase),
            _ => {
                reads_only(&ops);
                assert_eq!(job.pool.scrub_status(), before);
            }
        }
    }
    (result, ops)
}

fn finish(worker: &mut ScrubWorker, job: &mut Job, now: u64) -> (ScrubRecord, Vec<Attempt>) {
    let mut ops = Vec::new();
    for _ in 0..500 {
        let (progress, attempts) = turn(worker, job, 16, now);
        ops.extend(attempts);
        match progress {
            Ok(P::Checking) => {}
            Ok(P::Finished(_)) => return (job.pool.scrub_status().unwrap(), ops),
            other => panic!("unexpected scrub progress {other:?}"),
        }
    }
    panic!("scrub never completed");
}

fn restart(mut job: Job, expected: ScrubRecord) -> Job {
    let device = job.pool.into_disk();
    let disk = job.disk.borrow().power_cut(&mut Rng::new(73));
    *job.disk.borrow_mut() = disk;
    job.pool = Pool::open(device, Mode::ReadWrite).unwrap();
    job.disk.borrow_mut().start_attempts();
    assert_eq!(job.pool.scrub_status(), Some(expected));
    assert!(job.disk.borrow_mut().take_attempts().is_empty());
    job
}

// Commit until every kept root is at or after `commit`. `t` is an
// offset from NOW, and the commits are dated NOW plus it.
fn retire_roots_before(job: &mut Job, commit: u64, t: &mut u64) {
    for _ in 0..400 {
        if job.pool.kept_roots().iter().all(|r| r.commit >= commit) {
            return;
        }
        *t += 10 * S;
        job.pool.commit(NOW + *t).unwrap();
    }
    panic!("older roots never retired");
}

#[test]
fn foreground_overwrite_never_acquires_earlier_coverage() {
    let mut job = fixture();
    let mut worker = ScrubWorker::default();
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Idle));
    let active = job.pool.start_scrub([3; 16], NOW).unwrap();
    // Independently identify the cut before the writer changes it.
    let mut scan = Scan::default();
    let expected = (0..500)
        .find_map(|_| scan.step(&mut job.pool, 16).unwrap())
        .unwrap();
    assert!(expected.clean());
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Checking));
    job.pool
        .write(job.vol, job.file, 0, &[9; BLOCK], NOW + S)
        .unwrap();
    let current = job.pool.commit(NOW + S).unwrap();
    let ptr = job
        .pool
        .file_reference(job.vol, job.file, 0)
        .unwrap()
        .unwrap()
        .0;
    let new = copies(&job.pool, &ptr)[1] * PAGE;
    job.disk.borrow_mut().corrupt(new, &[1]);
    let (done, ops) = finish(&mut worker, &mut job, NOW + 2 * S);
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(
        done.successful,
        Some(ScrubCut {
            commit: active.started,
            digest: expected.digest
        })
    );
    assert_eq!(done.blocks_verified, expected.report.blocks_verified);
    assert!(done.successful.unwrap().commit < current);
    assert!(ops.contains(&Attempt::Read(job.source, BLOCK)));
    assert!(!ops.contains(&Attempt::Read(new, BLOCK)));

    let mut job = restart(job, done);
    let next = job.pool.start_scrub([4; 16], NOW + 3 * S).unwrap();
    let (later, ops) = finish(&mut worker, &mut job, NOW + 4 * S);
    assert!(ops.contains(&Attempt::Read(new, BLOCK)));
    assert_eq!(later.phase, Phase::Unresolved);
    assert_eq!(later.attempted.unwrap().commit, next.started);
    assert_eq!(later.successful, done.successful);
    assert_eq!(later.success_ns, done.success_ns);
}

#[test]
fn suspended_walk_cannot_survive_pause_resume_or_cancellation() {
    let mut job = fixture();
    let mut worker = ScrubWorker::default();
    let active = job.pool.start_scrub([3; 16], NOW).unwrap();
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Checking));
    let paused = job.pool.control_scrub(active, Pause, NOW).unwrap();
    assert_eq!(
        turn(&mut ScrubWorker::default(), &mut job, 1, NOW).0,
        Ok(P::Paused)
    );
    // The original worker missed the paused state entirely.
    let resumed = job.pool.control_scrub(paused, Resume, NOW).unwrap();
    assert!(resumed.started > active.started);
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Stale));
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Checking));
    let cancelled = job.pool.control_scrub(resumed, Cancel, NOW).unwrap();
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Stale));
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Idle));
    assert!(job.pool.pin_scrub().is_ok());
    let job = restart(job, cancelled);
    assert_eq!(job.pool.scrub_status().unwrap().phase, Phase::Cancelled);
    assert_eq!(cancelled.successful, None);
}

#[test]
fn active_restarts_revisit_previously_read_bytes_on_the_same_cut() {
    let mut job = fixture();
    let active = job.pool.start_scrub([3; 16], NOW).unwrap();
    let mut worker = ScrubWorker::default();
    for _ in 0..2 {
        // Interrupt *after* reading a good replica, with more work still pending.
        let observed = (0..5000).any(|_| {
            let (progress, ops) = turn(&mut worker, &mut job, 1, NOW);
            assert_eq!(progress, Ok(P::Checking));
            ops.contains(&Attempt::Read(job.source, BLOCK))
        });
        assert!(observed);
        job = restart(job, active);
        assert_eq!(job.pool.last_commit(), active.started);
        let (progress, ops) = turn(&mut worker, &mut job, 1, NOW);
        assert_eq!(progress, Ok(P::Stale));
        assert!(ops.is_empty());
    }
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    let (done, ops) = finish(&mut worker, &mut job, NOW + S);
    assert!(ops.contains(&Attempt::Read(job.source, BLOCK)));
    assert_eq!(done.phase, Phase::Unresolved);
    assert_eq!(done.attempted.unwrap().commit, active.started);
    assert_eq!(done.successful, None);
    assert_eq!(done.success_ns, None);
}

#[test]
fn unresolved_second_copy_is_repaired_only_after_publication_and_rechecked() {
    let mut job = fixture();
    let mut worker = ScrubWorker::default();
    job.pool.start_scrub([3; 16], NOW).unwrap();
    let (prior, _) = finish(&mut worker, &mut job, NOW + S);
    assert_eq!(prior.phase, Phase::Clean);
    assert_eq!(prior.success_ns, Some(NOW + S));
    job.disk.borrow_mut().corrupt(job.source, &[1]);
    job.pool.start_scrub([4; 16], NOW + 2 * S).unwrap();
    let (bad, ops) = finish(&mut worker, &mut job, NOW + 3 * S);
    assert_eq!(bad.phase, Phase::Unresolved);
    assert!(bad.findings > 0);
    assert_eq!(bad.attempt_ns, Some(NOW + 3 * S));
    assert_eq!(bad.success_ns, prior.success_ns);
    assert_eq!(bad.successful, prior.successful);
    for off in [job.source, job.target] {
        assert!(ops.contains(&Attempt::Read(off, BLOCK)));
        for op in &ops {
            if let Attempt::Write(at, len) = *op {
                assert!(at + len as u64 <= off || at >= off + PAGE);
            }
        }
    }
    assert_ne!(job.durable(job.source), CONTENT);
    assert_eq!(job.pool.repair_status().pending, 1);
    assert_eq!(job.finish().0, Ok(RepairProgress::Verified));
    assert_eq!(job.durable(job.source), CONTENT);
    assert_eq!(job.pool.scrub_status(), Some(bad));
    let mut job = restart(job, bad);
    let next = job.pool.start_scrub([5; 16], NOW + 4 * S).unwrap();
    let (done, ops) = finish(&mut worker, &mut job, NOW + 5 * S);
    assert!(ops.contains(&Attempt::Read(job.source, BLOCK)));
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(done.success_ns, Some(NOW + 5 * S));
    assert_eq!(done.successful.unwrap().commit, next.started);
    assert_eq!(job.pool.repair_status().pending, 0);
    restart(job, done);
}

#[test]
fn failed_result_flush_cannot_turn_partial_work_into_success() {
    let mut job = fixture();
    let active = job.pool.start_scrub([3; 16], NOW).unwrap();
    let mut worker = ScrubWorker::default();
    job.disk.borrow_mut().fail_flush_after(0);
    for _ in 0..500 {
        let (progress, ops) = turn(&mut worker, &mut job, 16, NOW + S);
        match progress {
            Ok(P::Checking) => continue,
            Err(Error::Disk(DiskError::Io)) => {
                assert!(ops.contains(&Attempt::Flush));
                break;
            }
            other => panic!("lost result acknowledged: {other:?}"),
        }
    }
    assert!(job.pool.is_failed());
    assert_eq!(job.pool.scrub_status(), None);
    let mut job = restart(job, active);
    let (done, ops) = finish(&mut ScrubWorker::default(), &mut job, NOW + 2 * S);
    assert!(ops.contains(&Attempt::Read(job.source, BLOCK)));
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(done.success_ns, Some(NOW + 2 * S));
}

#[test]
fn late_foreground_damage_overrides_a_suspended_clean_scan() {
    let mut job = fixture();
    let mut worker = ScrubWorker::default();
    job.pool.start_scrub([3; 16], NOW).unwrap();
    let (prior, _) = finish(&mut worker, &mut job, NOW + S);
    assert_eq!(prior.phase, Phase::Clean);
    let active = job.pool.start_scrub([4; 16], NOW + 2 * S).unwrap();
    assert!((0..5000).any(|_| {
        let (progress, ops) = turn(&mut worker, &mut job, 1, NOW + 2 * S);
        assert_eq!(progress, Ok(P::Checking));
        ops.contains(&Attempt::Read(job.source, BLOCK))
    }));
    // A foreground request discovers new damage after this extent's
    // checkpoint. The repair queue drains without changing either root.
    for off in [job.source, job.target] {
        job.disk.borrow_mut().corrupt(off, &[1]);
    }
    let mut buf = [0; BLOCK];
    assert!(job.pool.read(job.vol, job.file, 0, &mut buf).is_err());
    assert_eq!(job.pool.repair_status().pending, 2);
    // Even a completed scan waits for outstanding repair decisions.
    let first = (0..500)
        .map(|_| turn(&mut worker, &mut job, 16, NOW + 2 * S).0)
        .find(|progress| *progress != Ok(P::Checking));
    assert_eq!(first, Some(Ok(P::Blocked)));
    for _ in 0..2 {
        assert_eq!(job.finish().0, Ok(RepairProgress::NoSource));
    }
    assert_eq!(job.pool.last_commit(), active.started);
    assert_eq!(job.pool.repair_status().pending, 0);
    assert!(job.pool.repair_status().needs_rescan);
    let (latest, _) = finish(&mut worker, &mut job, NOW + 3 * S);
    assert_eq!(latest.phase, Phase::Unresolved);
    assert!(latest.findings > 0);
    assert_eq!(latest.successful, prior.successful);
    assert_eq!(latest.success_ns, prior.success_ns);
    assert!(job.pool.repair_status().needs_rescan);
}

#[test]
fn retired_faults_never_enter_a_new_publication_as_current_damage() {
    use crate::ring::RECENT_SLOTS;
    for wraps in [RECENT_SLOTS - 1, 2 * RECENT_SLOTS + 1] {
        let mut job = fixture();
        let mut worker = ScrubWorker::default();
        let active = job.pool.start_scrub([3; 16], NOW).unwrap();
        job.disk.borrow_mut().corrupt(job.source, &[1]);
        assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Checking));
        job.pool
            .write(job.vol, job.file, 0, &[9; BLOCK], NOW + S)
            .unwrap();
        for n in 1..=wraps as u64 {
            job.pool.commit(NOW + n * 10 * S).unwrap();
        }
        let held = |p: &Pool<Shared>| p.kept_roots().iter().any(|r| r.commit == active.started);
        assert_eq!(held(&job.pool), wraps < RECENT_SLOTS);
        let (done, _) = finish(&mut worker, &mut job, NOW + (wraps as u64 + 1) * 10 * S);
        assert_eq!(done.phase, Phase::Unresolved);
        assert!(!held(&job.pool));
        assert!(job.pool.repair_status().needs_rescan);
        let (result, ops) = job.finish();
        reads_only(&ops);
        assert_eq!(result, Ok(RepairProgress::Idle));
        assert!(!job.pool.is_failed());
        job.pool
            .write(job.vol, job.file, 0, &[8; BLOCK], NOW + 2000 * S)
            .unwrap();
        job.pool.commit(NOW + 2000 * S).unwrap();
    }
}
