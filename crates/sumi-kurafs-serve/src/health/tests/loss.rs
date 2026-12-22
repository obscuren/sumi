//! Events the service cannot keep or cannot name: a full queue, rewritten
//! contents, service storage, unreadable files and acknowledgements that
//! must wait for a hold.
use super::*;

fn damaged(r: FileRange) -> Signal {
    Signal::Repair(RepairSubject::File(r), RepairProgress::NoSource)
}

const SCRUB: Owed = Owed {
    reason: Reason::ScrubVerified,
    file: None,
};

#[test]
fn a_full_queue_counts_its_losses_durably_and_forgets_the_file() {
    let (mut fs, v, f) = fresh();
    let r = range(&mut fs, v, f);
    let mut h = Health::new(fs.pool(), IDS);
    h.owed = (0..OWED).map(|_| SCRUB).collect();
    h.note(damaged(r));
    assert_eq!((h.owed.len(), h.lost()), (OWED, 1));
    assert!(h.reported.is_empty(), "a lost file is not marked reported");
    // The next health commit counts the loss in the ring.
    h.owed.truncate(1);
    let before = fs.pool().dropped_diagnostics();
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(true));
    assert_eq!(h.lost(), 0);
    assert_eq!(fs.pool().dropped_diagnostics(), before + 1);
    // Seen again with room, the file is reported.
    h.note(damaged(r));
    assert_eq!(reasons(&h), [Reason::FileDamaged]);
}

#[test]
fn uncounted_losses_alone_owe_an_alert_that_counts_them() {
    let (mut fs, ..) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    h.lost = 2;
    assert_eq!(h.deadline(fs.pool()), Some(0));
    let before = fs.pool().dropped_diagnostics();
    // A refused commit keeps the count.
    super::super::REFUSE.with(|c| c.set(Some(Error::Busy)));
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    assert_eq!(h.lost(), 2);
    assert_eq!(h.turn(fs.pool_mut(), h.next, at(NOW)), Ok(true));
    assert_eq!((h.lost(), h.deadline(fs.pool())), (0, None));
    assert_eq!(fs.pool().dropped_diagnostics(), before + 2);
    let last = *events(fs.pool()).last().unwrap();
    assert_eq!((last.reason, last.owner), (Reason::HealthAlert, u32::MAX));
}

#[test]
fn losses_the_engine_will_not_take_are_given_up_without_spinning() {
    let (mut fs, ..) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    h.lost = 2;
    super::super::REFUSE.with(|c| c.set(Some(Error::Invalid)));
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    assert_eq!((h.lost(), h.deadline(fs.pool())), (0, None));
}

#[test]
fn the_suppressed_count_saturates_and_never_refuses_an_event() {
    let (mut fs, ..) = fresh();
    let mut h = Health::new(fs.pool(), IDS);
    h.lost = 1;
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(true));
    assert_ne!(fs.pool().dropped_diagnostics(), 0);
    h.lost = u64::MAX;
    assert_eq!(h.turn(fs.pool_mut(), h.next, at(NOW)), Ok(true));
    assert_eq!(fs.pool().dropped_diagnostics(), u64::MAX);
}

#[test]
fn rewritten_contents_are_reported_again() {
    let (mut fs, v, f) = fresh();
    let r = range(&mut fs, v, f);
    let mut h = Health::new(fs.pool(), IDS);
    h.note(damaged(r));
    h.note(damaged(r));
    let rewritten = FileRange {
        data_generation: r.data_generation + 1,
        ..r
    };
    h.note(damaged(rewritten));
    assert_eq!(h.owed.len(), 2);
    assert_eq!(h.owed[1].file, Some(rewritten));
}

/// A file on the service volume, made by the test.
fn service_file(fs: &mut TestFs) -> FileRange {
    let p = fs.pool_mut();
    let sv = p
        .volumes()
        .unwrap()
        .into_iter()
        .find(|v| v.name == "service/db")
        .unwrap()
        .id;
    let obj = file(p, sv, ROOT_OBJ, b"db");
    p.commit(NOW).unwrap();
    FileRange {
        volume: [4; 16],
        ..range(fs, sv, obj)
    }
}

#[test]
fn service_storage_damage_alerts_the_administrator_without_a_notice() {
    let (mut fs, ..) = fresh();
    let r = service_file(&mut fs);
    let mut h = Health::new(fs.pool(), IDS);
    h.note(damaged(r));
    let commit = fs.pool().last_commit();
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    assert_eq!(
        (h.owed.clone(), fs.pool().last_commit()),
        ([ALERT].into(), commit)
    );
    // An alert already owed is not owed twice.
    h.owed.push_front(Owed {
        reason: Reason::FileDamaged,
        file: Some(r),
    });
    assert_eq!(h.turn(fs.pool_mut(), h.next, at(NOW)), Ok(false));
    assert_eq!(h.owed, [ALERT]);
    assert_eq!(h.turn(fs.pool_mut(), h.next, at(NOW)), Ok(true));
    let last = *events(fs.pool()).last().unwrap();
    assert_eq!((last.reason, last.owner), (Reason::HealthAlert, u32::MAX));
    assert!(last.volume == 0 && last.target == [0; 16]);
    assert_eq!(fs.pool().notice(7), None);
    // A repair there is private history no notice can carry: retired.
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::Verified,
    ));
    let commit = fs.pool().last_commit();
    let at = h.next;
    drain(&mut h, &mut fs, at, 4);
    assert!(h.owed.is_empty());
    assert_eq!(fs.pool().last_commit(), commit);
}

