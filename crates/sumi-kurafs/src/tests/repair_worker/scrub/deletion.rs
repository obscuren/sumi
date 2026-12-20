//! History can disappear while a pass is suspended. The pass may still
//! certify the cut it walked in full, walk a fresh cut from the start or
//! publish one failed attempt. A later pass always completes.
use super::*;
use crate::{SnapshotId, SnapshotKind, SnapshotRequest, format::BlockPtr, purge::Authorized};

const PRINCIPAL: u64 = 7;

// A file volume whose first extent only the new snapshot reaches. Its
// extents lie 1 MiB apart, so a removal drains one list entry each.
fn saved(
    job: &mut Job,
    name: &str,
    extents: u64,
    blocks: usize,
    unlink: bool,
) -> (SnapshotId, BlockPtr) {
    let v = job
        .pool
        .create_volume(name, [17; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let f = job
        .pool
        .create(v, ROOT_OBJ, b"a", ObjKind::File, ROOT, S)
        .unwrap();
    for at in 0..extents {
        job.pool
            .write(v, f, at << 20, &std::vec![5; blocks * BLOCK], S)
            .unwrap();
    }
    job.pool.commit(S).unwrap();
    let old = job.pool.file_reference(v, f, 0).unwrap().unwrap().0;
    let point = job
        .pool
        .create_snapshot_set(
            SnapshotRequest {
                members: &[v],
                principal: PRINCIPAL,
                set: [11; 16],
                kind: SnapshotKind::Manual,
                label: b"",
                utc_ns: Some(S),
                bucket: 0,
            },
            S,
            || Ok([12; 16]),
        )
        .unwrap()
        .members[0];
    if unlink {
        job.pool.unlink(v, ROOT_OBJ, b"a", 2 * S).unwrap();
    } else {
        job.pool.write(v, f, 0, &[6; BLOCK], 2 * S).unwrap();
    }
    job.pool.commit(2 * S).unwrap();
    (point, old)
}

fn observe(job: &mut Job) -> crate::scan::Observation {
    let mut scan = Scan::default();
    (0..5000)
        .find_map(|_| scan.step(&mut job.pool, 16).unwrap())
        .unwrap()
}

// Finish the pass, committing whenever background work blocks it.
// Count the turns that blocked or dropped a stale walk.
fn settle(
    worker: &mut ScrubWorker,
    job: &mut Job,
    t: &mut u64,
) -> (ScrubRecord, usize, Vec<Attempt>) {
    let (mut blocked, mut ops) = (0, Vec::new());
    for _ in 0..2000 {
        let (progress, attempts) = turn(worker, job, 16, NOW + *t);
        ops.extend(attempts);
        match progress {
            Ok(P::Checking) => {}
            Ok(P::Stale) => blocked += 1,
            Ok(P::Blocked) => {
                blocked += 1;
                *t += 10 * S;
                job.pool.commit(*t).unwrap();
            }
            Ok(P::Finished(_)) => return (job.pool.scrub_status().unwrap(), blocked, ops),
            other => panic!("unexpected scrub progress {other:?}"),
        }
    }
    panic!("scrub never completed");
}

#[test]
fn removal_after_the_walk_reached_a_snapshot_certifies_only_that_cut() {
    let mut job = fixture();
    let (point, old) = saved(&mut job, "data", 12, 1, true);
    let at = copies(&job.pool, &old)[0] * PAGE;
    let active = job.pool.start_scrub([3; 16], NOW).unwrap();
    // Independently identify the cut the pass will walk.
    let expected = observe(&mut job);
    assert!(expected.clean());
    let mut worker = ScrubWorker::default();
    assert!((0..5000).any(|_| {
        let (progress, ops) = turn(&mut worker, &mut job, 1, NOW);
        assert_eq!(progress, Ok(P::Checking));
        ops.contains(&Attempt::Read(at, old.blocks as usize * BLOCK))
    }));
    job.pool
        .remove_snapshot(point, PRINCIPAL, [40; 16], 3 * S)
        .unwrap();
    // The pass cannot publish while the drain is outstanding. Only the
    // blocked turns below let it advance.
    let mut t = 3 * S;
    job.pool.commit(t).unwrap();
    assert!(job.pool.has_background_work());
    let (done, blocked, _) = settle(&mut worker, &mut job, &mut t);
    assert!(blocked > 0);
    assert!(!job.pool.has_background_work());
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(
        done.successful,
        Some(ScrubCut {
            commit: active.started,
            digest: expected.digest
        })
    );
    assert_eq!(done.blocks_verified, expected.report.blocks_verified);
    assert!(active.started < job.pool.last_commit());

    let next = job.pool.start_scrub([4; 16], NOW + t).unwrap();
    let (later, _, _) = settle(&mut worker, &mut job, &mut t);
    assert_eq!(later.phase, Phase::Clean);
    assert_eq!(later.successful.unwrap().commit, next.started);
}

#[test]
fn purge_mid_walk_restarts_the_walk_on_the_purged_cut() {
    let mut job = fixture();
    saved(&mut job, "v", 1, 1, false);
    let mut worker = ScrubWorker::default();
    let active = job.pool.start_scrub([3; 16], NOW).unwrap();
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Checking));
    let review = job.pool.review_purge("v", "a").unwrap();
    let mut op = [37; 16];
    op[..8].copy_from_slice(&job.pool.last_commit().to_le_bytes());
    let mut t = 3 * S;
    let purged = job
        .pool
        .purge_authorized(Authorized {
            volume: "v",
            path: "a",
            review: &review,
            actor: PRINCIPAL as u32,
            op,
            now: t,
            request_hash: [39; 32],
        })
        .unwrap();
    assert!(purged > active.started);
    // The reload drops the suspended walk. Its replacement pins and
    // walks the purged cut from the start.
    let (done, dropped, _) = settle(&mut worker, &mut job, &mut t);
    assert!(dropped > 0);
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(done.started, active.started);
    assert!(done.successful.unwrap().commit >= purged);
    assert!(!job.pool.repair_status().needs_rescan);
}

