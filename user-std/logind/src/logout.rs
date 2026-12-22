//! Login owns the decision. A deadline can make the wait visible, never
//! authorise a commit. Match both the request and application attempt.
use sumi_exchange::ending::{Frame, Kind};
use sumi_proto::app::termination::Attempt;

#[derive(Default)]
pub struct Logout {
    serial: u64,
    attempt: Option<Attempt>,
    state: Phase,
    last: u64,
}
#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Preparing,
    Waiting,
    Withdrawn,
    Aborting,
    Committing,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    Await,
    Send(Frame),
    Resume,
    Finished,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Invalid;
impl Logout {
    fn request(&mut self, kind: Kind, phase: Phase) -> Result<Frame, Invalid> {
        self.serial = self.serial.checked_add(1).ok_or(Invalid)?;
        self.state = phase;
        Ok(Frame::request(self.serial, kind, self.attempt))
    }
    pub fn start(&mut self) -> Result<Frame, Invalid> {
        self.prepare(false)
    }
    pub fn prepare(&mut self, shutdown: bool) -> Result<Frame, Invalid> {
        if self.state != Phase::Idle {
            return Err(Invalid);
        }
        self.attempt = None;
        self.request(
            if shutdown {
                Kind::Shutdown
            } else {
                Kind::Logout
            },
            Phase::Preparing,
        )
    }
    pub fn waiting(&mut self) -> bool {
        if self.state != Phase::Preparing || self.attempt.is_none() {
            return false;
        }
        self.state = Phase::Waiting;
        true
    }
    /// The caller was told that a participant holds the end up, and has not decided.
    pub fn undecided(&self) -> bool {
        self.state == Phase::Waiting
    }
    /// The end was called off and the participants have still to confirm it.
    pub fn withdrawing(&self) -> bool {
        matches!(self.state, Phase::Withdrawn | Phase::Aborting)
    }
    pub fn decision(&mut self, force: bool) -> Result<Option<Frame>, Invalid> {
        match self.state {
            Phase::Waiting if force => self.request(Kind::Force, Phase::Committing).map(Some),
            Phase::Waiting => self.request(Kind::Abort, Phase::Aborting).map(Some),
            // The final vote or a cancellation may have won the race.
            Phase::Committing | Phase::Withdrawn | Phase::Aborting | Phase::Idle => Ok(None),
            _ => Err(Invalid),
        }
    }
    /// The caller lost interest while a participant was deciding. A late
    /// first report must be answered with Abort even if it is unanimous.
    pub fn expire(&mut self) -> Result<Option<Frame>, Invalid> {
        if self.state == Phase::Preparing && self.attempt.is_none() {
            self.state = Phase::Withdrawn;
            return Ok(None);
        }
        if matches!(self.state, Phase::Preparing | Phase::Waiting) {
            return self.request(Kind::Abort, Phase::Aborting).map(Some);
        }
        Ok(None)
    }
    pub fn committing(&self) -> bool {
        self.state == Phase::Committing
    }
    pub fn receive(&mut self, m: &Frame) -> Result<Update, Invalid> {
        if m.serial < self.serial {
            // A cancellation can beat a decision already in flight.
            // That decision will receive a refusal for its own serial.
            return Ok(Update::Await);
        }
        if m.serial != self.serial || self.state == Phase::Idle {
            return Err(Invalid);
        }
        if self.attempt.is_some() && self.attempt != m.attempt {
            return Err(Invalid);
        }
        if let Some(at) = m.attempt
            && self.attempt.is_none()
        {
            if at.number <= self.last {
                return Err(Invalid);
            }
            self.last = at.number;
            self.attempt = Some(at)
        }
        match m.kind {
            Kind::Progress if self.state == Phase::Withdrawn && self.attempt.is_some() => {
                self.request(Kind::Abort, Phase::Aborting).map(Update::Send)
            }
            Kind::Progress
                if matches!(self.state, Phase::Preparing | Phase::Waiting)
                    && self.attempt.is_some() =>
            {
                if m.blockers.is_empty() {
                    self.request(Kind::Commit, Phase::Committing)
                        .map(Update::Send)
                } else {
                    Ok(Update::Await)
                }
            }
            Kind::Finished if self.committing() => {
                self.state = Phase::Idle;
                Ok(Update::Finished)
            }
            Kind::Cancelled | Kind::Refused => {
                self.state = Phase::Idle;
                Ok(Update::Resume)
            }
            _ => Err(Invalid),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn progress() -> Frame {
        Frame::request(
            1,
            Kind::Progress,
            Some(Attempt {
                session: 33,
                number: 1,
            }),
        )
    }
    #[test]
    fn expired_power_request_never_commits_a_late_vote() {
        for late in [true, false] {
            let mut l = Logout::default();
            l.prepare(true).unwrap();
            let abort = if late {
                assert!(!l.withdrawing());
                assert_eq!(l.expire(), Ok(None));
                assert!(l.withdrawing());
                let Ok(Update::Send(f)) = l.receive(&progress()) else {
                    panic!()
                };
                f
            } else {
                let mut p = progress();
                p.pending = 1;
                p.blockers = vec![2];
                assert_eq!(l.receive(&p), Ok(Update::Await));
                assert!(l.waiting());
                l.expire().unwrap().unwrap()
            };
            assert_eq!(abort.kind, Kind::Abort);
            assert!(l.withdrawing());
            assert_eq!(
                l.receive(&Frame::request(
                    abort.serial,
                    Kind::Cancelled,
                    abort.attempt
                )),
                Ok(Update::Resume)
            );
            assert!(!l.withdrawing());
        }
    }
    #[test]
    fn shutdown_can_be_cancelled_before_commit() {
        let mut l = Logout::default();
        assert_eq!(l.prepare(true).unwrap().kind, Kind::Shutdown);
        let mut p = progress();
        p.pending = 1;
        p.blockers = vec![2];
        assert_eq!(l.receive(&p), Ok(Update::Await));
        assert!(l.waiting());
        let q = l.decision(false).unwrap().unwrap();
        assert_eq!(q.kind, Kind::Abort);
        assert_eq!(
            l.receive(&Frame::request(2, Kind::Cancelled, q.attempt)),
            Ok(Update::Resume)
        );
        assert_eq!(l.start().unwrap().kind, Kind::Logout);
    }
    #[test]
    fn only_a_current_empty_vote_set_can_commit() {
        let mut l = Logout::default();
        l.start().unwrap();
        let mut p = progress();
        p.blockers = vec![2];
        p.pending = 1;
        assert_eq!(l.receive(&p), Ok(Update::Await));
        assert!(l.decision(true).is_err());
        assert!(!l.undecided());
        assert!(l.waiting());
        assert!(l.undecided());
        assert!(!l.waiting());
        let mut stale = progress();
        stale.attempt.as_mut().unwrap().session += 1;
        assert!(l.receive(&stale).is_err());
        let Ok(Update::Send(f)) = l.receive(&progress()) else {
            panic!()
        };
        assert_eq!(f.kind, Kind::Commit);
        assert!(l.decision(true).unwrap().is_none());
        assert_eq!(l.receive(&progress()), Ok(Update::Await));
        assert_eq!(
            l.receive(&Frame::request(2, Kind::Finished, f.attempt)),
            Ok(Update::Finished)
        );
    }
    #[test]
    fn late_force_and_cancel_cannot_restart_a_completed_attempt() {
        for force in [true, false] {
            let mut l = Logout::default();
            l.start().unwrap();
            let mut p = progress();
            p.blockers = vec![1];
            l.receive(&p).unwrap();
            assert!(l.waiting());
            let d = l.decision(force).unwrap().unwrap();
            assert_eq!(d.kind, if force { Kind::Force } else { Kind::Abort });
            assert_eq!(
                l.receive(&Frame::request(1, Kind::Cancelled, d.attempt)),
                Ok(Update::Await)
            );
            assert_eq!(
                l.receive(&Frame::request(2, Kind::Refused, d.attempt)),
                Ok(Update::Resume)
            );
            assert_eq!(l.start().unwrap().serial, 3);
            p.serial = 3;
            assert!(l.receive(&p).is_err());
        }
    }
    #[test]
    fn cancellation_keeps_session_live_and_invalidates_the_decision() {
        let mut l = Logout::default();
        l.start().unwrap();
        let mut p = progress();
        p.kind = Kind::Cancelled;
        assert_eq!(l.receive(&p), Ok(Update::Resume));
        assert_eq!(l.decision(true), Ok(None));
        assert!(l.receive(&progress()).is_err());
    }
}
