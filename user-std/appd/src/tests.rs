use super::*;
fn profile() -> Profile {
    Profile {
        installation: [1; 32],
        multiple: false,
        document: true,
        background: false,
    }
}
fn stamp() -> Stamp {
    Stamp {
        uid: 7,
        app: 2,
        pid: 1 << 40 | 9,
        ..Default::default()
    }
}
fn accept(s: &mut Session<u64>, i: Instance, e: Event, id: u64) -> Result<(), Refusal> {
    s.receive(
        i,
        &stamp(),
        Packet {
            instance: i,
            request: id,
            event: e,
        },
        3,
    )
}
/// With the desktop on the screen all the time.
fn expire<T>(s: &mut Session<T>, now: u64) -> Vec<Instance> {
    let shown = Shown {
        time_ns: now,
        now: true,
    };
    s.expire(now, |_| Ok(shown))
}
fn ready(s: &mut Session<u64>, i: Instance) {
    s.bind(i, Owner::from(&stamp())).unwrap();
    accept(s, i, Event::Ready(Intent::ALL), 0).unwrap()
}
fn ask(s: &mut Session<u64>, intent: Intent, p: u64) -> Ticket {
    s.submit(profile(), None, intent, 1, 100, p).unwrap()
}
#[test]
fn protected_review_extends_only_the_launch_deadline() {
    let mut s = Session::<u64>::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Launch, 0);
    let b = ask(&mut s, Intent::Launch, 1);
    s.hold(a, 2 * STARTUP).unwrap();
    assert_eq!(s.hold(b, 3 * STARTUP), Err(Refusal::Denied));
    assert!(expire(&mut s, STARTUP + 1).is_empty());
    assert_eq!(s.take(b.id), Some(Outcome::Expired));
    assert_eq!(s.deadline(), Some(2 * STARTUP));
    s.reject(a.instance, Outcome::Denied);
    assert_eq!(s.take(a.id), Some(Outcome::Denied));
    assert_eq!(s.deadline(), None);
    let c = ask(&mut s, Intent::Launch, 2);
    ready(&mut s, c.instance);
    assert_eq!(s.hold(c, 2 * STARTUP), Err(Refusal::Denied));
}
#[test]
fn waiting_only_on_real_deadlines_does_not_poll_idle_apps() {
    let mut s = Session::<u64>::new(1, 7).unwrap();
    assert_eq!(s.deadline(), None);
    let t = s
        .submit(profile(), None, Intent::Documents, 1, STARTUP + 30, 1)
        .unwrap();
    assert_eq!(s.deadline(), Some(STARTUP + 1));
    let b = s.submit(profile(), None, Intent::Launch, 2, 7, 2).unwrap();
    assert_eq!(s.deadline(), Some(7));
    ready(&mut s, t.instance);
    s.next(t.instance, 3).unwrap();
    assert!(expire(&mut s, 7).is_empty());
    assert_eq!(s.take(b.id), Some(Outcome::Expired));
    assert_eq!(s.deadline(), Some(STARTUP + 30));
    accept(&mut s, t.instance, Event::Complete(Reply::Handled), t.id).unwrap();
    assert_eq!(s.deadline(), None);
}
#[test]
fn results_are_bounded_even_when_the_issuer_stops_reading() {
    let mut s = Session::new(1, 7).unwrap();
    let first = ask(&mut s, Intent::Action, 1);
    ready(&mut s, first.instance);
    assert!(s.cancel(first.id));
    for _ in 1..MAX_TICKETS {
        let t = ask(&mut s, Intent::Action, 0);
        assert!(s.cancel(t.id));
    }
    assert_eq!(
        s.submit(profile(), None, Intent::Action, 1, 100, 23),
        Err((Refusal::Busy, 23))
    );
    assert_eq!(s.take(first.id), Some(Outcome::Cancelled));
    assert!(
        s.submit(profile(), None, Intent::Action, 1, 100, 23)
            .is_ok()
    );
}
#[test]
fn refused_documents_leave_the_payload_with_the_caller() {
    let mut s = Session::new(1, 7).unwrap();
    let p = Profile {
        document: false,
        ..profile()
    };
    assert_eq!(
        s.submit(p, None, Intent::Documents, 0, 100, 47),
        Err((Refusal::Denied, 47))
    );
    assert_eq!(s.running().count(), 0);
    assert_eq!(s.deadline(), None);
}
#[test]
fn simultaneous_opens_use_one_startup_and_no_blank_document() {
    let mut s = Session::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Documents, 1);
    let b = ask(&mut s, Intent::Documents, 2);
    let i = a.instance;
    assert_eq!(a.startup.unwrap().event, Event::Context(Intent::Documents));
    assert_eq!(b.instance, i);
    assert!(b.startup.is_none());
    assert_eq!(s.next(i, 2), None);
    ready(&mut s, i);
    let c = ask(&mut s, Intent::Documents, 3);
    let d = ask(&mut s, Intent::Launch, 4);
    for (t, n) in [(a, 1), (b, 2), (c, 3), (d, 4)] {
        let (packet, payload) = s.next(i, 3).unwrap();
        assert_eq!(packet.request, t.id);
        assert_eq!(payload, n);
        assert_eq!(
            packet.event,
            Event::Deliver(if n == 4 {
                Intent::Reopen
            } else {
                Intent::Documents
            })
        );
        assert_eq!(s.next(i, 3), None);
        accept(&mut s, i, Event::Complete(Reply::Handled), t.id).unwrap();
        assert!(accept(&mut s, i, Event::Complete(Reply::Handled), t.id).is_err());
        assert_eq!(s.take(t.id), Some(Outcome::Replied(Reply::Handled)));
        assert_eq!(s.take(t.id), None);
    }
}
#[test]
fn a_multiple_app_gets_an_instance_per_file() {
    let mut s = Session::new(1, 7).unwrap();
    let p = Profile {
        multiple: true,
        ..profile()
    };
    let mut open = |payload| s.submit(p, None, Intent::Documents, 1, 100, payload);
    // Also while one of them runs, and while two do.
    let instances = [1, 2, 3].map(|n| {
        let t = open(n).unwrap();
        assert_eq!(t.startup.unwrap().event, Event::Context(Intent::Documents));
        t.instance
    });
    assert_ne!(instances[0], instances[1]);
    assert!(!instances[..2].contains(&instances[2]));
    assert_eq!(s.running().count(), 3);
}
#[test]
fn a_single_app_reuses_its_instance() {
    let mut s = Session::new(1, 7).unwrap();
    let first = ask(&mut s, Intent::Launch, 1);
    let i = first.instance;
    // The fixture tells by this number that no second instance was made.
    assert_eq!((first.id, i.serial), (1, 1));
    ready(&mut s, i);
    for n in [2, 3] {
        let t = ask(&mut s, Intent::Documents, n);
        assert_eq!((t.instance, t.startup), (i, None));
    }
    assert_eq!(s.running().count(), 1);
}
#[test]
fn defaults_are_only_for_bare_launch() {
    for kind in [
        Intent::Launch,
        Intent::Direct,
        Intent::Login,
        Intent::Restore,
        Intent::Url,
        Intent::Action,
    ] {
        let mut s = Session::new(1, 7).unwrap();
        let t = ask(&mut s, kind, 0);
        ready(&mut s, t.instance);
        assert_eq!(
            s.next(t.instance, 4).unwrap().0.event,
            Event::Deliver(if kind == Intent::Launch {
                Intent::New
            } else {
                kind
            })
        );
    }
}
#[test]
fn tray_only_no_windows_and_no_document_factory() {
    let mut s = Session::new(1, 7).unwrap();
    let p = Profile {
        document: false,
        background: true,
        ..profile()
    };
    let i = s.submit(p, None, Intent::Login, 0, 9, 0).unwrap().instance;
    let second = s.submit(p, None, Intent::Launch, 0, 9, 0).unwrap();
    s.bind(i, Owner::from(&stamp())).unwrap();
    accept(&mut s, i, Event::Ready(Intent::Login.bit()), 0).unwrap();
    assert_eq!(s.running().collect::<Vec<_>>(), [(i, p, true)]);
    let (packet, _) = s.next(i, 3).unwrap();
    accept(&mut s, i, Event::Complete(Reply::Handled), packet.request).unwrap();
    assert_eq!(s.next(i, 4), None);
    assert_eq!(
        s.take(second.id),
        Some(Outcome::Replied(Reply::Unsupported))
    );
}
#[test]
fn direct_siblings_have_separate_target_identity() {
    let mut s = Session::new(1, 7).unwrap();
    let p = Profile {
        multiple: true,
        ..profile()
    };
    let a = s.submit(p, None, Intent::Direct, 0, 10, 1).unwrap();
    let b = s.submit(p, None, Intent::Direct, 0, 10, 2).unwrap();
    ready(&mut s, a.instance);
    let sibling = Stamp { pid: 9, ..stamp() };
    s.bind(b.instance, Owner::from(&sibling)).unwrap();
    let packet = Packet {
        instance: b.instance,
        request: 0,
        event: Event::Ready(Intent::ALL),
    };
    assert!(s.receive(b.instance, &stamp(), packet, 1).is_err());
    assert!(s.receive(a.instance, &sibling, packet, 1).is_err());
    s.receive(b.instance, &sibling, packet, 1).unwrap();
    assert_eq!(
        s.submit(p, None, Intent::Action, 0, 10, 3),
        Err((Refusal::Ambiguous, 3))
    );
    assert_eq!(
        s.submit(p, Some(a.instance), Intent::Action, 0, 10, 3)
            .unwrap()
            .instance,
        a.instance
    );
}
#[test]
fn withdrawn_cold_actions_retire_only_unclaimed_starts() {
    let mut s = Session::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Action, 1);
    let b = ask(&mut s, Intent::Action, 2);
    assert!(s.cancel(a.id));
    assert!(s.abandoned_starts().next().is_none());
    assert!(s.unsupported(b.id));
    assert_eq!(s.abandoned_starts().collect::<Vec<_>>(), [a.instance]);
    s.retire(a.instance);
    assert_eq!(s.take(a.id), Some(Outcome::Cancelled));
    assert_eq!(s.take(b.id), Some(Outcome::Replied(Reply::Unsupported)));
    let c = ask(&mut s, Intent::Action, 3);
    let open = ask(&mut s, Intent::Launch, 4);
    assert!(s.cancel(c.id));
    ready(&mut s, c.instance);
    assert_eq!(s.next(c.instance, 4).unwrap().0.request, open.id);
    accept(&mut s, c.instance, Event::Complete(Reply::Handled), open.id).unwrap();
    assert!(s.abandoned_starts().next().is_none());
}
#[test]
fn what_no_app_has_yet_goes_with_its_caller() {
    for intent in [Intent::Documents, Intent::Launch] {
        // The app was only started for it, so it ends.
        let mut s = Session::new(1, 7).unwrap();
        let t = ask(&mut s, intent, 1);
        s.abandon(t);
        assert_eq!(s.take(t.id), Some(Outcome::Cancelled));
        assert_eq!(s.abandoned_starts().collect::<Vec<_>>(), [t.instance]);

        // Another request wants the same app.
        let mut s = Session::new(1, 7).unwrap();
        let t = ask(&mut s, intent, 1);
        let other = ask(&mut s, Intent::Launch, 2);
        s.abandon(t);
        assert!(s.abandoned_starts().next().is_none());
        ready(&mut s, t.instance);
        assert_eq!(s.next(t.instance, 4).unwrap().0.request, other.id);
        accept(
            &mut s,
            t.instance,
            Event::Complete(Reply::Handled),
            other.id,
        )
        .unwrap();
        assert!(s.abandoned_starts().next().is_none());

        // The app ran before, or has the request already.
        for delivered in [false, true] {
            let t = ask(&mut s, intent, 3);
            assert!(!delivered || s.next(t.instance, 4).is_some());
            s.abandon(t);
            assert!(s.abandoned_starts().next().is_none());
            let expected = (!delivered).then_some(Outcome::Cancelled);
            assert_eq!(s.take(t.id), expected);
        }
    }
}
/// Two callers wait for one app, and it asks the user for a permission. The
/// driver goes on with the first one's ticket.
#[test]
fn allow_still_works_for_the_caller_that_stays() {
    for intent in [Intent::Documents, Intent::Launch] {
        for first_goes in [true, false] {
            let mut s = Session::new(1, 7).unwrap();
            let a = ask(&mut s, intent, 1);
            let b = ask(&mut s, intent, 2);
            s.hold(a, 9 * STARTUP).unwrap();
            let (gone, stays) = if first_goes { (a, b) } else { (b, a) };
            s.abandon(gone);
            assert_eq!(s.take(gone.id), Some(Outcome::Cancelled));
            assert!(s.abandoned_starts().next().is_none());
            // The user takes longer than a caller would wait for a start.
            let now = 3 * STARTUP;
            assert!(expire(&mut s, now).is_empty());
            assert_eq!(s.take(stays.id), None);
            s.hold(a, now + STARTUP).unwrap();
            assert_eq!(s.deadline(), Some(now + STARTUP));
            ready(&mut s, a.instance);
            assert_eq!(s.next(a.instance, now + 1).unwrap().0.request, stays.id);
            assert!(s.abandoned_starts().next().is_none());
        }
    }
}
#[test]
fn a_question_goes_with_its_last_caller() {
    for (one, two) in [
        (Intent::Documents, Intent::Documents),
        (Intent::Launch, Intent::Launch),
        (Intent::Launch, Intent::Documents),
    ] {
        for first_goes_first in [true, false] {
            let mut s = Session::new(1, 7).unwrap();
            let a = ask(&mut s, one, 1);
            let b = ask(&mut s, two, 2);
            s.hold(a, 9 * STARTUP).unwrap();
            let (gone, last) = if first_goes_first { (a, b) } else { (b, a) };
            s.abandon(gone);
            assert!(s.abandoned_starts().next().is_none());
            s.abandon(last);
            assert_eq!(s.abandoned_starts().collect::<Vec<_>>(), [a.instance]);
            assert_eq!(s.hold(a, 9 * STARTUP), Err(Refusal::Stale));
        }
    }
}
#[test]
fn an_app_that_refused_its_first_request_is_not_given_up_for_a_later_one() {
    let mut s = Session::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Launch, 1);
    s.bind(a.instance, Owner::from(&stamp())).unwrap();
    accept(&mut s, a.instance, Event::Ready(Intent::Quit.bit()), 0).unwrap();
    assert!(s.next(a.instance, 4).is_none());
    let b = ask(&mut s, Intent::Documents, 2);
    s.abandon(b);
    assert!(s.abandoned_starts().next().is_none());
}
/// The driver abandons what the screen's lock refuses, and only then locks.
#[test]
fn a_start_that_the_lock_refused_does_not_go_on() {
    let mut s = Session::new(1, 7).unwrap();
    let t = ask(&mut s, Intent::Launch, 1);
    s.abandon(t);
    assert!(s.lock(true).is_empty());
    assert_eq!(s.take(t.id), Some(Outcome::Cancelled));
    assert_eq!(s.abandoned_starts().collect::<Vec<_>>(), [t.instance]);
    // One by the launcher goes on, and has its window after it.
    let mut s = Session::new(1, 7).unwrap();
    let t = ask(&mut s, Intent::Launch, 1);
    assert!(s.lock(true).is_empty());
    assert_eq!(s.take(t.id), Some(Outcome::Cancelled));
    assert!(s.abandoned_starts().next().is_none());
}
#[test]
fn late_completion_cannot_answer_for_replacement() {
    let mut s = Session::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Action, 1);
    let b = ask(&mut s, Intent::Action, 2);
    ready(&mut s, a.instance);
    s.next(a.instance, 4).unwrap();
    assert!(!s.cancel(a.id));
    s.retire(a.instance);
    assert_eq!(s.take(a.id), Some(Outcome::Uncertain));
    assert_eq!(s.take(b.id), Some(Outcome::Lost));
    let c = ask(&mut s, Intent::Action, 3);
    assert_ne!(a.instance, c.instance);
    ready(&mut s, c.instance);
    assert!(accept(&mut s, a.instance, Event::Complete(Reply::Handled), a.id).is_err());
    assert_eq!(s.next(c.instance, 4).unwrap().1, 3);
    assert_eq!(expire(&mut s, 100), [c.instance]);
    assert_eq!(s.take(c.id), Some(Outcome::Uncertain));
}
#[test]
fn full_queue_preserves_ownership_lock_cancels_and_timeout_reaps() {
    let mut s = Session::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Action, 1);
    for _ in 1..MAX_PENDING {
        ask(&mut s, Intent::Action, 2);
    }
    assert_eq!(
        s.submit(profile(), None, Intent::Action, 0, 10, 42),
        Err((Refusal::Busy, 42))
    );
    assert!(s.cancel(a.id));
    assert_eq!(s.take(a.id), Some(Outcome::Cancelled));
    assert!(s.lock(true).is_empty());
    assert_eq!(
        s.submit(profile(), None, Intent::Action, 0, 10, 42),
        Err((Refusal::Locked, 42))
    );
    assert_eq!(s.take(a.id + 1), Some(Outcome::Cancelled));
    assert!(s.lock(false).is_empty());
    let b = ask(&mut s, Intent::Launch, 4);
    assert_eq!(expire(&mut s, STARTUP + 1), [a.instance]);
    assert_eq!(s.take(b.id), Some(Outcome::Expired));
}
#[test]
fn retiring_with_unread_requests_closes_every_transfer() {
    use std::rc::Rc;
    let mut s = Session::new(1, 7).unwrap();
    let payload = Rc::new(());
    let a = s
        .submit(profile(), None, Intent::Documents, 0, 10, payload.clone())
        .unwrap();
    let b = s
        .submit(profile(), None, Intent::Documents, 0, 10, payload.clone())
        .unwrap();
    assert_eq!(Rc::strong_count(&payload), 3);
    s.retire(a.instance);
    assert_eq!(Rc::strong_count(&payload), 1);
    for id in [a.id, b.id] {
        assert_eq!(s.take(id), Some(Outcome::Lost));
    }
}

