//! The alert client's state (6I-11c) against a scripted fake link:
//! registration replays nothing, a restart is reported and replayed,
//! failures reconnect with a doubling pause, refusals are returned.
use super::*;
use crate::kura::alert::{
    DAMAGE, DEGRADED, NOWAIT,
    follow::{Event, FIRST_PAUSE, Follow, LAST_PAUSE, Link, refused, state_text},
};
use crate::{BUSY, UNAVAILABLE, UNSUPPORTED, from_error};
use alloc::{collections::VecDeque, vec, vec::Vec};
use sumi_abi::Error;

const PEER_CLOSED: Status = from_error(Error::PeerClosed);
const TIMED_OUT: Status = from_error(Error::TimedOut);

#[derive(Default)]
struct Fake {
    now: u64,
    opens: VecDeque<Result<(), Status>>,
    answers: VecDeque<Result<Wake, Status>>,
    health: Option<PoolState>,
    /// Answers to `health` before `health` itself.
    healths: VecDeque<Result<PoolState, Status>>,
    asked: u32,
    open: bool,
    opened: u32,
    closed: u32,
    sent: Vec<Wait>,
    slept: Vec<u64>,
}

impl Link for Fake {
    fn open(&mut self, _: u64) -> Result<(), Status> {
        assert!(!self.open, "opened twice");
        self.opened += 1;
        let r = self.opens.pop_front().unwrap_or(Ok(()));
        self.open = r.is_ok();
        r
    }
    fn close(&mut self) {
        assert!(self.open, "closed a closed link");
        self.open = false;
        self.closed += 1;
    }
    fn wait(&mut self, wait: &Wait, until: u64) -> Result<Wake, Status> {
        assert!(self.open);
        self.sent.push(*wait);
        match self.answers.pop_front() {
            Some(r) => r,
            None => {
                self.now = self.now.max(until);
                Err(TIMED_OUT)
            }
        }
    }
    fn health(&mut self, _: u64) -> Result<PoolState, Status> {
        self.asked += 1;
        self.healths
            .pop_front()
            .unwrap_or(self.health.ok_or(UNAVAILABLE))
    }
    fn now(&self) -> u64 {
        self.now
    }
    fn sleep(&mut self, at: u64) {
        self.slept.push(at);
        self.now = self.now.max(at);
    }
}

fn alert(seq: u64, class: u8) -> Alert {
    Alert {
        seq,
        pool: 0,
        class,
        state: PoolState::Degraded,
        read_only: false,
        utc: 0,
        suppressed: 0,
    }
}

fn wake(instance: u64, latest: u64, notices: u64, a: Option<Alert>, lost: bool) -> Wake {
    Wake {
        instance,
        latest,
        notices,
        lost,
        alert: a,
    }
}

fn follow(answers: Vec<Result<Wake, Status>>) -> Follow<Fake> {
    Follow::new(Fake {
        answers: answers.into(),
        health: Some(PoolState::Healthy),
        ..Fake::default()
    })
}

const END: u64 = 1_000_000_000_000;

#[test]
fn registration_replays_nothing_and_asks_for_notices_once() {
    let mut f = follow(vec![
        Ok(wake(7, 5, 3, None, false)),
        Ok(wake(7, 6, 3, Some(alert(6, DEGRADED)), false)),
    ]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Alert(alert(6, DEGRADED))));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    let sent = &f.link().sent;
    assert_eq!(sent[0], Wait::default());
    // The second wait continues after the registration's latest, with its
    // notice count; the third after the alert.
    assert_eq!(
        sent[1],
        Wait {
            instance: 7,
            after: 5,
            notices: 3,
            flags: 0
        }
    );
    assert_eq!(sent[2].after, 6);
}

