//! The driver owns a single serial queue. Only its trusted issuer may
//! start a transaction, cancel it or explicitly authorise a forced exit.
use crate::{Outcome, Owner, Refusal, Session};
use std::collections::BTreeMap;
use sumi_proto::{
    Stamp,
    app::{
        Instance,
        termination::{Attempt, Message, Reason, Step},
    },
};
#[cfg(test)]
mod tests;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Abort,
    Commit,
    Force,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Waiting,
    Sent,
    Pending,
    Ready,
    /// It vetoed the shutdown of a locked session. Only a force ends it.
    Vetoed,
}
struct Transaction {
    attempt: Attempt,
    reason: Reason,
    members: BTreeMap<Instance, State>,
}
#[derive(Default)]
pub(super) struct Ending {
    last: u64,
    transaction: Option<Transaction>,
    committed: bool,
}
impl Ending {
    pub(super) fn remove(&mut self, instance: Instance) {
        if let Some(tx) = &mut self.transaction {
            tx.members.remove(&instance);
        }
    }
    pub(super) fn busy(&self) -> bool {
        self.committed || self.transaction.is_some()
    }
}
impl<T> Session<T> {
    /// A locked session votes on a shutdown, which only an administrator can start, but its
    /// absent user alone may log it out.
    pub fn prepare(&mut self, reason: Reason) -> Result<Attempt, Refusal> {
        if self.ending.committed || (self.locked && reason != Reason::Shutdown) {
            return Err(Refusal::Locked);
        }
        if self.ending.transaction.is_some() {
            return Err(Refusal::Busy);
        }
        let number = self.ending.last.checked_add(1).ok_or(Refusal::Busy)?;
        let attempt = Attempt {
            session: self.generation,
            number,
        };
        self.ending.last = number;
        self.ending.transaction = Some(Transaction {
            attempt,
            reason,
            members: self.live.keys().map(|&i| (i, State::Waiting)).collect(),
        });
        Ok(attempt)
    }
    pub fn preparing(&self) -> Option<Attempt> {
        self.ending.transaction.as_ref().map(|tx| tx.attempt)
    }
    pub fn pending_saves(&self) -> usize {
        self.ending.transaction.as_ref().map_or(0, |t| {
            t.members.values().filter(|s| **s == State::Pending).count()
        })
    }
    pub fn committed(&self) -> bool {
        self.ending.committed
    }
    /// Send once on the same connection as activation. If the write
    /// fails the owner must retire the instance before progressing.
    pub fn prepare_message(&mut self, instance: Instance) -> Option<Message> {
        let r = self.live.get(&instance)?;
        if r.sent.is_some() || r.handlers.is_none() {
            return None;
        }
        let tx = self.ending.transaction.as_mut()?;
        let state = tx.members.get_mut(&instance)?;
        if *state != State::Waiting {
            return None;
        }
        *state = State::Sent;
        Some(Message {
            instance,
            attempt: tx.attempt,
            step: Step::Prepare(tx.reason),
        })
    }
    pub fn blockers(&self, attempt: Attempt) -> Result<Vec<Instance>, Refusal> {
        let tx = self
            .ending
            .transaction
            .as_ref()
            .filter(|t| t.attempt == attempt)
            .ok_or(Refusal::Stale)?;
        Ok(tx
            .members
            .iter()
            .filter_map(|(&i, &s)| (s != State::Ready).then_some(i))
            .collect())
    }
    /// Pending may resolve once. Ready is irrevocable until abort. A
    /// client must freeze the prepared revision before sending Ready.
    pub fn vote(
        &mut self,
        connection: Instance,
        stamp: &Stamp,
        m: Message,
    ) -> Result<Option<Vec<Message>>, Refusal> {
        let r = self.live.get(&connection).ok_or(Refusal::Stale)?;
        if connection != m.instance || r.owner != Some(Owner::from(stamp)) {
            return Err(Refusal::Denied);
        }
        let tx = self
            .ending
            .transaction
            .as_mut()
            .filter(|t| t.attempt == m.attempt)
            .ok_or(Refusal::Stale)?;
        let state = tx.members.get_mut(&connection).ok_or(Refusal::Stale)?;
        if !matches!(state, State::Sent | State::Pending) {
            return Err(Refusal::Stale);
        }
        match m.step {
            // Nobody can answer the application behind the lock screen. Its veto holds the
            // shutdown up, as unsaved work does, and the administrator decides.
            Step::Cancel if self.locked => *state = State::Vetoed,
            Step::Cancel => return self.finish(m.attempt, Decision::Abort).map(Some),
            Step::Pending if *state == State::Sent => *state = State::Pending,
            Step::Pending => return Err(Refusal::Stale),
            Step::Ready => *state = State::Ready,
            _ => return Err(Refusal::Denied),
        }
        Ok(None)
    }
    pub fn finish(
        &mut self,
        attempt: Attempt,
        decision: Decision,
    ) -> Result<Vec<Message>, Refusal> {
        let waiting = self.blockers(attempt)?;
        if decision == Decision::Commit && !waiting.is_empty() {
            return Err(Refusal::Busy);
        }
        let tx = self.ending.transaction.take().ok_or(Refusal::Stale)?;
        let step = match decision {
            Decision::Abort => Step::Abort,
            Decision::Commit => Step::Commit,
            Decision::Force => Step::Force,
        };
        if decision != Decision::Abort {
            self.ending.committed = true;
            self.cancel_pending();
            for r in self.live.values_mut() {
                if let Some((id, _)) = r.sent.take() {
                    self.results.insert(id, Some(Outcome::Uncertain));
                }
            }
        }
        Ok(tx
            .members
            .into_iter()
            .filter_map(|(instance, status)| {
                (status != State::Waiting).then_some(Message {
                    instance,
                    attempt,
                    step,
                })
            })
            .collect())
    }
    pub(super) fn cancel_pending(&mut self) {
        for r in self.live.values_mut() {
            for w in r.pending.drain(..) {
                self.results.insert(w.id, Some(Outcome::Cancelled));
            }
        }
    }
}