#[test]
fn shared_admission_coalesces_but_never_retargets_a_live_request() {
    use crate::launch::Destination::*;
    let mut s = Session::<u64>::new(1, 7).unwrap();
    let p = profile();
    let a = s
        .admit(Bundle(p, None), Intent::Launch, 1, 100, 10)
        .unwrap();
    let b = s
        .admit(Bundle(p, None), Intent::Launch, 2, 100, 11)
        .unwrap();
    assert_eq!(a.instance, b.instance);
    assert!(a.startup.is_some() && b.startup.is_none());
    assert_eq!(
        s.admit(Live(a.instance), Intent::Reopen, 2, 100, 12),
        Err(sumi_proto::app::control::ResultCode::Stale)
    );
    ready(&mut s, a.instance);
    let c = s.admit(Live(a.instance), Intent::Quit, 4, 100, 12).unwrap();
    for (t, intent) in [(a, Intent::New), (b, Intent::Reopen), (c, Intent::Quit)] {
        let (packet, _) = s.next(a.instance, 5).unwrap();
        assert_eq!(packet.event, Event::Deliver(intent));
        assert_eq!(s.take(t.id), None);
        accept(&mut s, t.instance, Event::Complete(Reply::Handled), t.id).unwrap();
        assert_eq!(s.take(t.id), Some(Outcome::Replied(Reply::Handled)));
    }
    s.retire(a.instance);
    assert!(
        s.admit(Live(a.instance), Intent::Reopen, 6, 100, 13)
            .is_err()
    );
    assert_eq!(s.running().count(), 0);
}

