//! Each terminal owns two independent channels. One 32-bit port range
//! per instance keeps late notifications from being attributed to a
//! replacement. Offset zero is the clipboard, the rest belong to Fude.
use super::*;
use appd::admission::shell::{Event, Listener};
use sumi_exchange::{
    Peer,
    transfer::{Format, Gesture, Operation, Payload, Session, Slot, Ticket as Transfer},
    wire::{Message as Clip, channel},
};
use sumi_proto::window::admission::Purpose;

struct Client {
    peer: Peer,
    direct: Option<Listener>,
    exchange: OwnedHandle,
    port: Handle,
    base: u64,
}
impl Client {
    fn arm(&self) -> Result<(), Error> {
        wait_async(
            raw(&self.exchange),
            SIG_READABLE | SIG_PEER_CLOSED,
            self.port,
            self.base,
        )
    }
    fn send(&self, m: Clip) -> Result<(), Error> {
        channel::send(raw(&self.exchange), &m).map_err(|_| Error::PeerClosed)
    }
}
#[derive(Clone, Copy)]
struct Pending {
    src: Peer,
    dst: Peer,
    ticket: Transfer,
    until: u64,
    delivered: bool,
}
pub(in crate::driver) struct Clients {
    clients: BTreeMap<Instance, Client>,
    transfers: Session,
    primary: bool,
    selection: Option<(Peer, u64)>,
    pending: Option<Pending>,
}
impl Clients {
    pub(super) fn new(session: u64, user: u32) -> Result<Self, Error> {
        Ok(Self {
            clients: Default::default(),
            primary: false,
            selection: None,
            transfers: Session::new(session, user).map_err(|_| Error::Invalid)?,
            pending: None,
        })
    }
    pub(super) fn primary(&mut self, enabled: bool) {
        if enabled == self.primary {
            return;
        }
        self.primary = enabled;
        self.selection = None;
        if self
            .pending
            .is_some_and(|p| p.ticket.offer.slot == Slot::Primary)
        {
            self.cancel()
        }
        self.transfers.primary(enabled);
        for c in self.clients.values() {
            let _ = c.send(Clip::Primary(enabled));
        }
    }
    pub(super) fn attach(
        &mut self,
        broker: &Broker,
        child: &ChildJob,
        view: Handle,
        port: Handle,
        issuer: OwnedHandle,
        exchange: OwnedHandle,
    ) -> Result<(), Error> {
        let i = child.instance;
        if i.serial >= (1 << 30) - 1 {
            return Err(Error::Invalid);
        }
        let base = CLIENTS | (i.serial << 32);
        let grant = broker.terminal_grant(i).map_err(|_| Error::AccessDenied)?;
        let direct = Some(Listener::shared(view, issuer, grant, port, base)?);
        let peer = Peer {
            session: i.session,
            uid: child.owner.uid,
            app: child.owner.app,
            pid: child.owner.pid,
        };
        let c = Client {
            peer,
            direct,
            exchange,
            port,
            base,
        };
        c.arm()?;
        c.send(Clip::Start(i.session))?;
        if self.primary {
            c.send(Clip::Primary(true))?
        }
        self.clients.insert(i, c);
        Ok(())
    }
    fn send(&self, peer: Peer, msg: Clip) -> Result<(), Error> {
        self.clients
            .values()
            .find(|c| c.peer == peer)
            .ok_or(Error::PeerClosed)?
            .send(msg)
    }
    fn cancel(&mut self) {
        if let Some(p) = self.pending.take() {
            let _ = self.transfers.cancel(p.dst, p.ticket);
            let _ = self.send(p.dst, Clip::Cancelled);
        }
    }
    pub(in crate::driver) fn retire(&mut self, i: Instance) {
        if let Some(c) = self.clients.remove(&i) {
            if self
                .pending
                .is_some_and(|p| p.src == c.peer || p.dst == c.peer)
            {
                self.cancel()
            }
            if self.selection.is_some_and(|(owner, _)| owner == c.peer) {
                self.selection = None;
            }
            self.transfers.disconnect(c.peer);
        }
    }
    pub(in crate::driver) fn deadline(&self) -> u64 {
        self.pending.map_or(WAIT_FOREVER, |p| p.until)
    }
    pub(in crate::driver) fn expire(&mut self) {
        if self.deadline() <= clock_get() {
            self.cancel()
        }
        self.transfers.expire(clock_get());
    }
    pub(super) fn lock(&mut self, locked: bool, broker: &Broker) -> Result<(), Error> {
        if locked {
            self.cancel();
            self.transfers.suspend();
        }
        for (&i, c) in &mut self.clients {
            if let Some(l) = &mut c.direct {
                if locked {
                    l.suspend()
                } else {
                    l.resume(broker.terminal_grant(i).map_err(|_| Error::AccessDenied)?)
                }
            }
        }
        Ok(())
    }
    pub(super) fn dispatch(
        &mut self,
        key: u64,
        broker: &Broker,
        children: &BTreeMap<Instance, ChildJob>,
        protected: bool,
    ) -> Option<Instance> {
        let (&i, c) = self
            .clients
            .iter_mut()
            .find(|(_, c)| key >> 32 == c.base >> 32)?;
        if key != c.base {
            if let Some(l) = &mut c.direct
                && matches!(
                    l.dispatch(broker, key, deadline_after(STARTUP)),
                    Err(_) | Ok(Event::Closed)
                )
            {
                c.direct = None;
            }
            return None;
        }
        let child = children.get(&i)?;
        let result = channel::receive(raw(&c.exchange), None, deadline_after(100_000_000));
        let Ok((stamp, m)) = result else {
            return Some(i);
        };
        let Ok(peer) = appd::exchange::authenticate(i.session, child.owner, &stamp) else {
            return Some(i);
        };
        if c.arm().is_err() {
            return Some(i);
        }
        if protected {
            self.cancel();
            return self.send(peer, Clip::Denied).err().map(|_| i);
        }
        self.message(peer, child, m).err().map(|_| i)
    }
    fn message(&mut self, peer: Peer, child: &ChildJob, m: Clip) -> Result<(), Error> {
        use Clip::*;
        match m {
            Selected(v) => {
                let q = sumi_proto::window::admission::Evidence {
                    purpose: Purpose::Active,
                    epoch: 0,
                    serial: 0,
                };
                if !self.primary || child.exchange(q, deadline_after(500_000_000)).is_err() {
                    return Ok(());
                }
                if self
                    .pending
                    .is_some_and(|p| p.ticket.offer.slot == Slot::Primary)
                {
                    self.cancel()
                }
                if self
                    .transfers
                    .offer(peer, Slot::Primary, vec![Format::Text], false)
                    .is_ok()
                {
                    self.selection = Some((peer, v));
                }
                Ok(())
            }
            Input(q) => {
                if child.exchange(q, deadline_after(500_000_000)).is_err() {
                    return self.send(peer, Denied);
                }
                match q.purpose {
                    Purpose::Copy => {
                        if self
                            .pending
                            .is_some_and(|p| p.ticket.offer.slot == Slot::Clipboard)
                        {
                            self.cancel()
                        }
                        let Ok(o) =
                            self.transfers
                                .offer(peer, Slot::Clipboard, vec![Format::Text], false)
                        else {
                            return self.send(peer, Denied);
                        };
                        self.send(peer, Offered(o.serial))
                    }
                    Purpose::Paste | Purpose::Primary if self.pending.is_none() => {
                        let gesture = if q.purpose == Purpose::Primary {
                            Gesture::Middle
                        } else {
                            Gesture::Paste
                        };
                        let now = clock_get();
                        let Ok((o, _)) = self.transfers.gesture(peer, gesture, now) else {
                            return self.send(peer, Denied);
                        };
                        let Ok(t) =
                            self.transfers
                                .request(peer, o, Format::Text, Operation::Copy, now)
                        else {
                            return self.send(peer, Denied);
                        };
                        let Ok((src, _)) = self.transfers.fetch(t) else {
                            return self.send(peer, Denied);
                        };
                        self.pending = Some(Pending {
                            src,
                            dst: peer,
                            ticket: t,
                            until: now.saturating_add(2_000_000_000),
                            delivered: false,
                        });
                        let fetch = if o.slot == Slot::Primary {
                            let Some((_, version)) = self.selection.filter(|(p, _)| *p == src)
                            else {
                                self.cancel();
                                return Ok(());
                            };
                            FetchPrimary(t.serial, version)
                        } else {
                            Fetch(t.serial)
                        };
                        if self.send(src, fetch).is_err() {
                            self.cancel()
                        }
                        Ok(())
                    }
                    _ => self.send(peer, Denied),
                }
            }
            Data(id, s) => {
                let Some(p) = self
                    .pending
                    .filter(|p| p.src == peer && p.ticket.serial == id && !p.delivered)
                else {
                    return Ok(());
                };
                let Ok(d) = self.transfers.deliver(
                    peer,
                    p.ticket,
                    Payload::<()>::Bytes(s.into_bytes()),
                    clock_get(),
                ) else {
                    self.cancel();
                    return Ok(());
                };
                let Payload::Bytes(bytes) = d.payload else {
                    return Err(Error::Invalid);
                };
                if d.destination != p.dst {
                    return Err(Error::Invalid);
                }
                self.pending = Some(Pending {
                    delivered: true,
                    ..p
                });
                if self
                    .send(
                        p.dst,
                        Insert(id, String::from_utf8(bytes).map_err(|_| Error::Invalid)?),
                    )
                    .is_err()
                {
                    self.cancel()
                }
                Ok(())
            }
            Accepted(id) => {
                if let Some(p) = self
                    .pending
                    .filter(|p| p.ticket.serial == id && p.dst == peer && p.delivered)
                {
                    self.pending = None;
                    let _ = self.transfers.finish(peer, p.ticket, true, clock_get());
                }
                Ok(())
            }
            Denied | Cancelled => {
                if self.pending.is_some_and(|p| {
                    if p.delivered {
                        p.dst == peer
                    } else {
                        p.src == peer
                    }
                }) {
                    self.cancel()
                }
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }
}
