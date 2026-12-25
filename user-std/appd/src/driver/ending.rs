//! Login owns this separate endpoint. A caller allowed to launch a
//! program, including a shell, cannot vote on behalf of the login.
use super::*;
use appd::termination::Decision;
use sumi_exchange::ending::{Frame, Kind, MAX};
use sumi_proto::app::termination::{Message as Vote, Reason};
pub(super) const KEY: u64 = (1 << 63) - 1;
pub(super) struct Control {
    h: OwnedHandle,
    owner: Option<Stamp>,
    last: u64,
    request: u64,
    sent: Option<Frame>,
}
impl Control {
    pub(super) fn new(h: OwnedHandle) -> Self {
        Self {
            h,
            owner: None,
            last: 0,
            request: 0,
            sent: None,
        }
    }
    pub(super) fn arm(&self, port: Handle) -> Result<(), Error> {
        wait_async(raw(&self.h), SIG_READABLE | SIG_PEER_CLOSED, port, KEY)
    }
    fn send(&self, m: &Frame) -> Result<(), Error> {
        channel_write(raw(&self.h), &m.encode().map_err(|_| Error::Invalid)?, &[])
    }
    fn receive(&mut self, port: Handle) -> Result<Frame, Error> {
        let mut b = [0; MAX];
        let (s, n, h) = read(raw(&self.h), &mut b)?;
        if h.is_some() || self.owner.is_some_and(|owner| owner != s) {
            return Err(Error::AccessDenied);
        }
        self.owner = Some(s);
        let q = Frame::decode(&b[..n]).map_err(|_| Error::Invalid)?;
        if q.serial <= self.last {
            return Err(Error::Invalid);
        }
        self.last = q.serial;
        self.arm(port)?;
        Ok(q)
    }
}
impl Driver {
    pub(super) fn report_progress(&mut self) -> Result<(), Error> {
        let Some(at) = self.broker.preparing() else {
            return Ok(());
        };
        let c = self.ending.as_mut().ok_or(Error::Invalid)?;
        let mut m = Frame::request(c.request, Kind::Progress, Some(at));
        m.blockers = self
            .broker
            .blockers(at)
            .map_err(|_| Error::Invalid)?
            .into_iter()
            .map(|i| i.serial)
            .collect();
        m.pending = self.broker.pending_saves() as u8;
        if c.sent.as_ref() != Some(&m) {
            c.send(&m)?;
            c.sent = Some(m)
        }
        Ok(())
    }
    pub(super) fn broadcast(&mut self, frames: Vec<Vote>) {
        for q in frames {
            if let Some(child) = self.children.get(&q.instance)
                && child.end_message(q).is_err()
            {
                self.retire(q.instance)
            }
        }
    }
    pub(super) fn session_vote(
        &mut self,
        i: Instance,
        stamp: Stamp,
        q: Vote,
    ) -> Result<bool, Error> {
        match self.broker.vote(i, &stamp, q) {
            Ok(None) | Err(Refusal::Stale) => Ok(false),
            Err(_) => Ok(true),
            Ok(Some(frames)) => {
                self.broadcast(frames);
                let c = self.ending.as_ref().ok_or(Error::Invalid)?;
                c.send(&Frame::request(c.request, Kind::Cancelled, Some(q.attempt)))?;
                Ok(false)
            }
        }
    }
    pub(super) fn end_request(&mut self) -> Result<bool, Error> {
        let c = self.ending.as_mut().ok_or(Error::Invalid)?;
        let q = c.receive(raw(&self.port))?;
        if matches!(q.kind, Kind::Logout | Kind::Shutdown) {
            self.put_sheet_away();
        }
        let c = self.ending.as_mut().ok_or(Error::Invalid)?;
        let refused = Frame::request(q.serial, Kind::Refused, q.attempt);
        let decision = match q.kind {
            Kind::Logout | Kind::Shutdown => {
                let reason = if q.kind == Kind::Logout {
                    Reason::Logout
                } else {
                    Reason::Shutdown
                };
                if self.broker.prepare(reason).is_err() {
                    c.send(&refused)?
                } else {
                    c.request = q.serial;
                    c.sent = None;
                    if let Some(d) = &mut self.desktop {
                        d.clients.stop_reading()
                    }
                }
                return Ok(false);
            }
            Kind::Abort => Decision::Abort,
            Kind::Commit => Decision::Commit,
            Kind::Force => Decision::Force,
            _ => return Err(Error::Invalid),
        };
        let attempt = q.attempt.ok_or(Error::Invalid)?;
        let Ok(frames) = self.broker.finish(attempt, decision) else {
            c.send(&refused)?;
            return Ok(false);
        };
        let end = decision != Decision::Abort;
        if decision == Decision::Commit {
            self.save_terminals()
        }
        if end {
            self.cancel_optional();
            self.access.pending = None;
            self.launcher = None;
            for child in self.children.values_mut() {
                child.revoke()
            }
        }
        self.broadcast(frames);
        if end {
            // A single shared grace period, even for many blocked processes.
            // No new work can enter the session after the final vote.
            let until = deadline_after(500_000_000);
            for child in self.children.values() {
                child.wait_end(until)
            }
            self.children.clear();
        }
        self.ending
            .as_ref()
            .ok_or(Error::Invalid)?
            .send(&Frame::request(
                q.serial,
                if end { Kind::Finished } else { Kind::Cancelled },
                Some(attempt),
            ))?;
        Ok(end)
    }
}