/// Only a request that starts a process needs the icon. An app that runs is
/// never refused because its icon is gone.
#[test]
fn only_a_new_process_needs_the_check() {
    use crate::launch::Destination::{self, *};
    use sumi_proto::app::control::ResultCode as Code;
    let kinds = [
        Intent::Launch,
        Intent::Documents,
        Intent::Action,
        Intent::Reopen,
        Intent::Quit,
    ];
    // Whether the request goes on without the icon.
    let passes =
        |s: &Session<u64>, p, target, intent| s.route(p, target, intent, || Err("no icon")).is_ok();
    let mut s = Session::<u64>::new(1, 7).unwrap();
    let p = profile();
    for intent in kinds {
        // Nothing runs, so to show or to quit it has no effect, as before.
        let harmless = matches!(intent, Intent::Reopen | Intent::Quit);
        assert_eq!(passes(&s, p, None, intent), harmless, "{intent:?}");
    }
    let Ok::<_, ()>(to) = s.route(p, None, Intent::Launch, || Ok(())) else {
        panic!("checked")
    };
    let a = s.admit(to, Intent::Launch, 1, 100, 0).unwrap();
    assert!(a.startup.is_some());
    // It is still starting, then it runs.
    for step in 0..2 {
        for intent in kinds {
            for target in [None, Some(a.instance)] {
                assert!(passes(&s, p, target, intent), "{step} {intent:?}");
            }
        }
        if step == 0 {
            ready(&mut s, a.instance);
        }
    }
    let reuse =
        |s: &Session<u64>, intent| -> Destination { s.route(p, None, intent, || Err(())).unwrap() };
    let to = reuse(&s, Intent::Documents);
    let b = s.admit(to, Intent::Documents, 2, 100, 0).unwrap();
    assert_eq!((b.instance, b.startup), (a.instance, None));
    // Another installation, for example a changed copy, is not the one that runs.
    let other = Profile {
        installation: [9; 32],
        ..p
    };
    assert!(!passes(&s, other, None, Intent::Launch));

    // It ends between the decision and the start: nothing new may start.
    for intent in kinds {
        let mut s = Session::<u64>::new(1, 7).unwrap();
        let a = s.admit(Bundle(p, None), Intent::Launch, 1, 100, 0).unwrap();
        ready(&mut s, a.instance);
        let to = reuse(&s, intent);
        s.retire(a.instance);
        assert_eq!(s.admit(to, intent, 2, 100, 0), Err(Code::Stale));
        assert_eq!(s.running().count(), 0);
    }
}
/// Such an app starts again for each file, unless one instance was named.
#[test]
fn a_new_instance_needs_the_check_beside_one_that_runs() {
    use crate::launch::Destination::*;
    let mut s = Session::<u64>::new(1, 7).unwrap();
    let p = Profile {
        multiple: true,
        ..profile()
    };
    let a = s.admit(Bundle(p, None), Intent::Launch, 1, 100, 0).unwrap();
    ready(&mut s, a.instance);
    for (target, intent, passes) in [
        (None, Intent::Launch, false),
        (None, Intent::Documents, false),
        (None, Intent::Action, true),
        (None, Intent::Reopen, true),
        (Some(a.instance), Intent::Documents, true),
    ] {
        let to = s.route(p, target, intent, || Err(()));
        assert_eq!(to.is_ok(), passes, "{target:?} {intent:?}");
    }
}

