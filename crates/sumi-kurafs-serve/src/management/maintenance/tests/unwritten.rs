//! A known fault needs no client change to be recorded (K-I2): a clean stop and the
//! background commit timer commit for it, and a commit that found no room for it is tried
//! again one interval later.
use super::degraded::{health, refused, repair, word};
use super::*;
use crate::Mono;
use sumi_kurafs::RepairProgress;

/// The monotonic clock in these tests, far from [`NOW`], the wall clock.
const MONO: Mono = Mono(100_000_000_000);

/// A refusal dirties nothing, yet a clean stop records it: the restart is still degraded.
#[test]
fn a_clean_stop_with_nothing_to_commit_records_a_refusal() {
    let (mut fs, disk, ..) = refused();
    assert_eq!(fs.pool().dirty_blocks(), 0);
    assert_eq!(fs.changed_calls(), 0);
    assert!(fs.pool().fault_unwritten());
    let before = fs.pool().last_commit();
    assert_eq!(fs.close(NOW), Ok(before + 1));
    assert!(!fs.pool().fault_unwritten());
    // Nothing more to record: a second stop writes nothing.
    assert_eq!(fs.close(NOW), Ok(before + 1));
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(fs.pool().repair_status().refused, 0);
    assert!(fs.pool().fault_recorded());
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
}

/// A running service commits soon after a refusal on an idle pool, through the background
/// commit timer, so the mark does not wait for a client write or a stop.
#[test]
fn a_running_service_records_a_refusal_at_its_next_background_commit() {
    let (mut fs, disk, ..) = refused();
    assert_eq!(fs.next_commit_at(), Some(Mono(0)));
    assert!(fs.commit_due(MONO));
    fs.commit(NOW).unwrap();
    assert!(!fs.pool().fault_unwritten());
    assert_eq!(fs.next_commit_at(), None, "nothing left to commit for");
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
}

/// A background commit that found no room for the mark leaves it unwritten: the timer tries
/// again one interval after that attempt, never at once, so it never busy-loops.
#[test]
fn a_mark_without_room_is_tried_again_one_interval_later() {
    let (mut fs, ..) = refused();
    fs.mark_without_room = true;
    assert_eq!(fs.next_commit_at(), Some(Mono(0)));
    fs.tick(MONO);
    fs.commit(NOW).unwrap();
    assert_eq!(fs.next_commit_at(), Some(MONO + crate::COMMIT_INTERVAL_NS));
    assert!(!fs.commit_due(MONO + 1));
    assert!(fs.commit_due(MONO + crate::COMMIT_INTERVAL_NS));
    fs.mark_without_room = false;
    fs.commit(NOW + crate::COMMIT_INTERVAL_NS).unwrap();
    assert_eq!(fs.next_commit_at(), None);
}

