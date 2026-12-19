//! One validated clock per process (6I-4 review I1): the read paths share the scheduler's
//! mark, which a restart seeds from the durable scrub times.
use super::*;
use crate::maintenance::wall::FIRST;

#[test]
fn reads_share_the_seeded_mark_and_every_later_sample() {
    let (mut pool, _disk) = fresh();
    add(&mut pool, 3, VolumeKind::File);
    let mut m = Maintenance::new(&pool, 0, UTC);
    assert!(!turn(&mut m, &mut pool, 0, false));
    assert!(turn(&mut m, &mut pool, SECOND, false));
    finish(&mut m, &mut pool, SECOND);
    let success = pool.scrub_status().unwrap().success_ns.unwrap();
    assert!(success > FIRST);
    // A restart whose clock reads a valid but earlier time, 2000-01-01.
    let mut m = Maintenance::new(&pool, 0, FIRST);
    let mut read = m.wall();
    assert_eq!(
        read.stamp(FIRST),
        0,
        "a valid time before the durable record"
    );
    assert_eq!(read.stamp(success - 1), 0);
    // The scheduler samples a later time: the read path never dates earlier again.
    let later = success + 60 * SECOND;
    m.deadline(&pool, 1, later);
    assert_eq!(read.stamp(later - 1), 0);
    assert_eq!(read.stamp(later), later);
    // And a time the read path accepted is a floor for the scheduler.
    assert_eq!(read.stamp(later + 9), later + 9);
    assert_eq!(m.wall().stamp(later + 8), 0);
}