#[test]
fn a_large_removal_mid_walk_fails_once_then_a_fresh_pass_completes() {
    let mut job = fixture();
    let (point, _) = saved(&mut job, "data", 5, 32, true);
    let mut worker = ScrubWorker::default();
    job.pool.start_scrub([3; 16], NOW).unwrap();
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Checking));
    let mut t = 3 * S;
    job.pool
        .remove_snapshot(point, PRINCIPAL, [40; 16], t)
        .unwrap();
    // Releasing the drained extents exceeds the pin's budget once the
    // ring has advanced past the pinned cut.
    for _ in 0..80 {
        t += 10 * S;
        job.pool.commit(t).unwrap();
    }
    assert!(!job.pool.has_background_work());
    let (failed, _, _) = settle(&mut worker, &mut job, &mut t);
    assert_eq!(failed.phase, Phase::Failed);
    assert_eq!((failed.attempted, failed.successful), (None, None));
    assert_eq!((failed.blocks_verified, failed.findings), (0, 0));
    assert!(job.pool.repair_status().needs_rescan);

    let next = job.pool.start_scrub([4; 16], NOW + t).unwrap();
    let (done, _, _) = settle(&mut worker, &mut job, &mut t);
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(done.successful.unwrap().commit, next.started);
    assert!(!job.pool.repair_status().needs_rescan);
}

#[test]
fn a_snapshot_only_fault_keeps_full_passes_unresolved_until_the_snapshot_is_gone() {
    let mut job = fixture();
    let (point, old) = saved(&mut job, "data", 1, 1, false);
    let mut t = 3 * S;
    let last = job.pool.last_commit();
    retire_roots_before(&mut job, last, &mut t);
    let at = copies(&job.pool, &old)[0] * PAGE;
    job.disk.borrow_mut().corrupt(at, &[1]);
    let mut worker = ScrubWorker::default();
    job.pool.start_scrub([3; 16], NOW + t).unwrap();
    let (bad, _, ops) = settle(&mut worker, &mut job, &mut t);
    assert!(ops.contains(&Attempt::Read(at, BLOCK)));
    assert_eq!(bad.phase, Phase::Unresolved);
    assert!(bad.findings > 0);

    job.pool
        .remove_snapshot(point, PRINCIPAL, [40; 16], t)
        .unwrap();
    for drained in 0.. {
        if !job.pool.has_background_work() {
            break;
        }
        assert!(drained < 400, "snapshot drain never finished");
        t += 10 * S;
        job.pool.commit(t).unwrap();
    }
    let last = job.pool.last_commit();
    retire_roots_before(&mut job, last, &mut t);
    let next = job.pool.start_scrub([4; 16], NOW + t).unwrap();
    let (done, _, _) = settle(&mut worker, &mut job, &mut t);
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(done.successful.unwrap().commit, next.started);
}
