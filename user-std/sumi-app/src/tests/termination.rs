use super::*;
use sumi_proto::app::{
    Instance,
    termination::{Attempt, Message, Reason, Step},
};
const I: Instance = Instance {
    session: 33,
    serial: 4,
};
const L: Launch = Launch {
    window: 8,
    generation: 33,
    instance: Some(I),
    reason: sumi_proto::app::Intent::Login,
};
fn ready(open: bool) -> Dispatcher<u32> {
    let mut d = Dispatcher::new(L);
    while d.poll().is_some() {}
    if open {
        d.opened();
        d.focus(true);
        while d.poll().is_some() {}
    }
    d
}
fn msg(n: u64, step: Step) -> Message {
    Message {
        instance: I,
        attempt: Attempt {
            session: I.session,
            number: n,
        },
        step,
    }
}
fn begin(n: u64) -> Message {
    msg(n, Step::Prepare(Reason::Logout))
}
#[test]
fn ready_preserves_window_until_commit_and_freezes_new_edits() {
    let mut d = ready(true);
    assert!(d.session_message(begin(1)));
    let Some(Event::ShouldTerminate(t)) = d.poll() else {
        panic!()
    };
    assert_eq!(t.termination(), Some((Reason::Logout, begin(1).attempt)));
    assert!(d.decide(t, Vote::Defer));
    assert_eq!(d.take_vote(), Some(msg(1, Step::Pending)));
    assert!(d.decide(t, Vote::Defer));
    assert!(d.take_vote().is_none());
    assert!(!d.session_message(msg(1, Step::Commit)));
    assert!(d.decide(t, Vote::Allow));
    assert_eq!(d.take_vote(), Some(msg(1, Step::Ready)));
    assert!(d.prepared());
    assert!(d.active());
    assert_eq!(d.post(L, 4), Err(4));
    d.quit();
    d.close();
    assert_eq!(d.poll(), None);
    assert!(d.session_message(msg(1, Step::Abort)));
    assert!(!d.prepared());
    assert_eq!(
        d.poll(),
        Some(Event::TerminationCancelled(begin(1).attempt))
    );
    assert!(!d.decide(t, Vote::Allow));
    assert!(!d.session_message(begin(1)));
    assert_eq!(d.post(L, 4), Ok(()));
    assert_eq!(d.poll(), Some(Event::Source(4)));
    assert!(d.session_message(begin(2)));
    let q = d.poll().unwrap();
    d.default_action(&q);
    assert_eq!(d.take_vote(), Some(msg(2, Step::Ready)));
    assert!(!d.session_message(msg(1, Step::Abort)));
    assert!(d.session_message(msg(2, Step::Commit)));
    assert_eq!(d.poll(), Some(Event::WillTerminate));
    assert_eq!(d.poll(), Some(Event::WillClose));
    while let Some(e) = d.poll() {
        assert!(!matches!(e, Event::ShouldTerminate(_)))
    }
    d.destroyed();
    assert_eq!(d.poll(), Some(Event::DidClose(8)));
    assert!(d.ended());
    assert!(!d.session_message(msg(2, Step::Commit)));
}
#[test]
fn exact_session_and_instance_and_loss_invalidate_a_deferred_vote() {
    let mut d = ready(true);
    let q = begin(1);
    assert!(!d.session_message(Message {
        instance: Instance { serial: 9, ..I },
        ..q
    }));
    assert!(!d.session_message(Message {
        attempt: Attempt {
            session: 8,
            number: 1
        },
        ..q
    }));
    assert!(!d.session_message(msg(1, Step::Force)));
    assert!(d.session_message(q));
    let Some(Event::ShouldTerminate(t)) = d.poll() else {
        panic!()
    };
    d.decide(t, Vote::Defer);
    d.lost();
    assert_eq!(d.take_vote(), None);
    assert!(!d.decide(t, Vote::Allow));
    assert_eq!(d.poll(), Some(Event::DesktopLost));
    assert!(d.ended());
}
#[test]
fn abort_or_force_before_dispatch_makes_queued_votes_unreachable() {
    let mut d = ready(false);
    assert!(d.session_message(begin(1)));
    assert!(d.session_message(msg(1, Step::Abort)));
    assert_eq!(
        d.poll(),
        Some(Event::TerminationCancelled(begin(1).attempt))
    );
    assert_eq!(d.poll(), None);
    assert!(d.session_message(begin(2)));
    assert!(d.session_message(msg(2, Step::Force)));
    assert_eq!(d.poll(), Some(Event::WillTerminate));
    assert!(d.ended());
}
#[test]
fn a_local_close_decision_is_retained_on_abort() {
    let mut d = ready(true);
    d.close();
    let Some(Event::ShouldClose(token)) = d.poll() else {
        panic!()
    };
    assert!(d.session_message(begin(1)));
    assert_eq!(d.take_vote(), Some(msg(1, Step::Cancel)));
    assert!(d.session_message(msg(1, Step::Abort)));
    assert!(d.decide(token, Vote::Cancel));
    assert!(d.active());
}
#[test]
fn withdrawing_the_tray_presence_resumes_last_window_quit() {
    let mut d = ready(true);
    let presence = Rc::new(std::cell::Cell::new(Some(7)));
    d.presence = Some(Rc::downgrade(&presence));
    d.close();
    while let Some(e) = d.poll() {
        d.default_action(&e)
    }
    d.destroyed();
    while let Some(e) = d.poll() {
        assert!(!matches!(e, Event::ShouldTerminate(_)));
        d.default_action(&e)
    }
    assert!(!d.ended());
    presence.set(None);
    assert!(matches!(d.poll(), Some(Event::ShouldTerminate(_))));
    assert_eq!(d.poll(), None);
}
#[test]
fn events_already_queued_are_released_only_after_abort() {
    let mut d = ready(true);
    assert!(d.session_message(begin(1)));
    d.post(L, 4).unwrap();
    let q = d.poll().unwrap();
    d.default_action(&q);
    assert!(d.session_message(msg(1, Step::Abort)));
    assert_eq!(
        d.poll(),
        Some(Event::TerminationCancelled(begin(1).attempt))
    );
    assert_eq!(d.poll(), Some(Event::Source(4)));
}
#[test]
fn delegate_can_cancel_session_termination_without_quitting() {
    #[derive(Default)]
    struct D {
        asked: usize,
        aborted: usize,
    }
    impl Delegate<u32> for D {
        fn should_terminate(&mut self, t: Token) -> Vote {
            assert!(t.termination().is_some());
            self.asked += 1;
            Vote::Cancel
        }
        fn termination_cancelled(&mut self, a: Attempt) {
            assert_eq!(a, begin(1).attempt);
            self.aborted += 1;
        }
    }
    let mut d = ready(false);
    let mut h = D::default();
    assert!(d.session_message(begin(1)));
    while d.dispatch(&mut h) {}
    assert_eq!(d.take_vote(), Some(msg(1, Step::Cancel)));
    assert!(d.session_message(msg(1, Step::Abort)));
    while d.dispatch(&mut h) {}
    assert_eq!((h.asked, h.aborted), (1, 1));
    assert!(!d.ended());
}

