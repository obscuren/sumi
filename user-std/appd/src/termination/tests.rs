use super::*;
use crate::{Outcome, Owner, Profile, Refusal::*, Session};
use sumi_proto::{
    Stamp,
    app::{Event, Intent, Packet, Reply},
};
fn profile() -> Profile {
    Profile {
        installation: [5; 32],
        multiple: true,
        document: false,
        background: true,
    }
}
fn stamp(n: u64) -> Stamp {
    Stamp {
        uid: 7,
        app: n + 30,
        pid: n + 100,
        ..Default::default()
    }
}
fn open(s: &mut Session<u64>, n: u64) -> Instance {
    let t = s
        .submit(profile(), None, Intent::Launch, 1, 100, n)
        .unwrap();
    let i = t.instance;
    s.bind(i, Owner::from(&stamp(n))).unwrap();
    s.receive(
        i,
        &stamp(n),
        Packet {
            instance: i,
            request: 0,
            event: Event::Ready(Intent::ALL),
        },
        2,
    )
    .unwrap();
    i
}
fn answer(q: Message, step: Step) -> Message {
    Message { step, ..q }
}
#[test]
fn pending_save_and_cancellation_preserve_clients_and_queued_work() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    let b = open(&mut s, 2);
    let attempt = s.prepare(Reason::Logout).unwrap();
    assert_eq!(s.prepare(Reason::Shutdown), Err(Busy));
    assert_eq!(
        s.submit(profile(), None, Intent::Launch, 3, 100, 77),
        Err((Busy, 77))
    );
    assert!(s.next(a, 3).is_none());
    let qa = s.prepare_message(a).unwrap();
    let qb = s.prepare_message(b).unwrap();
    assert!(s.prepare_message(a).is_none());
    assert_eq!(s.vote(a, &stamp(1), answer(qa, Step::Ready)), Ok(None));
    assert_eq!(s.vote(b, &stamp(2), answer(qb, Step::Pending)), Ok(None));
    assert_eq!(s.blockers(attempt), Ok(vec![b]));
    assert_eq!(s.finish(attempt, Decision::Commit), Err(Busy));
    let end = s
        .vote(b, &stamp(2), answer(qb, Step::Cancel))
        .unwrap()
        .unwrap();
    assert_eq!(end.len(), 2);
    assert!(end.iter().all(|m| m.step == Step::Abort));
    assert_eq!(s.finish(attempt, Decision::Force), Err(Stale));
    assert_eq!(s.next(a, 4).unwrap().1, 1);
    assert_eq!(s.next(b, 4).unwrap().1, 2);
}
#[test]
fn stamp_generation_and_attempt_are_independent_and_commit_is_final() {
    let mut s = Session::new(9, 7).unwrap();
    let a = open(&mut s, 1);
    let first = s.prepare(Reason::Logout).unwrap();
    let q = s.prepare_message(a).unwrap();
    s.finish(first, Decision::Abort).unwrap();
    let second = s.prepare(Reason::Shutdown).unwrap();
    assert_ne!(first, second);
    let r = s.prepare_message(a).unwrap();
    let ready = answer(r, Step::Ready);
    assert_eq!(s.vote(a, &stamp(1), answer(q, Step::Ready)), Err(Stale));
    assert_eq!(s.vote(a, &stamp(2), ready), Err(Denied));
    assert_eq!(
        s.vote(
            a,
            &stamp(1),
            Message {
                instance: Instance { session: 10, ..a },
                ..ready
            }
        ),
        Err(Denied)
    );
    assert_eq!(s.vote(a, &stamp(1), answer(r, Step::Commit)), Err(Denied));
    s.vote(a, &stamp(1), ready).unwrap();
    assert_eq!(s.vote(a, &stamp(1), ready), Err(Stale));
    assert_eq!(s.finish(first, Decision::Force), Err(Stale));
    assert_eq!(
        s.finish(second, Decision::Commit).unwrap(),
        [answer(r, Step::Commit)]
    );
    assert_eq!(s.finish(second, Decision::Commit), Err(Stale));
    assert!(s.lock(false).is_empty());
    assert!(
        s.submit(profile(), None, Intent::Launch, 3, 100, 1)
            .is_err()
    );
    assert_eq!(s.prepare(Reason::Logout), Err(Locked));
    assert!(s.next(a, 4).is_none());
    assert_eq!(s.take(a.serial), Some(Outcome::Cancelled));
}
#[test]
fn lost_or_unresponsive_peer_cannot_approve_for_another() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    let b = open(&mut s, 2);
    let attempt = s.prepare(Reason::Logout).unwrap();
    let qa = s.prepare_message(a).unwrap();
    let qb = s.prepare_message(b).unwrap();
    s.retire(a);
    assert_eq!(s.vote(a, &stamp(1), answer(qa, Step::Ready)), Err(Stale));
    assert_eq!(s.blockers(attempt), Ok(vec![b]));
    assert_eq!(s.finish(attempt, Decision::Commit), Err(Busy));
    assert_eq!(
        s.finish(attempt, Decision::Force).unwrap(),
        [answer(qb, Step::Force)]
    );
}
#[test]
fn in_flight_work_finishes_before_the_vote_and_lock_aborts() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    let (p, _) = s.next(a, 2).unwrap();
    let attempt = s.prepare(Reason::Logout).unwrap();
    assert!(s.prepare_message(a).is_none());
    s.receive(
        a,
        &stamp(1),
        Packet {
            event: Event::Complete(Reply::Handled),
            ..p
        },
        3,
    )
    .unwrap();
    let q = s.prepare_message(a).unwrap();
    assert_eq!(s.lock(true), vec![answer(q, Step::Abort)]);
    assert_eq!(s.finish(attempt, Decision::Force), Err(Stale));
    // Its user is away: nobody may log the locked session out for them.
    assert_eq!(s.prepare(Reason::Logout), Err(Locked));
    assert!(s.lock(false).is_empty());
    assert!(s.prepare(Reason::Logout).is_ok());
}
#[test]
fn a_locked_session_votes_on_shutdown_and_stays_locked() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    assert!(s.lock(true).is_empty());
    let first = s.prepare(Reason::Shutdown).unwrap();
    let q = s.prepare_message(a).unwrap();
    assert_eq!(q.step, Step::Prepare(Reason::Shutdown));
    assert_eq!(s.vote(a, &stamp(1), answer(q, Step::Pending)), Ok(None));
    // Unsaved work holds a commit back, locked or not.
    assert_eq!(s.finish(first, Decision::Commit), Err(Busy));
    assert_eq!(
        s.finish(first, Decision::Abort).unwrap(),
        [answer(q, Step::Abort)]
    );
    assert_eq!(s.prepare(Reason::Logout), Err(Locked), "still locked");
    let second = s.prepare(Reason::Shutdown).unwrap();
    let q = s.prepare_message(a).unwrap();
    assert_eq!(
        s.finish(second, Decision::Force).unwrap(),
        [answer(q, Step::Force)]
    );
    assert!(s.committed());
}
#[test]
fn a_veto_in_a_locked_session_only_holds_the_shutdown_up() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    let b = open(&mut s, 2);
    // At the desktop its user can answer the application: a veto calls the shutdown off.
    s.prepare(Reason::Shutdown).unwrap();
    let q = s.prepare_message(a).unwrap();
    assert_eq!(
        s.vote(a, &stamp(1), answer(q, Step::Cancel)),
        Ok(Some(vec![answer(q, Step::Abort)]))
    );
    // Locked, nobody can, so it is one more blocker for the administrator to decide on.
    assert!(s.lock(true).is_empty());
    let attempt = s.prepare(Reason::Shutdown).unwrap();
    let qa = s.prepare_message(a).unwrap();
    let qb = s.prepare_message(b).unwrap();
    assert_eq!(s.vote(a, &stamp(1), answer(qa, Step::Cancel)), Ok(None));
    assert_eq!(s.vote(b, &stamp(2), answer(qb, Step::Ready)), Ok(None));
    assert_eq!(s.blockers(attempt), Ok(vec![a]));
    assert_eq!(s.pending_saves(), 0);
    // A veto is final for this attempt.
    assert_eq!(s.vote(a, &stamp(1), answer(qa, Step::Ready)), Err(Stale));
    assert_eq!(s.finish(attempt, Decision::Commit), Err(Busy));
    assert_eq!(
        s.finish(attempt, Decision::Force).unwrap(),
        [answer(qa, Step::Force), answer(qb, Step::Force)]
    );
}
#[test]
fn a_pending_save_resolves_once_and_an_empty_session_can_commit() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    let at = s.prepare(Reason::Shutdown).unwrap();
    let q = s.prepare_message(a).unwrap();
    assert_eq!(q.step, Step::Prepare(Reason::Shutdown));
    for step in [Step::Pending, Step::Ready] {
        assert_eq!(s.vote(a, &stamp(1), answer(q, step)), Ok(None));
        assert_eq!(s.vote(a, &stamp(1), answer(q, step)), Err(Stale));
    }
    assert!(s.blockers(at).unwrap().is_empty());
    assert_eq!(
        s.finish(at, Decision::Commit),
        Ok(vec![answer(q, Step::Commit)])
    );
    let mut s = Session::<u64>::new(2, 7).unwrap();
    let at = s.prepare(Reason::Logout).unwrap();
    assert_eq!(s.finish(at, Decision::Commit), Ok(vec![]));
    assert!(s.committed());
}