#[test]
fn login_catch_up_gives_a_state_that_is_not_healthy_once() {
    let mut f = follow(vec![Ok(wake(7, 0, 0, None, false))]);
    f.link_mut().health = Some(PoolState::Degraded);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::State(PoolState::Degraded)));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    // A healthy pool gives no line.
    let mut f = follow(vec![Ok(wake(7, 0, 0, None, false))]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    assert_eq!(state_text(PoolState::Healthy), None);
    assert_eq!(state_text(PoolState::ReadOnly), Some("Storage read-only"));
}

#[test]
fn a_second_answer_while_still_degraded_gives_no_second_state() {
    let mut f = follow(vec![
        Ok(wake(7, 0, 0, None, false)),
        Ok(wake(7, 1, 0, Some(alert(1, DEGRADED)), false)),
        Ok(wake(7, 1, 1, None, false)),
    ]);
    f.link_mut().health = Some(PoolState::Degraded);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::State(PoolState::Degraded)));
    assert_eq!(f.next(END), Ok(Event::Alert(alert(1, DEGRADED))));
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    // Asked once, at the registration.
    assert_eq!(f.link().asked, 1);
}

#[test]
fn a_failed_catch_up_is_asked_again_at_the_next_answer() {
    let mut f = follow(vec![
        Ok(wake(7, 0, 0, None, false)),
        Ok(wake(7, 0, 1, None, false)),
        Ok(wake(7, 0, 2, None, false)),
        Ok(wake(7, 0, 3, None, false)),
    ]);
    f.link_mut().healths = vec![Err(PEER_CLOSED), Err(BUSY)].into();
    f.link_mut().health = Some(PoolState::ReadOnly);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Notices));
    // The third answer's own events, then the catch-up.
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::State(PoolState::ReadOnly)));
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    // Two failures, one answer, then never again.
    assert_eq!(f.link().asked, 3);
    // A catch-up answered Healthy is done too.
    let mut f = follow(vec![
        Ok(wake(7, 0, 0, None, false)),
        Ok(wake(7, 0, 1, None, false)),
        Ok(wake(7, 0, 2, None, false)),
    ]);
    f.link_mut().healths = vec![Err(UNAVAILABLE)].into();
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.link().asked, 2);
}

#[test]
fn a_notice_count_above_the_last_seen_asks_for_notices() {
    let mut f = follow(vec![
        Ok(wake(7, 0, 3, None, false)),
        Ok(wake(7, 0, 4, None, false)),
        // Level: nothing.
        Ok(wake(7, 0, 4, None, false)),
    ]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    assert_eq!(f.link().sent[2].notices, 4);
}

#[test]
fn an_overrun_ring_reports_lost_before_the_alert() {
    let mut f = follow(vec![
        Ok(wake(7, 2, 0, None, false)),
        Ok(wake(7, 30, 0, Some(alert(15, DAMAGE)), true)),
    ]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Lost));
    assert_eq!(f.next(END), Ok(Event::Alert(alert(15, DAMAGE))));
}

#[test]
fn a_peer_closed_reconnects_after_a_doubling_pause_and_a_restart_replays() {
    let mut f = follow(vec![
        Ok(wake(7, 4, 2, None, false)),
        Err(PEER_CLOSED),
        // The service is restarting: the reconnect fails twice.
        Ok(wake(9, 1, 0, Some(alert(1, DEGRADED)), false)),
    ]);
    f.link_mut().opens = vec![Ok(()), Err(UNAVAILABLE), Err(UNAVAILABLE)].into();
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Restarted));
    assert_eq!(f.next(END), Ok(Event::Alert(alert(1, DEGRADED))));
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    let l = f.link();
    assert_eq!(l.slept, [FIRST_PAUSE, 3 * FIRST_PAUSE, 7 * FIRST_PAUSE]);
    assert_eq!(l.opened, 4);
    // The wait after the reconnect names the old instance, so the new one
    // answers from its oldest kept alert, not a registration.
    assert_eq!(
        l.sent[2],
        Wait {
            instance: 7,
            after: 4,
            notices: 2,
            flags: 0
        }
    );
    assert_eq!(l.sent[3].instance, 9);
    assert_eq!(l.sent[3].after, 1);
}