/// Two two-copy files, `f` and `g`, each with one copy damaged on disk, on a new mount.
fn two_copy_faults() -> (Fs<Device>, VolId, ObjId, ObjId) {
    let (mut fs, disk, v, f) = fresh(1);
    let copies = change(&fs, Op::Copies, "home/test", 2);
    execute(&mut fs, &copies).unwrap();
    let g = fs
        .pool_mut()
        .create(v, ROOT_OBJ, b"other", ObjKind::File, ROOT, NOW)
        .unwrap();
    fs.pool_mut().write(v, f, 0, &[0x71; BLOCK], NOW).unwrap();
    fs.pool_mut().write(v, g, 0, &[0x72; BLOCK], NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    drop(fs);
    corrupt(&disk, &[0x71; BLOCK]);
    corrupt(&disk, &[0x72; BLOCK]);
    (mount(&disk, Mode::ReadWrite), v, f, g)
}

/// Read `f` (the other copy answers): an unsaved live finding and a pending repair.
fn fault(fs: &mut Fs<Device>, v: VolId, f: ObjId) {
    let mut buf = [0; 16];
    fs.pool_mut().read(v, f, 0, &mut buf).unwrap();
    assert_eq!(fs.pool().repair_status().pending, 1);
    assert!(fs.pool().fault_unwritten() && fs.pool().repair_runnable());
}

/// A fresh fault on a two-copy file leaves an unsaved live finding and a pending repair. The
/// timer lets the worker settle the request before a commit would drop it (design Q6), at
/// most one interval: the repair runs first, and the pool is healthy after the commit. A
/// later fault waits from when it is first seen.
#[test]
fn a_known_fault_waits_for_a_runnable_repair() {
    let (mut fs, v, f, g) = two_copy_faults();
    fault(&mut fs, v, f);
    let before = fs.pool().last_commit();
    assert!(!fs.commit_due(MONO));
    let bound = MONO + crate::COMMIT_INTERVAL_NS;
    assert_eq!(fs.next_commit_at(), Some(bound));
    assert!(!fs.commit_due(Mono(bound.0 - 1)));
    assert!(fs.commit_due(bound), "a waiting fault is bounded");
    assert!(matches!(
        repair(&mut fs),
        RepairProgress::Verified | RepairProgress::Relocated
    ));
    assert_eq!(
        fs.pool().last_commit(),
        before,
        "the repair ran before any commit"
    );
    assert_eq!(fs.pool().repair_status().pending, 0);
    assert!(!fs.commit_due(MONO + 1));
    fs.commit(NOW + 1).unwrap();
    assert_eq!(health(&mut fs), word(PoolState::Healthy));
    let later = MONO + 7 * crate::COMMIT_INTERVAL_NS;
    fault(&mut fs, v, g);
    assert!(!fs.commit_due(later));
    assert_eq!(fs.next_commit_at(), Some(later + crate::COMMIT_INTERVAL_NS));
}

/// A wait belongs to one filling of the repair queue. With no commit and no `commit_due` call
/// after a repair drains the queue, a second fault still waits one interval from its own
/// arrival, not from the first fault's.
#[test]
fn a_second_fault_waits_from_its_own_arrival() {
    let (mut fs, v, f, g) = two_copy_faults();
    fault(&mut fs, v, f);
    assert!(!fs.commit_due(MONO));
    assert!(matches!(
        repair(&mut fs),
        RepairProgress::Verified | RepairProgress::Relocated
    ));
    let before = fs.pool().last_commit();
    let second = MONO + 2 * crate::COMMIT_INTERVAL_NS;
    fault(&mut fs, v, g);
    assert_eq!(
        fs.next_commit_at(),
        None,
        "the first wait is stale before any call sees the new filling"
    );
    assert!(!fs.commit_due(second));
    assert_eq!(
        fs.next_commit_at(),
        Some(second + crate::COMMIT_INTERVAL_NS)
    );
    assert!(matches!(
        repair(&mut fs),
        RepairProgress::Verified | RepairProgress::Relocated
    ));
    assert_eq!(fs.pool().last_commit(), before, "no commit dropped it");
}

/// More faults while the queue stays non-empty belong to the same filling: they do not renew
/// the wait, so a steady stream of faults cannot defer the commit past one interval.
#[test]
fn more_faults_in_one_filling_do_not_renew_the_wait() {
    let (mut fs, v, f, g) = two_copy_faults();
    fault(&mut fs, v, f);
    assert!(!fs.commit_due(MONO));
    let mut buf = [0; 16];
    fs.pool_mut().read(v, g, 0, &mut buf).unwrap();
    assert_eq!(fs.pool().repair_status().pending, 2);
    let bound = MONO + crate::COMMIT_INTERVAL_NS;
    assert!(!fs.commit_due(MONO + 1));
    assert_eq!(fs.next_commit_at(), Some(bound));
    assert!(fs.commit_due(bound));
}

/// A worker blocked by an uncommitted change cannot settle the request: only a commit
/// unblocks it, so the known fault makes that commit due at once.
#[test]
fn a_blocked_repair_does_not_delay_the_commit() {
    let (mut fs, v, f, g) = two_copy_faults();
    fault(&mut fs, v, f);
    fs.pool_mut()
        .write(v, g, BLOCK as u64, &[0x2a; 16], NOW)
        .unwrap();
    assert!(!fs.pool().repair_runnable());
    assert!(fs.commit_due(MONO));
    assert_eq!(fs.next_commit_at(), Some(Mono(0)));
}

/// A pending request of a file with no unsaved finding (a dirty file keeps no row) is no
/// known fault yet: only the commit that drops it records it, so it makes no commit due.
#[test]
fn a_pending_attributed_request_alone_makes_no_commit_due() {
    let (fs, disk, v, f) = fresh(1);
    drop(fs);
    corrupt(&disk, &[0x5c; BLOCK]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    fs.pool_mut()
        .write(v, f, BLOCK as u64, &[0x2a; 16], NOW)
        .unwrap();
    let mut buf = [0; 16];
    assert!(fs.pool_mut().read(v, f, 0, &mut buf).is_err());
    assert_eq!(fs.pool().repair_status().pending, 1);
    assert!(!fs.pool().fault_unwritten());
    assert!(!fs.commit_due(MONO));
    assert_eq!(fs.next_commit_at(), None);
}

/// A conversion's observation leaves a pending repair with no row and nothing dirty. A clean
/// stop still records it, since no worker runs after the stop: the restart is degraded.
#[test]
fn a_clean_stop_records_a_conversions_fault() {
    use sumi_kurafs::protection::{ConversionProgress, ConversionWorker};
    let (mut fs, disk, v, _) = fresh(1);
    let p = fs.pool_mut();
    let policy = p.copy_policy(v).unwrap();
    p.set_copy_policy(v, policy, 2, false, NOW).unwrap();
    let plan = p.preview_conversion(v).unwrap();
    p.start_conversion(v, &plan, [6; 16], false, NOW).unwrap();
    fs.commit(NOW).unwrap();
    corrupt(&disk, &[0x5c; BLOCK]);
    let mut worker = ConversionWorker::default();
    let mut last = ConversionProgress::Checking;
    for _ in 0..500 {
        last = worker.step(fs.pool_mut(), v, 16).unwrap();
        if last != ConversionProgress::Checking {
            break;
        }
    }
    assert_eq!(last, ConversionProgress::Blocked);
    assert_eq!(fs.pool().repair_status().pending, 1);
    assert_eq!(fs.pool().dirty_blocks(), 0);
    assert!(!fs.pool().fault_unwritten());
    let before = fs.pool().last_commit();
    assert_eq!(fs.close(NOW), Ok(before + 1));
    drop(fs);
    let mut fs = mount(&disk, Mode::ReadWrite);
    assert_eq!(fs.pool().repair_status().pending, 0);
    assert!(fs.pool().fault_recorded());
    assert_eq!(health(&mut fs), word(PoolState::Degraded));
}
