//! Answers to waits, owner notice counts and parked waiters.
use super::super::pressure::{crowded, damage};
use super::*;

#[test]
fn only_a_recorded_file_notice_bumps_its_owner() {
    let (mut fs, v, f) = fresh();
    let r = range(&mut fs, v, f);
    let mut h = Health::new(fs.pool(), IDS);
    assert_eq!(h.alerts().notices(7), 0);
    // Code 19, recorded: one new notice.
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::NoSource,
    ));
    let mono = drain(&mut h, &mut fs, 0, 4);
    assert_eq!(
        events(fs.pool()).last().unwrap().reason,
        Reason::FileDamaged
    );
    assert_eq!(h.alerts().notices(7), 1);
    // The same file again, rewritten: the pending notice covers it.
    let again = FileRange {
        data_generation: r.data_generation + 1,
        ..r
    };
    h.note(Signal::Repair(
        RepairSubject::File(again),
        RepairProgress::NoSource,
    ));
    let commit = fs.pool().last_commit();
    let mono = drain(&mut h, &mut fs, mono, 4);
    assert_eq!(fs.pool().last_commit(), commit + 1, "coalesced, counted");
    assert_eq!(h.alerts().notices(7), 1);
    // Administrative events (16, 17, 20, 21) have no owner.
    h.note(Signal::Scrub(Phase::Clean));
    h.note(Signal::Scrub(Phase::Unresolved));
    h.note(Signal::Repair(
        RepairSubject::Metadata,
        RepairProgress::Verified,
    ));
    h.quarantine(5);
    let mono = drain(&mut h, &mut fs, mono, 8);
    assert!(h.owed.is_empty());
    assert_eq!(h.alerts().notices(7), 1);
    // Code 18, recorded.
    let g = file(fs.pool_mut(), v, ROOT_OBJ, b"other");
    fs.pool_mut().commit(NOW).unwrap();
    let r2 = range(&mut fs, v, g);
    h.note(Signal::Repair(
        RepairSubject::File(r2),
        RepairProgress::Verified,
    ));
    drain(&mut h, &mut fs, mono, 4);
    assert_eq!(h.alerts().notices(7), 2);
    // Another uid's count never moves.
    assert_eq!(h.alerts().notices(8), 0);

    // A dropped notice (the owner's queue full) does not bump.
    let (mut fs, mut h, v, extra, mono) = crowded();
    assert_eq!(h.alerts().notices(7), 64);
    damage(&mut h, &mut fs, v, extra);
    drain(&mut h, &mut fs, mono, 4);
    assert_eq!(h.dropped.len(), 1);
    assert_eq!(h.alerts().notices(7), 64);
}

#[test]
fn the_oldest_owner_is_evicted_and_then_reads_as_bumped() {
    let mut a = Alerts::new(IDS);
    a.observe_state(Healthy, false, 0, NOW);
    for uid in 0..OWNERS as u32 {
        a.bump(uid);
    }
    let seen: Vec<_> = (0..OWNERS as u32).map(|u| a.notices(u)).collect();
    assert!(seen.iter().all(|&n| n == 1));
    let stranger = a.notices(9999);
    assert_eq!(stranger, 0);
    // uid 0 is touched again, so uid 1 is now the oldest.
    a.bump(0);
    a.bump(9999);
    assert_eq!(a.notices(0), 2);
    assert!(a.notices(1) > seen[1], "evicted reads as bumped");
    assert!(wake(&a, 0, seen[1], 1).is_some());
    assert!(a.notices(9999) > stranger);
    // The rest keep their counts, and a quiet stranger stays level
    // until the next eviction.
    assert!((2..OWNERS as u32).all(|u| a.notices(u) == 1));
    let quiet = a.notices(12345);
    assert!(wake(&a, 0, quiet, 12345).is_none());
    a.bump(1);
    assert!(a.notices(1) > quiet && a.notices(1) > seen[1]);
}

#[test]
fn an_overrun_ring_says_alerts_were_lost() {
    let mut a = Alerts::new(IDS);
    let mut t = 0;
    for _ in 0..RING + 3 {
        a.observe_state(Degraded, false, t, NOW);
        a.observe_state(Healthy, false, t, NOW);
        t += HOUR;
    }
    assert_eq!(a.latest(Admins), RING as u64 + 3);
    // A client that saw 2 missed 3: it gets 4, the oldest kept, and lost.
    let w = wake(&a, 2, 0, 1).unwrap();
    assert_eq!((w.alert.unwrap().seq, w.lost), (4, true));
    // One that saw 3 missed nothing.
    let w = wake(&a, 3, 0, 1).unwrap();
    assert_eq!((w.alert.unwrap().seq, w.lost), (4, false));
    let w = wake(&a, 10, 0, 1).unwrap();
    assert_eq!((w.alert.unwrap().seq, w.lost), (11, false));
    // Caught up: park.
    assert_eq!(wake(&a, a.latest(Admins), 0, 1), None);
    assert_eq!(kept(&a).len(), RING);
}