#[test]
fn the_pause_resets_after_an_answer_and_stops_growing() {
    let mut answers = vec![Ok(wake(7, 0, 0, None, false))];
    answers.extend((0..10).map(|_| Err(BUSY)));
    answers.push(Ok(wake(7, 1, 0, Some(alert(1, DAMAGE)), false)));
    answers.push(Err(PEER_CLOSED));
    answers.push(Ok(wake(7, 2, 0, Some(alert(2, DAMAGE)), false)));
    let mut f = follow(answers);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Alert(alert(1, DAMAGE))));
    let pauses: Vec<u64> = {
        let s = &f.link().slept;
        let mut last = 0;
        s.iter()
            .map(|&t| {
                let d = t - last;
                last = t;
                d
            })
            .collect()
    };
    assert_eq!(pauses[0], FIRST_PAUSE);
    assert_eq!(pauses[1], 2 * FIRST_PAUSE);
    assert_eq!(*pauses.last().unwrap(), LAST_PAUSE);
    assert!(pauses.iter().all(|&p| p <= LAST_PAUSE));
    let before = f.link().slept.len();
    assert_eq!(f.next(END), Ok(Event::Alert(alert(2, DAMAGE))));
    let t = f.link().slept[before] - f.link().slept[before - 1];
    assert_eq!(t, FIRST_PAUSE);
}