#[test]
fn shared_admission_respects_lock_targets_and_failed_starts() {
    use crate::launch::Destination::*;
    use sumi_proto::app::control::ResultCode as Code;
    let mut s = Session::<u64>::new(1, 7).unwrap();
    let p = Profile {
        multiple: true,
        ..profile()
    };
    let start = |s: &mut Session<u64>| s.admit(Bundle(p, None), Intent::Launch, 1, 100, 0);
    let a = start(&mut s).unwrap();
    let b = start(&mut s).unwrap();
    assert_ne!(a.instance, b.instance);
    assert_eq!(
        s.admit(Bundle(p, None), Intent::Reopen, 1, 100, 0),
        Err(Code::Ambiguous)
    );
    let target = s
        .admit(Bundle(p, Some(b.instance)), Intent::Reopen, 1, 100, 0)
        .unwrap();
    assert_eq!(target.instance, b.instance);
    s.reject(a.instance, Outcome::Replied(Reply::Failed));
    assert_eq!(s.take(a.id), Some(Outcome::Replied(Reply::Failed)));
    ready(&mut s, b.instance);
    s.next(b.instance, 3).unwrap();
    s.retire(b.instance);
    assert_eq!(s.take(b.id), Some(Outcome::Uncertain));
    assert_eq!(s.take(target.id), Some(Outcome::Lost));
    let failed = start(&mut s).unwrap();
    assert_eq!(expire(&mut s, STARTUP + 2), vec![failed.instance]);
    assert_eq!(s.take(failed.id), Some(Outcome::Expired));
    assert!(s.lock(true).is_empty());
    assert_eq!(start(&mut s), Err(Code::Denied));
}

