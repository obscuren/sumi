//! An administrator's scrub controls as the dispatch loop observes them,
//! and a stop in the middle of a pass. The request handler of milestone 6I
//! will call `start_scrub` and `control_scrub`; the loop sees only the row.
use super::*;
use sumi_kurafs::Mode;

const HOUR: u64 = 3600 * SECOND;

fn reopen(pool: Pool<Shared>) -> Pool<Shared> {
    Pool::open(pool.into_disk(), Mode::ReadWrite).unwrap()
}

#[test]
fn a_manual_start_brings_a_pass_forward_and_a_pause_outlives_a_restart() {
    let (mut pool, _) = fresh();
    add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let done = finish(&mut m, &mut pool, 60 * SECOND);
    let clean = pool.scrub_status().unwrap();
    // The calendar has nothing to do for a week.
    let soon = done + HOUR;
    assert!(m.deadline(&pool, soon, UTC + soon).unwrap() >= done + WEEK - SECOND);
    assert!(!turn(&mut m, &mut pool, soon, true));
    // An explicit start runs now, under foreground load, not next week.
    let started = pool.start_scrub([8; 16], UTC + soon).unwrap();
    assert_eq!(m.deadline(&pool, soon, UTC + soon), Some(soon));
    assert!(turn(&mut m, &mut pool, soon, true));
    assert_eq!(pool.scrub_status(), Some(started));
    let paused = pool
        .control_scrub(started, ScrubAction::Pause, UTC + soon)
        .unwrap();
    assert_eq!(m.deadline(&pool, soon, UTC + soon), None);
    drop(m);
    // A restart two weeks later, when the calendar is overdue, keeps the
    // pause and neither scans nor starts a new pass.
    let later = soon + 2 * WEEK;
    let mut pool = reopen(pool);
    assert_eq!(pool.scrub_status(), Some(paused));
    let mut m = Maintenance::new(&pool, later, UTC + later);
    assert_eq!(m.deadline(&pool, later, UTC + later), None);
    assert!(!turn(&mut m, &mut pool, later, false));
    assert_eq!(pool.scrub_status(), Some(paused));
    // Resuming after the restart runs at once and finishes the same run.
    let resumed = pool
        .control_scrub(paused, ScrubAction::Resume, UTC + later)
        .unwrap();
    assert_eq!(m.deadline(&pool, later, UTC + later), Some(later));
    finish(&mut m, &mut pool, later);
    let row = pool.scrub_status().unwrap();
    assert_eq!(row.operation, started.operation);
    assert!(row.successful.unwrap().commit >= resumed.started);
    assert!(row.success_ns.unwrap() > clean.success_ns.unwrap());
}

#[test]
fn a_stop_mid_scan_keeps_the_pass_uncertified_and_each_restart_rescans() {
    let (mut pool, disk) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::Service);
    for n in 1..24 {
        pool.write(v, f, n * 4 * BLOCK as u64, &DATA, UTC).unwrap();
    }
    pool.commit(UTC).unwrap();
    let mut m = Maintenance::new(&pool, 0, UTC);
    let mut at = finish(&mut m, &mut pool, 60 * SECOND);
    let prior = pool.scrub_status().unwrap();
    let started = pool.start_scrub([8; 16], UTC + at).unwrap();
    let mut closed = pool.last_commit();
    // Two stops, each after a few scan turns and a foreground write.
    for stop in 0..2u8 {
        for _ in 0..3 {
            at += CONVERT_NS;
            assert!(turn(&mut m, &mut pool, at, true));
            assert_eq!(pool.scrub_status(), Some(started), "stop {stop}");
        }
        pool.write(v, f, 0, &[stop; BLOCK], UTC + at).unwrap();
        // A STOP drops the maintenance state without another turn. Its
        // final commit then carries only the foreground change.
        let writes = disk.0.borrow().writes();
        drop(m);
        pool.commit(UTC + at).unwrap();
        assert!(disk.0.borrow().writes() > writes);
        closed = pool.last_commit();
        pool = reopen(pool);
        // Nothing of the partial walk was kept or certified.
        let row = pool.scrub_status().unwrap();
        assert_eq!(row, started);
        assert_eq!(row.phase, Phase::Active);
        assert_eq!((row.attempted, row.blocks_verified), (None, 0));
        assert_eq!(row.successful, prior.successful);
        // The restart resumes the same run after a short grace period.
        m = Maintenance::new(&pool, at, UTC + at);
        assert_eq!(m.deadline(&pool, at, UTC + at), Some(at + 60 * SECOND));
        at += 60 * SECOND;
    }
    finish(&mut m, &mut pool, at);
    let row = pool.scrub_status().unwrap();
    assert_eq!(row.operation, started.operation);
    // The certified cut includes the last foreground change before the
    // final walk, and not just the generation the run started on.
    assert!(row.successful.unwrap().commit >= closed);
    assert!(row.blocks_verified > 24);
    let mut buf = [0; BLOCK];
    assert_eq!(pool.read(v, f, 0, &mut buf), Ok(BLOCK));
    assert_eq!(buf, [1; BLOCK]);
}