#[test]
fn a_timeout_closes_the_parked_wait_and_keeps_the_instance() {
    let mut f = follow(vec![Ok(wake(7, 3, 1, None, false))]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    assert_eq!(f.link().closed, 1);
    assert!(f.link().slept.is_empty());
    f.link_mut()
        .answers
        .push_back(Ok(wake(7, 4, 1, Some(alert(4, DEGRADED)), false)));
    assert_eq!(f.next(2 * END), Ok(Event::Alert(alert(4, DEGRADED))));
    // Reopened at once, same instance: no restart, no new registration.
    assert_eq!(f.link().opened, 2);
    assert_eq!(f.link().sent[2].instance, 7);
    assert_eq!(f.link().sent[2].after, 3);
}

#[test]
fn a_refusal_is_returned_not_retried() {
    for s in [UNSUPPORTED, from_error(Error::AccessDenied)] {
        assert!(refused(s));
        let mut f = follow(vec![Err(s)]);
        assert_eq!(f.next(END), Err(s));
        assert!(f.link().slept.is_empty());
        assert_eq!(f.link().closed, 1);
    }
    assert!(!refused(PEER_CLOSED) && !refused(BUSY) && !refused(UNAVAILABLE));
}

#[test]
fn a_refused_open_is_retried_with_the_pause() {
    // Only the service's answer to the wait is a refusal; /home refusing
    // the open (a session not yet stamped, say) is retried.
    for s in [UNSUPPORTED, from_error(Error::AccessDenied)] {
        let mut f = follow(vec![Ok(wake(7, 0, 0, None, false))]);
        f.link_mut().opens = vec![Err(s), Err(s)].into();
        assert_eq!(f.next(END), Ok(Event::Notices));
        assert_eq!(f.link().slept, [FIRST_PAUSE, 3 * FIRST_PAUSE]);
        assert_eq!(f.link().opened, 3);
        // poll_nowait does not report it as a refusal either.
        let mut f = follow(vec![]);
        f.link_mut().opens = vec![Err(s)].into();
        let e = f.poll_nowait(END).unwrap_err();
        assert!(!refused(e), "{e:?}");
        f.link_mut().now = FIRST_PAUSE;
        f.link_mut()
            .answers
            .push_back(Ok(wake(7, 0, 0, None, false)));
        assert_eq!(f.poll_nowait(END), Ok(vec![Event::Notices]));
    }
}

#[test]
fn a_pause_past_the_deadline_times_out_without_trying() {
    let mut f = follow(vec![Ok(wake(7, 0, 0, None, false)), Err(PEER_CLOSED)]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    let until = FIRST_PAUSE / 2;
    assert_eq!(f.next(until), Ok(Event::Timeout));
    assert_eq!(f.link().slept, [until]);
    assert_eq!(f.link().opened, 1);
}

#[test]
fn a_service_that_went_back_is_taken_from_its_start() {
    let mut f = follow(vec![
        Ok(wake(7, 9, 0, None, false)),
        // Same instance, but its latest is below what was seen.
        Ok(wake(7, 2, 0, Some(alert(1, DEGRADED)), false)),
    ]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Alert(alert(1, DEGRADED))));
}

#[test]
fn an_alert_already_seen_is_not_repeated() {
    let mut f = follow(vec![
        Ok(wake(7, 4, 0, None, false)),
        Ok(wake(7, 4, 0, Some(alert(4, DEGRADED)), false)),
    ]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
}

#[test]
fn poll_nowait_drains_waiting_alerts_and_never_blocks() {
    let mut f = follow(vec![
        Ok(wake(7, 0, 0, None, false)),
        Ok(wake(7, 2, 1, Some(alert(1, DEGRADED)), false)),
        Ok(wake(7, 2, 1, Some(alert(2, 9)), false)),
        Ok(wake(7, 2, 1, None, false)),
    ]);
    assert_eq!(f.poll_nowait(END), Ok(vec![Event::Notices]));
    assert_eq!(
        f.poll_nowait(END),
        Ok(vec![
            Event::Alert(alert(1, DEGRADED)),
            Event::Notices,
            // A reserved class is passed on: its text is None.
            Event::Alert(alert(2, 9)),
        ])
    );
    let sent = &f.link().sent;
    assert_eq!(sent.len(), 4);
    assert!(sent[1..].iter().all(|w| w.flags == NOWAIT));
    assert_eq!(alert(2, 9).text(), None);
}

#[test]
fn poll_nowait_is_bounded_and_skips_a_reconnect_pause() {
    let answers = (1..=40)
        .map(|s| Ok(wake(7, 40, 0, Some(alert(s, DAMAGE)), false)))
        .collect::<Vec<_>>();
    let mut f = follow([vec![Ok(wake(7, 0, 0, None, false))], answers].concat());
    f.poll_nowait(END).unwrap();
    assert_eq!(f.poll_nowait(END).unwrap().len(), 16);
    let mut f = follow(vec![Ok(wake(7, 0, 0, None, false)), Err(PEER_CLOSED)]);
    f.poll_nowait(END).unwrap();
    assert_eq!(f.poll_nowait(END), Err(PEER_CLOSED));
    // Paused: no open, no wait, no sleep.
    assert_eq!(f.poll_nowait(END), Err(UNAVAILABLE));
    assert_eq!(f.link().opened, 1);
    assert!(f.link().slept.is_empty());
    f.link_mut().now = FIRST_PAUSE;
    f.link_mut()
        .answers
        .push_back(Ok(wake(7, 0, 0, None, false)));
    assert_eq!(f.poll_nowait(END), Ok(vec![]));
}

#[test]
fn a_changed_audience_reads_as_a_new_instance() {
    // Registered on everyone's feed; the next answer comes from the
    // administrators' feed (another instance), from its oldest kept alert.
    let mut f = follow(vec![
        Ok(wake(7, 5, 1, None, false)),
        Ok(wake(11, 3, 1, Some(alert(2, DAMAGE)), true)),
    ]);
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Restarted));
    assert_eq!(f.next(END), Ok(Event::Lost));
    assert_eq!(f.next(END), Ok(Event::Alert(alert(2, DAMAGE))));
    assert_eq!(f.next(END), Ok(Event::Notices));
    assert_eq!(f.next(END), Ok(Event::Timeout));
    let sent = &f.link().sent;
    assert_eq!((sent[1].instance, sent[1].after), (7, 5));
    // The cursor continues in the new feed, never sent back to the old.
    assert_eq!(
        (sent[2].instance, sent[2].after, sent[2].notices),
        (11, 2, 1)
    );
}