/// `tell`: a refusal reads as "is not running". The payload is the app's end of
/// the reply channel, so it must be dropped as well.
#[test]
fn an_action_for_a_running_app_never_starts_one() {
    use crate::launch::Destination::*;
    use std::rc::Rc;
    use sumi_proto::app::control::ResultCode as Code;
    let intents = [Intent::Action, Intent::Reopen, Intent::Quit];
    for multiple in [false, true] {
        let p = Profile {
            multiple,
            ..profile()
        };
        let mut s = Session::<Rc<()>>::new(1, 7).unwrap();
        let reply = Rc::new(());
        let refused = |s: &mut Session<Rc<()>>, i, live: usize| {
            for intent in intents {
                let result = s.admit(Live(i), intent, 1, 100, reply.clone());
                assert_eq!(result, Err(Code::Stale));
            }
            assert_eq!(s.running().count(), live);
            assert_eq!(Rc::strong_count(&reply), 1 + s.results.len());
        };
        // A number that means nothing.
        let nowhere = Instance {
            session: 1,
            serial: 9,
        };
        refused(&mut s, nowhere, 0);
        assert_eq!(s.deadline(), None);
        // Waiting for its start, which may still be refused.
        let a = s
            .admit(Bundle(p, None), Intent::Launch, 1, 100, reply.clone())
            .unwrap();
        refused(&mut s, a.instance, 1);
        s.bind(a.instance, Owner::from(&stamp())).unwrap();
        let event = |s: &mut Session<Rc<()>>, request, event| {
            let instance = a.instance;
            let packet = Packet {
                instance,
                request,
                event,
            };
            s.receive(instance, &stamp(), packet, 3).unwrap();
        };
        event(&mut s, 0, Event::Ready(Intent::ALL));
        drop(s.next(a.instance, 3).unwrap());
        event(&mut s, a.id, Event::Complete(Reply::Handled));
        s.take(a.id).unwrap();
        for intent in intents {
            let t = s
                .admit(Live(a.instance), intent, 4, 100, reply.clone())
                .unwrap();
            assert_eq!((t.instance, t.startup), (a.instance, None));
            let (packet, _) = s.next(a.instance, 5).unwrap();
            assert_eq!(packet.event, Event::Deliver(intent));
            event(&mut s, t.id, Event::Complete(Reply::Handled));
            assert_eq!(s.take(t.id), Some(Outcome::Replied(Reply::Handled)));
        }
        // It ends after `tell` listed it, with one action accepted already.
        let t = s
            .admit(Live(a.instance), Intent::Action, 6, 100, reply.clone())
            .unwrap();
        s.retire(a.instance);
        assert_eq!(s.take(t.id), Some(Outcome::Lost));
        refused(&mut s, a.instance, 0);
        // Nothing else goes this way, and the shell still starts apps.
        for intent in [Intent::Launch, Intent::Documents, Intent::New] {
            assert_eq!(
                s.admit(Live(a.instance), intent, 8, 100, reply.clone()),
                Err(Code::Denied)
            );
        }
        let cold = s
            .admit(Bundle(p, None), Intent::Action, 9, 100, reply.clone())
            .unwrap();
        assert!(cold.startup.is_some());
    }
}

