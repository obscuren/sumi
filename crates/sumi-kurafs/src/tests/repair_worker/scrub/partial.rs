//! Neither an uncommitted write nor a torn commit can enter a certified
//! cut. The pass publishes only after the foreground state is durable.
use super::*;

#[test]
fn dirty_and_torn_writes_never_enter_a_certified_cut() {
    let mut job = fixture();
    let active = job.pool.start_scrub([3; 16], NOW).unwrap();
    let mut scan = Scan::default();
    let expected = (0..500)
        .find_map(|_| scan.step(&mut job.pool, 16).unwrap())
        .unwrap();
    assert!(expected.clean());
    let mut worker = ScrubWorker::default();
    assert_eq!(turn(&mut worker, &mut job, 1, NOW).0, Ok(P::Checking));

    // A partial overwrite stays in memory. The suspended walk may finish
    // reading, but neither it nor a fresh worker can publish over it.
    job.pool
        .write(job.vol, job.file, 100, &[9; 300], 2 * S)
        .unwrap();
    let first = (0..500)
        .map(|_| turn(&mut worker, &mut job, 16, NOW + S).0)
        .find(|progress| *progress != Ok(P::Checking));
    assert_eq!(first, Some(Ok(P::Blocked)));
    for _ in 0..3 {
        assert_eq!(turn(&mut worker, &mut job, 16, NOW + S).0, Ok(P::Blocked));
    }
    let (fresh, ops) = turn(&mut ScrubWorker::default(), &mut job, 16, NOW + S);
    assert_eq!(fresh, Ok(P::Blocked));
    assert!(ops.is_empty());
    assert_eq!(job.pool.scrub_status(), Some(active));

    // Power fails after the commit wrote only part of its blocks.
    job.disk.borrow_mut().arm_cut_after(1);
    assert!(job.pool.commit(2 * S).is_err());
    let mut job = restart(job, active);
    assert_eq!(job.pool.last_commit(), active.started);
    let mut buf = [0; BLOCK];
    assert_eq!(job.pool.read(job.vol, job.file, 0, &mut buf), Ok(BLOCK));
    assert_eq!(buf, CONTENT);
    let (done, _) = finish(&mut ScrubWorker::default(), &mut job, NOW + 2 * S);
    assert_eq!(done.phase, Phase::Clean);
    assert_eq!(
        done.successful,
        Some(ScrubCut {
            commit: active.started,
            digest: expected.digest
        })
    );
    assert_eq!(done.blocks_verified, expected.report.blocks_verified);
}