#[test]
fn registering_does_not_replay() {
    let mut a = Alerts::new(IDS);
    a.observe_state(Degraded, false, 0, NOW);
    a.bump(7);
    let register = Wait::default();
    let AlertAnswer::Now(w) = a.answer(&register, 7, Admins) else {
        panic!("registering answers at once");
    };
    assert_eq!(
        w,
        Wake {
            instance: ADMINS,
            latest: 1,
            notices: 1,
            lost: false,
            alert: None
        }
    );
    // From there the client parks until something new.
    assert_eq!(wake(&a, w.latest, w.notices, 7), None);
    a.bump(7);
    let w2 = wake(&a, w.latest, w.notices, 7).unwrap();
    assert_eq!((w2.notices, w2.alert), (2, None));
    a.observe_state(ReadOnly, true, 1, NOW);
    let w3 = wake(&a, w2.latest, w2.notices, 7).unwrap();
    assert_eq!(w3.alert.unwrap().class, READ_ONLY);
}

#[test]
fn a_foreign_instance_replays_from_the_oldest_kept() {
    let mut a = Alerts::new(IDS);
    let old = Wait {
        instance: ADMINS + 1,
        after: 50,
        notices: 50,
        flags: 0,
    };
    // Nothing kept yet: answered at once, so the client learns the instance.
    let AlertAnswer::Now(w) = a.answer(&old, 7, Admins) else {
        panic!("foreign instance parked");
    };
    assert_eq!(
        (w.instance, w.latest, w.alert, w.lost),
        (ADMINS, 0, None, false)
    );
    a.observe_state(Degraded, false, 0, NOW);
    a.observe_state(Stopped, true, 1, NOW);
    let AlertAnswer::Now(w) = a.answer(&old, 7, Admins) else {
        panic!("foreign instance parked");
    };
    assert_eq!((w.alert.unwrap().seq, w.lost), (1, false));
    // Once this run's first alerts are overwritten, the replay says so.
    for n in 0..RING as u64 {
        a.observe_state(Healthy, false, (n + 1) * HOUR, NOW);
        a.observe_state(Degraded, false, (n + 1) * HOUR, NOW);
    }
    let AlertAnswer::Now(w) = a.answer(&old, 7, Admins) else {
        panic!("foreign instance parked");
    };
    assert_eq!(
        (w.alert.unwrap().seq, w.lost),
        (a.latest(Admins) - RING as u64 + 1, true)
    );
    // A zero instance is never used: zero means "register".
    let zero = Alerts::new(Instances::new(0, 0));
    assert_eq!((zero.instance(Everyone), zero.instance(Admins)), (1, 2));
}

#[test]
fn nowait_answers_at_once_and_still_carries_news() {
    let mut a = Alerts::new(IDS);
    let mut q = Wait {
        instance: ADMINS,
        flags: NOWAIT,
        ..Default::default()
    };
    let AlertAnswer::Now(w) = a.answer(&q, 7, Admins) else {
        panic!("NOWAIT parked");
    };
    assert_eq!((w.alert, w.latest, w.notices), (None, 0, 0));
    a.observe_state(Degraded, false, 0, NOW);
    let AlertAnswer::Now(w) = a.answer(&q, 7, Admins) else {
        panic!("NOWAIT parked");
    };
    assert_eq!(w.alert.unwrap().class, DEGRADED);
    q.flags = 0;
    q.after = 1;
    assert_eq!(a.answer(&q, 7, Admins), AlertAnswer::Park);
}

