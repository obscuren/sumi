//! Repair and scrub outcomes for health events, and repair dating (6I-8).
use super::*;
use sumi_kurafs::{RepairSubject, integrity::Verified};

/// Corrupts one copy of `f`'s block and reads it: one repair is queued.
/// A service volume keeps two copies, a file volume one.
fn queue_repair(pool: &mut Pool<Shared>, disk: &Shared, v: VolId, f: ObjId) -> usize {
    let off = locate(disk, |b| *b == DATA)[0] as usize;
    disk.0.borrow_mut().corrupt(off as u64, &[1]);
    let mut buf = [0; BLOCK];
    let _ = pool.read(v, f, 0, &mut buf);
    assert_eq!(pool.repair_status().pending, 1);
    off
}

fn repair(m: &mut Maintenance, pool: &mut Pool<Shared>, mut at: u64, wall: impl Fn(u64) -> u64) {
    for _ in 0..1000 {
        at += CONVERT_NS;
        m.turn(pool, || at, wall(at), true, false, || None).unwrap();
        if pool.repair_status().pending == 0 {
            return;
        }
    }
    panic!("repairs never drained");
}

#[test]
fn a_repair_reports_its_file_and_dates_the_verification() {
    let (mut pool, disk) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let at = finish(&mut m, &mut pool, 60 * SECOND);
    assert_eq!(m.take_signals(), [Signal::Scrub(Phase::Clean)]);
    assert!(m.take_signals().is_empty());
    let off = queue_repair(&mut pool, &disk, v, f);
    repair(&mut m, &mut pool, at, |at| UTC + at);
    assert_eq!(disk.0.borrow().image()[off..off + BLOCK], DATA);
    let signals = m.take_signals();
    let [Signal::Repair(RepairSubject::File(file), RepairProgress::Verified)] = signals[..] else {
        panic!("{signals:?}");
    };
    assert_eq!(
        (file.object, file.owner, file.snapshot),
        (f, ROOT.uid, None)
    );
    // Dated with the validated wall time of the turn, never as an unknown clock.
    let Verified::At(t) = pool.integrity(v, f).unwrap().verified() else {
        panic!("{:?}", pool.integrity(v, f).unwrap().verified());
    };
    assert!(t > UTC + at, "{t}");
    // The read paths share the mark the repair advanced.
    assert_eq!(m.wall().stamp(t - 1), 0);
}

#[test]
fn a_file_without_a_good_copy_is_reported_damaged() {
    let (mut pool, disk) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::File);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let at = finish(&mut m, &mut pool, 60 * SECOND);
    m.take_signals();
    queue_repair(&mut pool, &disk, v, f);
    repair(&mut m, &mut pool, at, |at| UTC + at);
    let signals = m.take_signals();
    let [Signal::Repair(RepairSubject::File(file), RepairProgress::NoSource)] = signals[..] else {
        panic!("{signals:?}");
    };
    assert_eq!(file.object, f);
}

#[test]
fn an_unset_clock_dates_a_repair_as_unknown() {
    let (mut pool, disk) = fresh();
    let (v, f) = add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let at = finish(&mut m, &mut pool, 60 * SECOND);
    queue_repair(&mut pool, &disk, v, f);
    // A clock reset to 1970 cannot date evidence.
    repair(&mut m, &mut pool, at, |_| 17);
    assert_eq!(
        pool.integrity(v, f).unwrap().verified(),
        Verified::ClockInvalid
    );
}

#[test]
fn unconfirmed_regions_after_a_restart_renew_the_device_warning_once() {
    use sumi_kurafs::{Mode, Reason};
    use sumi_kurafs_serve::health::{Dates, Health, Instances};
    let (mut pool, _) = fresh();
    add(&mut pool, 3, VolumeKind::Service);
    let mut m = Maintenance::new(&pool, 0, UTC);
    let at = finish(&mut m, &mut pool, 60 * SECOND);
    drop(m);
    let (disk, _) = exclude(pool, 3);
    let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
    assert!(pool.unscrubbed_exclusions() && pool.quarantined_regions() == 2);
    // The run that recorded them may have stopped before its warning.
    let mut h = Health::new(&pool, Instances::new(1, 2));
    h.observe(&pool, UTC + at);
    assert_eq!(h.deadline(&pool), Some(0));
    let dates = Dates {
        raw: UTC + at,
        wall: UTC + at,
    };
    assert_eq!(h.turn(&mut pool, 0, dates), Ok(true));
    let last = *pool.events_since(0).last().unwrap();
    assert_eq!(
        (last.reason, last.owner),
        (Reason::RepeatedDamage, u32::MAX)
    );
    h.observe(&pool, UTC + at);
    assert_eq!(h.deadline(&pool), None);
    // Once a clean pass confirmed them, a restart does not renew it.
    let mut m = Maintenance::new(&pool, at, UTC + at);
    finish_new_pass(&mut m, &mut pool, at);
    assert!(!pool.unscrubbed_exclusions());
    let mut h = Health::new(&pool, Instances::new(1, 2));
    h.observe(&pool, UTC + at);
    assert_eq!(h.deadline(&pool), None);
}

fn finish_new_pass(m: &mut Maintenance, pool: &mut Pool<Shared>, at: u64) {
    let old = pool.scrub_status().unwrap().operation;
    let mut now = at;
    while pool.scrub_status().unwrap().operation == old
        || state(pool.scrub_status()) != State::Clean
    {
        assert!(now < at + 10 * SECOND, "the pass was not brought forward");
        now += CONVERT_NS;
        turn(m, pool, now, true);
    }
}