#[test]
fn an_unreadable_file_is_retired_with_an_alert_not_an_exit() {
    let (mut fs, disk, v, f) = fresh_on();
    let r = range(&mut fs, v, f);
    let mut h = Health::new(fs.pool(), IDS);
    h.note(damaged(r));
    super::super::REFUSE.with(|c| c.set(Some(Error::Disk(DiskError::Io))));
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    assert_eq!(h.owed, [ALERT]);
    // On a failed pool the error stands: the service stops to reopen.
    disk.1.set(true);
    fs.pool_mut().write(v, f, 0, b"x", NOW).unwrap();
    assert!(fs.pool_mut().commit(NOW).is_err());
    super::super::REFUSE.with(|c| c.set(Some(Error::Disk(DiskError::Io))));
    let o = Owed {
        reason: Reason::FileDamaged,
        file: Some(r),
    };
    assert_eq!(
        h.record(fs.pool_mut(), o, 0, NOW),
        Err(Error::Disk(DiskError::Io))
    );
}

#[test]
fn a_held_acknowledgement_is_owed_and_later_notices_still_show() {
    let (mut fs, v, f) = fresh();
    let g = file(fs.pool_mut(), v, ROOT_OBJ, b"second");
    fs.pool_mut().commit(NOW).unwrap();
    let mut h = Health::new(fs.pool(), IDS);
    let (a, b) = (range(&mut fs, v, f), range(&mut fs, v, g));
    h.note(damaged(a));
    h.note(damaged(b));
    drain(&mut h, &mut fs, 0, 4);
    let first = fs.pool().notice(7).unwrap().seq;
    let commit = fs.pool().last_commit();
    let clocks = (NOW, NOW, h.next);
    fs.notice_reply(&mut h, &who(), first, clocks, true)
        .unwrap();
    assert!(h.acknowledged(7, first));
    assert_eq!(
        fs.pool().last_commit(),
        commit,
        "nothing published under a hold"
    );
    // The owed one is stepped over, not hiding the next.
    let next = fs.notice_reply(&mut h, &who(), 0, clocks, true).unwrap();
    assert!(next.id > first);
    assert!(next.detail.ends_with("/second"), "{}", next.detail);
    // With the hold gone, the shown one's acknowledgement is owed behind
    // the first: the engine takes only the oldest notice.
    fs.notice_reply(&mut h, &who(), next.id, clocks, false)
        .unwrap();
    assert_eq!(h.acks, [(7, first), (7, next.id)]);
    assert_eq!(fs.pool().last_commit(), commit);
    // Applied oldest first on later turns.
    assert_eq!(h.turn(fs.pool_mut(), h.next, at(NOW)), Ok(true));
    assert_eq!(fs.pool().notice(7).map(|n| n.seq), Some(next.id));
    assert_eq!(h.turn(fs.pool_mut(), h.next, at(NOW)), Ok(true));
    assert!(h.acks.is_empty());
    assert_eq!(fs.pool().notice(7), None);
}

#[test]
fn a_held_acknowledgement_does_not_force_an_unrelated_foreground_commit() {
    let (mut fs, disk, v, f) = fresh_on();
    let quota = sumi_kurafs::quota::Limits {
        limit: 0,
        warning: 1,
        reserve: 0,
    };
    fs.pool_mut().set_limits(v, quota, NOW).unwrap();
    let mut h = Health::new(fs.pool(), IDS);
    h.note(damaged(range(&mut fs, v, f)));
    drain(&mut h, &mut fs, 0, 4);
    let id = fs.pool().notice(7).unwrap().seq;
    let before = fs.pool().last_commit();
    let node = crate::Node::In { vol: v, obj: f };
    fs.tick(crate::Mono(SECOND));
    fs.with_room(NOW, |fs| fs.write(node, 0, b"edit", NOW))
        .unwrap();
    assert!(!fs.commit_due(crate::Mono(SECOND)));
    let writes = disk.0.borrow().writes();
    for _ in 0..2 {
        fs.notice_reply(&mut h, &who(), id, (NOW, NOW, SECOND), true)
            .unwrap();
        assert_eq!(fs.pool().last_commit(), before);
        assert_eq!(disk.0.borrow().writes(), writes);
        assert!(h.acknowledged(7, id));
    }
    // The usual client sync still commits its edit under a hold. The
    // acknowledgement is only applied on a later, unheld health turn.
    fs.sync(NOW).unwrap();
    assert_eq!(fs.pool().last_commit(), before + 1);
    assert_eq!(fs.pool().notice(7).unwrap().seq, id);
    assert_eq!(h.turn(fs.pool_mut(), 2 * SECOND, at(NOW)), Ok(true));
    assert_eq!(fs.pool().notice(7), None);
    // The quota check belongs to a separate, explicit foreground fetch.
    let n = fs
        .notice_reply(&mut h, &who(), 0, (NOW, NOW, 3 * SECOND), false)
        .unwrap();
    assert_eq!(n.kind, Reason::Warning as u8);
}