#[test]
fn one_waiter_per_connection_and_closing_drops_it() {
    let mut a = Alerts::new(IDS);
    let mut w: Waiters<u32> = Waiters::new(2);
    let q = Wait {
        instance: ADMINS,
        ..Default::default()
    };
    assert_eq!(a.answer(&q, 7, Admins), AlertAnswer::Park);
    assert_eq!(w.wait(&a, Admins, 1, 7, q, 100), Waited::Parked);
    assert_eq!(w.wait(&a, Admins, 1, 7, q, 101), Waited::Busy(101));
    assert_eq!(w.wait(&a, Admins, 2, 8, q, 200), Waited::Parked);
    assert_eq!(w.wait(&a, Admins, 3, 9, q, 300), Waited::Parked);
    assert_eq!(w.wait(&a, Admins, 4, 9, q, 400), Waited::Parked);
    // The uid's cap: a third connection of uid 9 is busy.
    assert_eq!(w.wait(&a, Admins, 5, 9, q, 500), Waited::Busy(500));
    assert_eq!((w.parked_for(7), w.parked_for(9)), (1, 2));
    // A wait that can be answered is answered, never parked or busy.
    let fresh = Wait::default();
    assert!(matches!(
        w.wait(&a, Admins, 5, 9, fresh, 501),
        Waited::Now(_, 501)
    ));
    assert_eq!(w.close(4), Some(400));
    assert_eq!(w.close(3), Some(300));
    assert_eq!(w.close(3), None);
    assert!(w.ready(&a).is_empty());
    // An owner's notice wakes only that owner.
    a.bump(8);
    let woke = w.ready(&a);
    assert_eq!(woke.len(), 1);
    assert_eq!(
        (woke[0].conn, woke[0].token, woke[0].wake.notices),
        (2, 200, 1)
    );
    // A failure answers every parked wait with Stopped.
    let caught_up = Wait { notices: 1, ..q };
    assert_eq!(w.wait(&a, Admins, 2, 8, caught_up, 201), Waited::Parked);
    a.fail(0, NOW);
    let mut woke = w.ready(&a);
    woke.sort_by_key(|x| x.conn);
    assert_eq!(woke.len(), 2);
    assert!(woke.iter().all(|x| x.wake.alert.unwrap().class == STOPPED));
    assert!(w.is_empty());
}

/// A client cannot have seen an alert this run has not raised: one that
/// claims to is answered at once from the oldest kept, never parked
/// forever.
#[test]
fn a_wait_ahead_of_this_run_is_answered_from_the_oldest_kept() {
    let mut a = Alerts::new(IDS);
    let ahead = Wait {
        instance: ADMINS,
        after: 5,
        notices: 0,
        flags: 0,
    };
    let AlertAnswer::Now(w) = a.answer(&ahead, 7, Admins) else {
        panic!("a wait ahead of the run parked");
    };
    assert_eq!((w.latest, w.alert, w.lost), (0, None, false));
    a.observe_state(Degraded, false, 0, NOW);
    a.observe_state(ReadOnly, true, 1, NOW);
    let AlertAnswer::Now(w) = a.answer(&ahead, 7, Admins) else {
        panic!("a wait ahead of the run parked");
    };
    assert_eq!((w.alert.unwrap().seq, w.lost), (1, false));
    // At the newest it parks, as usual.
    let level = Wait { after: 2, ..ahead };
    assert_eq!(a.answer(&level, 7, Admins), AlertAnswer::Park);
}

/// Owner bumps happen inside the health turn and return nothing, so the
/// service must watch `changes` to wake parked waits.
#[test]
fn changes_move_on_every_alert_and_every_owner_bump() {
    let mut a = Alerts::new(IDS);
    let mut seen = a.changes();
    let mut moved = |a: &Alerts| {
        let m = a.changes() != seen;
        seen = a.changes();
        m
    };
    a.observe_state(Healthy, false, 0, NOW);
    assert!(!moved(&a), "no alert");
    a.observe_state(Degraded, false, 0, NOW);
    assert!(moved(&a), "an alert");
    a.observe_state(Healthy, false, 1, NOW);
    a.observe_state(Degraded, false, 1, NOW);
    assert!(!moved(&a), "a dropped repeat is no change");
    a.bump(7);
    assert!(moved(&a), "an owner bump");
    a.bump(7);
    assert!(moved(&a), "every owner bump");
    assert!(a.fail(2, NOW));
    assert!(moved(&a), "a failure's Stopped");
    assert!(!a.fail(3, NOW));
    assert!(!moved(&a));
}

/// Through `Health`: a recorded owner notice moves `changes`, so the
/// waiters can be woken after the turn although the turn returns no
/// alert.
#[test]
fn a_health_turn_that_records_a_notice_moves_changes() {
    let (mut fs, v, f) = fresh();
    let r = range(&mut fs, v, f);
    let mut h = Health::new(fs.pool(), IDS);
    let mut w: Waiters<u32> = Waiters::new(8);
    let q = Wait {
        instance: ADMINS,
        ..Default::default()
    };
    assert_eq!(w.wait(h.alerts(), Admins, 1, 7, q, 10), Waited::Parked);
    h.note(Signal::Repair(
        RepairSubject::File(r),
        RepairProgress::NoSource,
    ));
    let before = h.alerts().changes();
    drain(&mut h, &mut fs, 0, 4);
    assert_ne!(h.alerts().changes(), before);
    let woke = w.ready(h.alerts());
    assert_eq!(woke.len(), 1);
    assert_eq!(
        (woke[0].token, woke[0].wake.notices, woke[0].wake.alert),
        (10, 1, None)
    );
}