#[test]
fn staying_needs_a_declared_background_app_live_item_reopen_and_quit() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    let b = open(&mut s, 2);
    let mut tray = crate::tray::Tray::default();
    tray.post(
        a,
        sumi_exchange::tray::Item {
            key: 1,
            label: "Meter".into(),
            icon: [0; 12],
        },
    )
    .unwrap();
    assert!(tray.can_stay(&s, a, 1));
    assert!(!tray.can_stay(&s, b, 1));
    assert!(!tray.can_stay(&s, a, 2));
    s.live.get_mut(&a).unwrap().profile.background = false;
    assert!(!tray.can_stay(&s, a, 1));
    s.live.get_mut(&a).unwrap().profile.background = true;
    s.live.get_mut(&a).unwrap().handlers = Some(Intent::Reopen.bit());
    assert!(!tray.can_stay(&s, a, 1));
    s.live.get_mut(&a).unwrap().handlers = Some(Intent::ALL);
    tray.retire(a);
    assert!(!tray.can_stay(&s, a, 1));
}
#[test]
fn never_wrap_attempts_or_accept_a_forged_vote_before_prepare() {
    let mut s = Session::new(1, 7).unwrap();
    let a = open(&mut s, 1);
    let attempt = s.prepare(Reason::Logout).unwrap();
    assert_eq!(
        s.vote(
            a,
            &stamp(1),
            Message {
                instance: a,
                attempt,
                step: Step::Ready
            }
        ),
        Err(Stale)
    );
    assert_eq!(s.finish(attempt, Decision::Abort), Ok(vec![]));
    s.ending.last = u64::MAX;
    assert_eq!(s.prepare(Reason::Logout), Err(Busy));
}
