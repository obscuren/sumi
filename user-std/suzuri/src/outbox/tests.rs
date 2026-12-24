use super::*;
use Message::*;

/// A channel with this many places, and the time.
fn flush(q: &mut Outbox, now: u64, room: usize) -> Vec<Message> {
    let mut sent = Vec::new();
    q.flush(now, |m| {
        if sent.len() == room {
            return Err(Error::ShouldWait);
        }
        sent.push(m.clone());
        Ok(())
    })
    .unwrap();
    sent
}
#[test]
fn what_does_not_fit_comes_later_in_its_order() {
    let mut q = Outbox::default();
    assert_eq!(q.deadline(), u64::MAX);
    let all = [Selected(1), DragMotion, DragRelease, Denied, DragCancel];
    all.iter().for_each(|m| q.push(m.clone()));
    assert_eq!(flush(&mut q, 5, 2), all[..2]);
    assert_eq!(q.deadline(), 5 + RETRY_NS);
    // Something new does not overtake it, and is no reason to try at once.
    q.push(Selected(2));
    assert_eq!(flush(&mut q, 4 + RETRY_NS, 9), []);
    assert_eq!(flush(&mut q, 5 + RETRY_NS, 1), all[2..3]);
    assert_eq!(q.deadline(), 5 + 2 * RETRY_NS);
    let rest = flush(&mut q, 5 + 2 * RETRY_NS, 9);
    assert_eq!(rest, [Denied, DragCancel, Selected(2)]);
    assert_eq!(q.deadline(), u64::MAX);
    q.push(DragRelease);
    assert_eq!(flush(&mut q, 6 + 2 * RETRY_NS, 9), [DragRelease]);
}
#[test]
fn only_a_channel_that_is_gone_is_an_error() {
    let mut q = Outbox::default();
    q.push(DragRelease);
    assert_eq!(q.flush(5, |_| Err(Error::NoMemory)), Ok(()));
    let gone = q.flush(5 + RETRY_NS, |_| Err(Error::PeerClosed));
    assert_eq!(gone, Err(Error::PeerClosed));
}
#[test]
fn motion_that_waits_is_one_motion() {
    let mut q = Outbox::default();
    for m in [
        DragMotion,
        DragMotion,
        DragRelease,
        DragMotion,
        Denied,
        Denied,
        DragMotion,
        DragMotion,
    ] {
        q.push(m)
    }
    // Two answers are two.
    let all = [
        DragMotion,
        DragRelease,
        DragMotion,
        Denied,
        Denied,
        DragMotion,
    ];
    assert_eq!(flush(&mut q, 0, 9), all);
}
#[test]
fn a_desktop_that_reads_nothing_gets_nothing_new() {
    let mut q = Outbox::default();
    assert_eq!(flush(&mut q, 0, 0), []);
    for n in 0..MAX as u64 {
        assert!(q.has_room());
        q.push(Selected(n));
    }
    assert!(!q.has_room());
    // What has begun goes on.
    q.push(DragRelease);
    assert_eq!(flush(&mut q, 0, MAX + 9).last(), Some(&DragRelease));
    assert!(q.has_room());
}
/// A broken desktop asks again and again, and reads nothing.
#[test]
fn answers_that_nobody_reads_have_a_bound() {
    let mut q = Outbox::default();
    assert_eq!(flush(&mut q, 0, 0), []);
    let text = || Data(1, "x".repeat(32 << 10));
    q.push(DragRelease);
    for _ in 0..10 * MAX {
        q.answer(text(), Refused(1));
    }
    q.push(DragCancel);
    let all = flush(&mut q, RETRY_NS, usize::MAX);
    assert_eq!(all.len(), MAX + 1);
    assert_eq!((&all[0], &all[MAX]), (&DragRelease, &DragCancel));
    assert_eq!(all[1..=TEXTS], vec![text(); TEXTS]);
    assert!(all[1 + TEXTS..MAX].iter().all(|m| *m == Refused(1)));
    // It reads again.
    q.answer(text(), Refused(1));
    assert_eq!(flush(&mut q, 2 * RETRY_NS, 9), [text()]);
}