/// `tell --instance`, with an app that runs twice.
#[test]
fn a_request_for_a_running_app_reaches_exactly_that_copy() {
    use crate::launch::Destination::*;
    let p = Profile {
        multiple: true,
        ..profile()
    };
    let mut s = Session::<u64>::new(1, 7).unwrap();
    // Says what the copy `pid` answers.
    let says = |s: &mut Session<u64>, t: Ticket, pid, request, event| {
        let instance = t.instance;
        let packet = Packet {
            instance,
            request,
            event,
        };
        let stamp = Stamp { pid, ..stamp() };
        s.receive(instance, &stamp, packet, 3).unwrap();
    };
    let handled = Event::Complete(Reply::Handled);
    let mut copies = Vec::new();
    for pid in [1, 2] {
        let t = s.admit(Bundle(p, None), Intent::Launch, 1, 100, 0).unwrap();
        s.bind(t.instance, Owner::from(&Stamp { pid, ..stamp() }))
            .unwrap();
        says(&mut s, t, pid, 0, Event::Ready(Intent::ALL));
        s.next(t.instance, 3).unwrap();
        says(&mut s, t, pid, t.id, handled);
        copies.push((t.instance, pid));
    }
    for (i, pid) in copies {
        for intent in [Intent::Action, Intent::Reopen, Intent::Quit] {
            let t = s.admit(Live(i), intent, 4, 100, 0).unwrap();
            assert_eq!((t.instance, t.startup), (i, None));
            let (packet, _) = s.next(i, 5).unwrap();
            assert_eq!((packet.instance, packet.event), (i, Event::Deliver(intent)));
            says(&mut s, t, pid, t.id, handled);
        }
    }
}

