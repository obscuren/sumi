//! A prepare vote never destroys a window. The caller routes these
//! messages only over its authenticated activation endpoint.
use super::{Dispatcher, Event, Phase, Request, Token, Vote};
use alloc::collections::VecDeque;
use sumi_proto::app::termination::{Attempt, Message, Reason, Step};
#[derive(Default)]
pub(super) struct Ballot {
    last: u64,
    current: Option<Message>,
    votes: VecDeque<Message>,
}
impl Ballot {
    pub fn active(&self) -> bool {
        self.current.is_some()
    }
    pub fn vote(&mut self, v: Vote) -> bool {
        let Some(mut q) = self.current else {
            return false;
        };
        if !matches!(q.step, Step::Prepare(_) | Step::Pending) {
            return false;
        }
        let step = match v {
            Vote::Defer => Step::Pending,
            Vote::Allow => Step::Ready,
            Vote::Cancel => Step::Cancel,
        };
        if q.step != step {
            q.step = step;
            self.votes.push_back(q);
            self.current = Some(q)
        }
        true
    }
}
impl Token {
    /// A local quit has no session attempt.
    pub fn termination(&self) -> Option<(Reason, Attempt)> {
        if let Request::Prepare(reason, attempt) = self.kind {
            Some((reason, attempt))
        } else {
            None
        }
    }
}
impl<E> Dispatcher<E> {
    /// While prepared the app must keep document revisions frozen.
    pub fn prepared(&self) -> bool {
        self.ballot.current.is_some_and(|q| q.step == Step::Ready)
    }
    /// Send each reply once. Disconnect on a failed transfer.
    pub fn take_vote(&mut self) -> Option<Message> {
        self.ballot.votes.pop_front()
    }
    pub fn session_message(&mut self, m: Message) -> bool {
        if Some(m.instance) != self.target.instance
            || m.attempt.session != m.instance.session
            || m.attempt.number == 0
            || matches!(self.phase, Phase::Ended | Phase::Terminating)
        {
            return false;
        }
        if let Step::Prepare(reason) = m.step {
            if self.ballot.active() || m.attempt.number <= self.ballot.last {
                return false;
            }
            self.ballot.last = m.attempt.number;
            self.ballot.current = Some(m);
            if self.pending.is_some()
                || !matches!(self.phase, Phase::Ready | Phase::Empty)
                || self.seq == u64::MAX
            {
                self.ballot.vote(Vote::Cancel);
            } else {
                self.ask(Request::Prepare(reason, m.attempt));
            }
            return true;
        }
        if self.ballot.current.is_none_or(|q| q.attempt != m.attempt)
            || !matches!(m.step, Step::Abort | Step::Commit | Step::Force)
            || (m.step == Step::Commit && !self.prepared())
        {
            return false;
        }
        self.ballot.current = None;
        self.ballot.votes.clear();
        if self.pending.is_some_and(|t| t.termination().is_some()) {
            self.pending = None
        }
        self.queue
            .retain(|e| !matches!(e,Event::ShouldTerminate(t) if t.termination().is_some()));
        if m.step == Step::Abort {
            self.queue.push_back(Event::TerminationCancelled(m.attempt));
            self.queue.extend(self.held.drain(..).map(Event::Source));
        } else {
            self.pending = None;
            self.queue.retain(|e| {
                !matches!(
                    e,
                    Event::ShouldClose(_) | Event::ShouldTerminate(_) | Event::LastWindowClosed
                )
            });
            self.commit(Request::Quit);
        }
        true
    }
}
