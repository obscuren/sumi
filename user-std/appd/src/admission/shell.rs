//! Bounded launch channel for one authorised shell. Ordinary commands need
//! no round trip. Their request ends are released on process or channel
//! death. Dropping this listener retires every outstanding admission.
use super::{Lease, own, raw};
use crate::{
    Owner, Session,
    direct::{Child, Grant},
};
use std::{
    collections::BTreeMap,
    os::sumi::handle::{IntoRawHandle, OwnedHandle},
};
use sumi_proto::window::direct::{Offer, open};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write,
    deadline_after, port_create, port_wait, wait_async, wait_one,
};
const LIMIT: usize = 32;
const SHELL: u64 = 1;
struct Job {
    process: OwnedHandle,
    pending: Option<(Child, OwnedHandle)>,
    live: Option<(Owner, Lease)>,
}
pub struct Listener {
    view: Handle,
    port: Handle,
    _owned: Option<OwnedHandle>,
    base: u64,
    issuer: OwnedHandle,
    grant: Grant,
    seq: u64,
    jobs: BTreeMap<u64, Job>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Pending,
    Attached(Owner),
    Exited(Owner),
    Refused,
    Closed,
}
fn arm(h: Handle, port: Handle, key: u64) -> Result<(), Error> {
    wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, key)
}
impl Listener {
    pub fn new(view: Handle, issuer: OwnedHandle, grant: Grant) -> Result<Self, Error> {
        let port = own(port_create()?);
        let mut listener = Self::shared(view, issuer, grant, raw(&port), 0)?;
        listener._owned = Some(port);
        Ok(listener)
    }
    /// The caller reserves a unique aligned 32-bit range for this listener.
    pub fn shared(
        view: Handle,
        issuer: OwnedHandle,
        grant: Grant,
        port: Handle,
        base: u64,
    ) -> Result<Self, Error> {
        if base & u32::MAX as u64 != 0 {
            return Err(Error::Invalid);
        }
        arm(raw(&issuer), port, base + SHELL)?;
        Ok(Self {
            view,
            issuer,
            grant,
            port,
            _owned: None,
            base,
            seq: 0,
            jobs: BTreeMap::new(),
        })
    }
    pub fn suspend(&mut self) {
        self.jobs.retain(|_, j| j.live.is_some());
    }
    pub fn resume(&mut self, grant: Grant) {
        self.grant = grant;
    }
    fn offer<T>(&mut self, broker: &Session<T>) -> Result<Event, Error> {
        let mut b = [0; 24];
        let mut ends = [Handle(0); 2];
        let mut info = MsgInfo::default();
        let h = raw(&self.issuer);
        match channel_read(h, &mut b, &mut ends, &mut info) {
            Err(Error::PeerClosed) => {
                self.jobs.clear();
                return Ok(Event::Closed);
            }
            r => r?,
        }
        let mut owned = ends
            .into_iter()
            .take(info.handles as usize)
            .map(own)
            .collect::<Vec<_>>();
        arm(h, self.port, self.base + SHELL)?;
        let offer =
            Offer::decode(&b[..info.bytes as usize], owned.len()).map_err(|_| Error::Invalid)?;
        let process = owned.pop().ok_or(Error::Invalid)?;
        let channel = owned.pop().ok_or(Error::Invalid)?;
        if self.jobs.len() >= LIMIT {
            return Ok(Event::Refused);
        }
        let Ok(child) = broker.offer_child(&mut self.grant, Owner::from(&info.stamp), offer.0)
        else {
            return Ok(Event::Refused);
        };
        self.seq = self
            .seq
            .checked_add(2)
            .filter(|v| *v < u32::MAX as u64)
            .ok_or(Error::Invalid)?;
        let key = self.base + self.seq;
        let p = self.port;
        wait_async(raw(&process), SIG_EXITED, p, key)?;
        arm(raw(&channel), p, key + 1)?;
        self.jobs.insert(
            key,
            Job {
                process,
                pending: Some((child, channel)),
                live: None,
            },
        );
        Ok(Event::Pending)
    }
    /// No work or grant is inferred from a packet key. Stale notifications
    /// from either end are harmless because keys are never reused.
    pub fn step<T>(&mut self, broker: &Session<T>, until: u64) -> Result<Event, Error> {
        if self._owned.is_none() {
            return Err(Error::Invalid);
        }
        let wake = port_wait(self.port, until)?.key;
        self.dispatch(broker, wake, until)
    }
    pub fn dispatch<T>(
        &mut self,
        broker: &Session<T>,
        wake: u64,
        until: u64,
    ) -> Result<Event, Error> {
        if wake == self.base + SHELL {
            return self.offer(broker);
        }
        let key = wake & !1;
        let Some(mut job) = self.jobs.remove(&key) else {
            return Ok(Event::Pending);
        };
        if key == wake {
            return Ok(job
                .live
                .map_or(Event::Pending, |(owner, _)| Event::Exited(owner)));
        }
        let Some((child, channel)) = job.pending.take() else {
            self.jobs.insert(key, job);
            return Ok(Event::Pending);
        };
        let h = raw(&channel);
        let mut b = [0; 16];
        let mut info = MsgInfo::default();
        match channel_read(h, &mut b, &mut [], &mut info) {
            Err(Error::PeerClosed) => return Ok(Event::Pending),
            Err(_) => return Ok(Event::Refused),
            Ok(()) => (),
        }
        let owner = Owner::from(&info.stamp);
        if info.bytes != 16
            || b != open()
            || broker.redeem_child(&self.grant, child, owner).is_err()
            || !matches!(
                wait_one(raw(&job.process), SIG_EXITED, 0),
                Err(Error::TimedOut)
            )
        {
            return Ok(Event::Refused);
        }
        let deadline = until.min(deadline_after(1_000_000_000));
        let Ok((mut lease, end)) = Lease::reserve(self.view, deadline) else {
            return Ok(Event::Refused);
        };
        if lease.bind_direct(owner, deadline).is_err()
            || channel_write(h, &b, &[raw(&end)]).is_err()
        {
            return Ok(Event::Refused);
        }
        let _ = end.into_raw_handle();
        job.live = Some((owner, lease));
        self.jobs.insert(key, job);
        Ok(Event::Attached(owner))
    }
}