/// Ctrl+C on `tell`, or its shell ends.
#[test]
fn a_request_for_a_running_app_can_be_taken_back_until_it_is_delivered() {
    use crate::launch::Destination::Live;
    let mut s = Session::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Launch, 1);
    ready(&mut s, a.instance);
    s.next(a.instance, 3).unwrap();
    accept(&mut s, a.instance, Event::Complete(Reply::Handled), a.id).unwrap();
    let admit =
        |s: &mut Session<u64>, intent| s.admit(Live(a.instance), intent, 4, 100, 0).unwrap();
    for intent in [Intent::Action, Intent::Reopen, Intent::Quit] {
        let first = admit(&mut s, intent);
        let gone = admit(&mut s, intent);
        let last = admit(&mut s, intent);
        assert_eq!(s.next(a.instance, 5).unwrap().0.request, first.id);
        s.abandon(first);
        s.abandon(gone);
        assert_eq!(s.take(gone.id), Some(Outcome::Cancelled));
        // The app has this one, and finishes it.
        assert_eq!(s.take(first.id), None);
        let done = Event::Complete(Reply::Handled);
        accept(&mut s, a.instance, done, first.id).unwrap();
        assert_eq!(s.take(first.id), Some(Outcome::Replied(Reply::Handled)));
        // The next caller is not affected, and neither is the app.
        assert_eq!(s.next(a.instance, 5).unwrap().0.request, last.id);
        accept(&mut s, a.instance, done, last.id).unwrap();
        s.take(last.id).unwrap();
        assert!(s.abandoned_starts().next().is_none());
    }
}

/// A request that fails anyway needs no icon, and fails as it does without `route`.
#[test]
fn a_request_without_one_clear_target_needs_no_check() {
    use crate::launch::Destination::*;
    use sumi_proto::app::control::ResultCode as Code;
    let p = Profile {
        multiple: true,
        ..profile()
    };
    let mut s = Session::<u64>::new(1, 7).unwrap();
    let mut start = || {
        let t = s.admit(Bundle(p, None), Intent::Launch, 1, 100, 0);
        t.unwrap().instance
    };
    let (gone, first, second) = (start(), start(), start());
    s.retire(gone);
    let mut ask = |target, intent| {
        let to = s.route(p, target, intent, || Err(Code::Failed))?;
        assert!(matches!(to, Reuse(..)));
        let t = s.admit(to, intent, 2, 100, 0)?;
        assert_eq!(t.startup, None);
        Ok(t.instance)
    };
    for intent in [
        Intent::Launch,
        Intent::Documents,
        Intent::Action,
        Intent::Reopen,
        Intent::Quit,
    ] {
        // The one that was named has gone. The others do not take its place.
        assert_eq!(ask(Some(gone), intent), Err(Code::Stale), "{intent:?}");
        for i in [first, second] {
            assert_eq!(ask(Some(i), intent), Ok(i), "{intent:?}");
        }
        // Without a name a start is a new copy, and the rest is for one of two.
        let expected = match intent {
            Intent::Launch | Intent::Documents => Code::Failed,
            _ => Code::Ambiguous,
        };
        assert_eq!(ask(None, intent), Err(expected), "{intent:?}");
    }
    assert_eq!(s.running().count(), 2);
}

#[test]
fn late_or_locked_acknowledgements_cannot_move_focus() {
    let mut s = Session::<u64>::new(1, 7).unwrap();
    let a = ask(&mut s, Intent::Launch, 0);
    ready(&mut s, a.instance);
    s.next(a.instance, 2).unwrap();
    accept(&mut s, a.instance, Event::Complete(Reply::Handled), a.id).unwrap();
    s.take(a.id);
    for late in [true, false] {
        let t = s.submit(profile(), None, Intent::Reopen, 4, 10, 0).unwrap();
        s.next(t.instance, 5).unwrap();
        assert!(!s.can_focus(t.id));
        s.receive(
            t.instance,
            &stamp(),
            Packet {
                instance: t.instance,
                request: t.id,
                event: Event::Complete(Reply::Handled),
            },
            if late { 10 } else { 6 },
        )
        .unwrap();
        assert_eq!(s.can_focus(t.id), !late);
        assert!(s.lock(true).is_empty());
        assert!(!s.can_focus(t.id));
        s.take(t.id);
        assert!(s.lock(false).is_empty());
        assert!(!s.can_focus(t.id));
    }
}

#[test]
fn unsupported_cold_document_does_not_leave_an_invisible_job() {
    let mut s = Session::new(1, 7).unwrap();
    let t = ask(&mut s, Intent::Documents, 1);
    s.bind(t.instance, Owner::from(&stamp())).unwrap();
    accept(&mut s, t.instance, Event::Ready(Intent::Launch.bit()), 0).unwrap();
    assert!(s.next(t.instance, 4).is_none());
    assert_eq!(s.take(t.id), Some(Outcome::Replied(Reply::Unsupported)));
    assert_eq!(s.abandoned_starts().collect::<Vec<_>>(), [t.instance]);
}