#[derive(Default)]
struct Draft(Vec<u8>);

impl Delegate<Vec<u8>> for Draft {
    fn notify(&mut self, e: Event<Vec<u8>>) {
        match e {
            Event::Source(edit) => self.0.extend(edit),
            Event::WillClose => self.0.clear(),
            _ => {}
        }
    }
}

fn editing(target: Launch, bytes: &[u8]) -> (Dispatcher<Vec<u8>>, Draft) {
    let mut d = Dispatcher::new(target);
    let mut draft = Draft::default();
    while d.dispatch(&mut draft) {}
    d.opened();
    d.focus(true);
    d.post(target, bytes.to_vec()).unwrap();
    while d.dispatch(&mut draft) {}
    (d, draft)
}

#[test]
fn peer_cancellation_during_pending_save_retains_both_drafts() {
    let peer = Instance { serial: 5, ..I };
    let other = Launch {
        instance: Some(peer),
        window: 9,
        ..L
    };
    let (mut a, mut first) = editing(L, b"notes");
    let (mut b, mut second) = editing(other, b"pixels");
    let for_peer = |step| Message {
        instance: peer,
        ..msg(1, step)
    };
    assert!(a.session_message(begin(1)));
    assert!(b.session_message(for_peer(begin(1).step)));
    let Some(Event::ShouldTerminate(save)) = a.poll() else {
        panic!()
    };
    assert!(a.decide(save, Vote::Defer));
    assert_eq!(a.take_vote(), Some(msg(1, Step::Pending)));
    let Some(Event::ShouldTerminate(cancel)) = b.poll() else {
        panic!()
    };
    assert!(b.decide(cancel, Vote::Cancel));
    assert_eq!(b.take_vote(), Some(for_peer(Step::Cancel)));

    // The session owner broadcasts Abort even to participants still saving.
    assert!(a.session_message(msg(1, Step::Abort)));
    assert!(b.session_message(for_peer(Step::Abort)));
    for (d, draft, target) in [(&mut a, &mut first, L), (&mut b, &mut second, other)] {
        assert_eq!(
            d.poll(),
            Some(Event::TerminationCancelled(begin(1).attempt))
        );
        assert_eq!(d.key_window(), Some(target.window));
        d.post(target, vec![b'!']).unwrap();
        while d.dispatch(draft) {}
    }
    assert_eq!(first.0, b"notes!");
    assert_eq!(second.0, b"pixels!");

    assert!(a.session_message(begin(2)));
    let Some(Event::ShouldTerminate(retry)) = a.poll() else {
        panic!()
    };
    assert!(!a.decide(save, Vote::Allow));
    assert_eq!(a.take_vote(), None);
    assert!(a.decide(retry, Vote::Allow));
    assert_eq!(a.take_vote(), Some(msg(2, Step::Ready)));
}

#[test]
fn deferred_close_loss_preserves_draft_and_rejects_reused_window_number() {
    let (mut old, mut draft) = editing(L, b"unsaved");
    assert!(old.set_responder(L.window, Some(7)));
    while old.dispatch(&mut draft) {}
    old.close();
    let Some(Event::ShouldClose(token)) = old.poll() else {
        panic!()
    };
    assert!(old.decide(token, Vote::Defer));
    old.post(L, b"obsolete".to_vec()).unwrap();
    old.lost();
    assert_eq!(old.main_window(), None);
    assert_eq!(old.key_window(), None);
    assert_eq!(old.responder(), None);
    assert_eq!(old.poll(), Some(Event::DesktopLost));
    assert!(old.ended());
    assert_eq!(old.poll(), None);

    let next = Launch {
        generation: L.generation + 1,
        ..L
    };
    let mut replacement = Dispatcher::new(next);
    while replacement.dispatch(&mut draft) {}
    replacement.opened();
    while replacement.dispatch(&mut draft) {}
    replacement.close();
    let Some(Event::ShouldClose(current)) = replacement.poll() else {
        panic!()
    };
    assert!(!replacement.decide(token, Vote::Allow));
    assert!(replacement.decide(current, Vote::Cancel));
    assert_eq!(replacement.post(L, vec![1]), Err(vec![1]));
    replacement.post(next, vec![b'!']).unwrap();
    while replacement.dispatch(&mut draft) {}
    assert_eq!(draft.0, b"unsaved!");
}
