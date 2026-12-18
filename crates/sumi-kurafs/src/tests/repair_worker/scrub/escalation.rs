//! A failed local check escalates to a full pass. Only a clean pass that
//! walked every retained map confirms the device ledger it found.
use super::*;

// Status is answered from memory, including on a failed writer.
fn status_without_io(job: &mut Job) -> (Option<ScrubRecord>, crate::RepairStatus, bool) {
    job.disk.borrow_mut().start_attempts();
    let seen = (
        job.pool.scrub_status(),
        job.pool.repair_status(),
        job.pool.unscrubbed_exclusions(),
    );
    let _ = (job.pool.quarantined_regions(), job.pool.repair_epoch());
    assert!(job.disk.borrow_mut().take_attempts().is_empty());
    seen
}

#[test]
fn further_damage_after_a_clean_pass_escalates_until_another_clean_pass() {
    let mut job = fixture();
    let mut worker = ScrubWorker::default();
    job.pool.start_scrub([3; 16], NOW).unwrap();
    let (first, _) = finish(&mut worker, &mut job, NOW + S);
    assert_eq!(first.phase, Phase::Clean);
    let (_, _, escalated) = status_without_io(&mut job);
    assert!(!escalated);

    // Further damage reaches the same extent. Its local check fails to
    // read back the repair, publishes a device hold and stops the writer.
    let epoch = job.pool.repair_epoch();
    job.disk.borrow_mut().corrupt(job.target, &[1]);
    let mut buf = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut buf), Ok(BLOCK));
    assert!(job.pool.repair_epoch() > epoch);
    job.disk.borrow_mut().lose_next_write_at = Some(job.target);
    assert!(job.finish().0.is_err());
    assert!(job.pool.is_failed());
    let (row, repairs, _) = status_without_io(&mut job);
    assert_eq!(row, None);
    assert!(repairs.needs_rescan);

    // The reopened writer has no queue, but the newer ledger still
    // calls for a full pass despite the recent success.
    let mut job = restart(job, first);
    assert_eq!(job.pool.quarantined_regions(), 1);
    let (_, _, escalated) = status_without_io(&mut job);
    assert!(escalated);
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut buf), Ok(BLOCK));
    assert_eq!(job.finish().0, Ok(RepairProgress::Relocated));
    let relocated = job.pool.last_commit();
    let old = job.target;
    let ptr = job
        .pool
        .file_reference(job.vol, job.file, 0)
        .unwrap()
        .unwrap()
        .0;
    let fresh: Vec<u64> = copies(&job.pool, &ptr).iter().map(|c| c * PAGE).collect();
    assert!(!fresh.contains(&old));

    // The next pass walks the new allocation and the older map that
    // still reaches the retired replica. It cannot confirm the ledger.
    job.pool.start_scrub([4; 16], NOW + 2 * S).unwrap();
    let mut ops = Vec::new();
    let mut finished = false;
    for _ in 0..500 {
        let (progress, attempts) = turn(&mut worker, &mut job, 16, NOW + 3 * S);
        ops.extend(attempts);
        let (row, _, escalated) = status_without_io(&mut job);
        assert!(escalated);
        match progress {
            Ok(P::Checking) => assert_eq!(row.unwrap().phase, Phase::Active),
            Ok(P::Finished(_)) => {
                finished = true;
                break;
            }
            other => panic!("unexpected scrub progress {other:?}"),
        }
    }
    assert!(finished, "scrub never completed");
    for at in fresh.iter().chain([&old]) {
        assert!(ops.contains(&Attempt::Read(*at, BLOCK)), "omitted {at}");
    }
    let partial = job.pool.scrub_status().unwrap();
    assert_eq!(partial.phase, Phase::Unresolved);
    assert_eq!(partial.successful, first.successful);
    assert_eq!(partial.ledger, first.ledger);
    assert!(job.pool.unscrubbed_exclusions());

    // Once no retained root reaches the retired replica, a clean pass
    // confirms the hold and the weekly pace survives a restart.
    // `t` is an offset from NOW, as in the deletion tests.
    let mut t = 4 * S;
    retire_roots_before(&mut job, relocated, &mut t);
    let next = job.pool.start_scrub([5; 16], NOW + t).unwrap();
    let (done, _) = finish(&mut worker, &mut job, NOW + t + S);
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(done.successful.unwrap().commit, next.started);
    assert_eq!(done.ledger, job.pool.store.chunks().ledger().generation);
    assert!(done.ledger > first.ledger);
    let mut job = restart(job, done);
    let (_, _, escalated) = status_without_io(&mut job);
    assert!(!escalated);
    assert_eq!(job.pool.quarantined_regions(), 1);
}