/// What Kami registered for an app with documents before a file had a name.
const OLD_APP: u16 = 1 << 2 | 1 | 1 << 1 | 1 << 8 | 1 << 9;

#[test]
fn a_running_old_app_refuses_a_file_and_goes_on() {
    use std::rc::Rc;
    let mut s = Session::new(1, 7).unwrap();
    let file = Rc::new(());
    let ask = |s: &mut Session<Option<Rc<()>>>, intent, payload| {
        s.submit(profile(), None, intent, 1, 100, payload).unwrap()
    };
    let accept = |s: &mut Session<Option<Rc<()>>>, i, event, request| {
        let p = Packet {
            instance: i,
            request,
            event,
        };
        s.receive(i, &stamp(), p, 3).unwrap()
    };
    let start = ask(&mut s, Intent::Launch, None);
    let i = start.instance;
    s.bind(i, Owner::from(&stamp())).unwrap();
    accept(&mut s, i, Event::Ready(OLD_APP), 0);
    let (p, _) = s.next(i, 4).unwrap();
    assert_eq!(p.event, Event::Deliver(Intent::New));
    accept(&mut s, i, Event::Complete(Reply::Handled), p.request);

    let alone = ask(&mut s, Intent::Documents, Some(file.clone()));
    assert_eq!(alone.instance, i);
    assert!(s.next(i, 4).is_none());
    assert_eq!(s.take(alone.id), Some(Outcome::Outdated));
    assert_eq!(Rc::strong_count(&file), 1);

    // A request behind the file still reaches the app.
    let behind = ask(&mut s, Intent::Documents, Some(file.clone()));
    let reopen = ask(&mut s, Intent::Launch, None);
    let (p, payload) = s.next(i, 4).unwrap();
    assert_eq!(
        (p.event, p.request, payload),
        (Event::Deliver(Intent::Reopen), reopen.id, None)
    );
    assert_eq!(s.take(behind.id), Some(Outcome::Outdated));
    assert_eq!(Rc::strong_count(&file), 1);
    accept(&mut s, i, Event::Complete(Reply::Handled), reopen.id);
    assert_eq!(s.take(reopen.id), Some(Outcome::Replied(Reply::Handled)));
    assert_eq!(s.running().collect::<Vec<_>>(), [(i, profile(), true)]);
    assert!(s.abandoned_starts().next().is_none());
    assert!(expire(&mut s, STARTUP * 2).is_empty());
}

#[test]
fn an_old_app_started_for_a_file_gives_a_definite_refusal() {
    use std::rc::Rc;
    let file = Rc::new(());
    for registers in [false, true] {
        let mut s = Session::new(1, 7).unwrap();
        let t = s
            .submit(profile(), None, Intent::Documents, 1, 100, file.clone())
            .unwrap();
        let i = t.instance;
        s.bind(i, Owner::from(&stamp())).unwrap();
        let refusal = if registers {
            // It ignores why it was started. It is closed again.
            let p = Packet {
                instance: i,
                request: 0,
                event: Event::Ready(OLD_APP),
            };
            s.receive(i, &stamp(), p, 3).unwrap();
            assert!(s.next(i, 4).is_none());
            assert_eq!(s.abandoned_starts().collect::<Vec<_>>(), [i]);
            // Closing it does not change what is known about it.
            s.retire(i);
            Outcome::Outdated
        } else {
            // It cannot read the reason and exits, as an old Kami app does.
            assert!(s.next(i, 4).is_none());
            s.retire(i);
            Outcome::Lost
        };
        // The file was never sent, so this is not `Uncertain`.
        assert_eq!(s.take(t.id), Some(refusal));
        assert_eq!(Rc::strong_count(&file), 1);
    }
}

#[test]
fn only_the_old_bit_without_the_new_one_makes_an_app_outdated() {
    for (mask, outdated) in [
        (OLD_APP, true),
        (OLD_APP | Intent::Documents.bit(), false),
        (Intent::Documents.bit(), false),
        (Intent::Launch.bit(), false),
        (0, false),
    ] {
        let mut s = Session::new(1, 7).unwrap();
        let t = ask(&mut s, Intent::Documents, 1);
        s.bind(t.instance, Owner::from(&stamp())).unwrap();
        accept(&mut s, t.instance, Event::Ready(mask), 0).unwrap();
        assert_eq!(s.outdated(t.instance), outdated, "{mask:#b}");
        let sent = s.next(t.instance, 4).is_some();
        assert_eq!(sent, mask & Intent::Documents.bit() != 0);
        let expected = match (sent, outdated) {
            (true, _) => None,
            (_, true) => Some(Outcome::Outdated),
            (_, false) => Some(Outcome::Replied(Reply::Unsupported)),
        };
        assert_eq!(s.take(t.id), expected, "{mask:#b}");
        // Nothing but a file needs a newer SDK.
        if !sent {
            let t = ask(&mut s, Intent::Url, 1);
            assert!(s.next(t.instance, 4).is_none());
            assert_eq!(s.take(t.id), Some(Outcome::Replied(Reply::Unsupported)));
        }
    }
}
