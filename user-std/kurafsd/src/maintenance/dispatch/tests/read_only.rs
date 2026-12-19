//! A read-only mount (6I-10, the test argument `mount_read_only`) runs no maintenance: a
//! scrub, a repair or a conversion would each write. The loop neither tries one (whose
//! refusal would stop the service) nor wakes for one.
use super::*;
use sumi_kurafs::Mode;

#[test]
fn a_read_only_mount_runs_and_wakes_for_no_maintenance() {
    let (mut pool, disk) = fresh();
    add(&mut pool, 3, VolumeKind::Service);
    // Never scrubbed: a writable mount starts the pass on its first quiet turn.
    let writes = disk.0.borrow().writes();
    let mut pool = Pool::open(pool.into_disk(), Mode::ReadOnly).unwrap();
    pool.observe_read_only_mount().unwrap();
    let mut m = Maintenance::new(&pool, 0, UTC);
    for mono in [0, SECOND, WEEK, 4 * WEEK] {
        assert_eq!(m.deadline(&pool, mono, UTC + mono), None, "{mono}");
        assert!(!turn(&mut m, &mut pool, mono, false), "{mono}");
    }
    assert_eq!(pool.scrub_status(), None);
    assert_eq!(disk.0.borrow().writes(), writes);
    // The same pool, writable, starts it.
    let mut pool = Pool::open(pool.into_disk(), Mode::ReadWrite).unwrap();
    let mut m = Maintenance::new(&pool, 0, UTC);
    assert!(!turn(&mut m, &mut pool, 0, false));
    assert!(turn(&mut m, &mut pool, SECOND, false));
    assert_eq!(state(pool.scrub_status()), State::Active);
}
