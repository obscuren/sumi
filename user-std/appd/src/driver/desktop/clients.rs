//! Only a terminal owns a second, private direct-launch channel. One 32-bit port range
//! per instance keeps late notifications from being attributed to a
//! replacement. Offset zero is the clipboard, the rest belong to Fude.
use super::*;
use appd::admission::shell::{Event, Listener};
use appd::exchange::{PRESS_NS, Pending};
use appd::reads::{self, FRONT_NS, Reads, Told};
use sumi_exchange::{
    Error as Unreadable, Peer,
    transfer::{Format, Gesture, Operation, Payload, Session, Slot},
    wire::{Message as Clip, ReadError, channel},
};
use sumi_proto::{
    Status,
    window::{
        admission::{Evidence, Purpose},
        listing::Row,
    },
};

mod drag;
struct Client {
    peer: Peer,
    terminal: bool,
    move_support: bool,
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
/// What a message is to be taken with.
pub(super) struct Desk<'a> {
    /// The screen is locked, or the session is about to end.
    pub protected: bool,
    /// The name of a running app, from its manifest.
    pub name: &'a dyn Fn(Instance) -> Option<String>,
    /// Nothing from `logind` waits that could be a lock.
    pub calm: &'a dyn Fn() -> bool,
}
fn peer(child: &ChildJob) -> Peer {
    Peer {
        session: child.instance.session,
        uid: child.owner.uid,
        app: child.owner.app,
        pid: child.owner.pid,
    }
}
/// What `reads` cannot know. All decisions are there, where the tests are.
struct Outside<'a> {
    clients: &'a BTreeMap<Instance, Client>,
    /// The app that sent the message.
    child: &'a ChildJob,
    children: &'a BTreeMap<Instance, ChildJob>,
    desk: &'a Desk<'a>,
}
impl reads::Outside for Outside<'_> {
    fn apps(&self) -> Vec<reads::App> {
        let app = |(i, child): (&Instance, &ChildJob)| reads::App {
            peer: peer(child),
            name: (self.desk.name)(*i),
            windows: child.surfaces().collect(),
        };
        self.children.iter().map(app).collect()
    }
    fn windows(&self) -> Result<Vec<Row>, Status> {
        self.child.windows(deadline_after(FRONT_NS))
    }
    fn active(&self, reader: Peer) -> bool {
        let active = Evidence {
            purpose: Purpose::Active,
            epoch: 0,
            serial: 0,
        };
        let its = self.clients.iter().find(|(_, c)| c.peer == reader);
        let child = its.and_then(|(i, _)| self.children.get(i));
        let until = deadline_after(FRONT_NS);
        child.is_some_and(|child| child.exchange(active, until).is_ok())
    }
    fn calm(&self) -> bool {
        (self.desk.calm)()
    }
    fn now(&self) -> u64 {
        clock_get()
    }
}
pub(in crate::driver) struct Clients {
    clients: BTreeMap<Instance, Client>,
    transfers: Session,
    drag: Option<drag::Drag>,
    primary: bool,
    selection: Option<(Peer, u64)>,
    pending: Option<Pending>,
    reads: Reads,
}
impl Clients {
    pub(super) fn terminals(&self) -> impl Iterator<Item = Instance> + '_ {
        self.clients
            .iter()
            .filter_map(|(&i, c)| c.terminal.then_some(i))
    }
    pub(super) fn new(session: u64, user: u32) -> Result<Self, Error> {
        Ok(Self {
            clients: Default::default(),
            primary: false,
            drag: None,
            selection: None,
            transfers: Session::new(session, user).map_err(|_| Error::Invalid)?,
            pending: None,
            reads: Reads::default(),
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
        self.attach_client(child, port, exchange, direct)
    }
    pub(in crate::driver) fn attach_application(
        &mut self,
        child: &ChildJob,
        port: Handle,
        exchange: OwnedHandle,
    ) -> Result<(), Error> {
        self.attach_client(child, port, exchange, None)
    }
    fn attach_client(
        &mut self,
        child: &ChildJob,
        port: Handle,
        exchange: OwnedHandle,
        direct: Option<Listener>,
    ) -> Result<(), Error> {
        let i = child.instance;
        if i.serial >= (1 << 30) - 1 || self.clients.contains_key(&i) {
            return Err(Error::Invalid);
        }
        let base = CLIENTS | (i.serial << 32);
        let c = Client {
            peer: peer(child),
            terminal: direct.is_some(),
            move_support: false,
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
    fn live(&self, pending: Pending) -> bool {
        pending.live(clock_get(), |peer| {
            self.clients.values().any(|c| {
                c.peer == peer
                    && matches!(
                        wait_one(raw(&c.exchange), SIG_PEER_CLOSED, 0),
                        Err(Error::TimedOut)
                    )
            })
        })
    }
    fn fail_pending(&mut self) {
        if self
            .pending
            .is_some_and(|p| p.ticket.offer.slot == Slot::Drag)
        {
            self.end_drag()
        } else {
            self.cancel()
        }
    }
    fn cancel(&mut self) {
        if let Some(p) = self.pending.take() {
            let _ = self.transfers.cancel(p.dst, p.ticket);
            // Preview(false) clears drop targets. A delivered paste already
            // has its reply queued, so a second reply could cancel a retry.
            if p.ticket.offer.slot != Slot::Drag && !p.delivered {
                let _ = self.send(p.dst, Clip::Cancelled);
            }
        }
    }
    pub(in crate::driver) fn retire(&mut self, i: Instance) {
        if let Some(c) = self.clients.remove(&i) {
            if self
                .drag
                .is_some_and(|d| d.src == c.peer || d.hover == Some(c.peer))
            {
                self.end_drag()
            }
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
            let told = self.reads.left(c.peer, ReadError::Gone);
            self.tell(told);
        }
    }
    pub(in crate::driver) fn deadline(&self) -> u64 {
        self.pending
            .map_or(WAIT_FOREVER, |p| p.until)
            .min(self.drag.map_or(WAIT_FOREVER, |d| d.until))
            .min(self.reads.deadline())
    }
    pub(in crate::driver) fn expire(&mut self) {
        if self.drag.is_some_and(|d| d.until <= clock_get()) {
            self.end_drag()
        }
        if self.pending.is_some_and(|p| p.until <= clock_get()) {
            self.cancel()
        }
        self.transfers.expire(clock_get());
        let told = self.reads.expire(clock_get());
        self.tell(told);
    }
    /// The screen is locked, or the session ends. What was read is forgotten.
    pub(in crate::driver) fn stop_reading(&mut self) {
        let told = self.reads.lock();
        self.tell(told);
    }
    pub(super) fn lock(&mut self, locked: bool, broker: &Broker) -> Result<(), Error> {
        if locked {
            self.end_drag();
            self.cancel();
            self.selection = None;
            self.transfers.suspend();
            self.stop_reading();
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
        desk: Desk<'_>,
    ) -> Option<Instance> {
        let protected = desk.protected;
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
            // Ordinary clients may opt out by closing the endpoint.
            if !c.terminal {
                let peer = c.peer;
                // Not closed, but nonsense. The app goes on without this channel.
                if result.is_err_and(|why| why != Unreadable::Unavailable) {
                    let told = self.reads.left(peer, ReadError::Bad);
                    self.tell(told);
                }
                self.retire(i);
                return None;
            }
            return Some(i);
        };
        let Ok(peer) = appd::exchange::authenticate(i.session, child.owner, &stamp) else {
            return Some(i);
        };
        if c.arm().is_err() {
            return Some(i);
        }
        // This only describes the decoder on the authenticated endpoint.
        // Old clients (including Suzuri) must never get unknown message tags.
        if m == Clip::MoveSupport {
            c.move_support = true;
            return None;
        }
        // The same for a description of its windows and a search in them. It is said once, at the start, so this comes before
        // the branch below: an app that starts while the screen is locked can be read later too.
        if m == Clip::Describes {
            self.reads.describes(peer);
            return None;
        }
        if m == Clip::Finds {
            self.reads.finds(peer);
            return None;
        }
        let terminal = c.terminal;
        if protected {
            self.stop_reading();
        }
        // No answer waits for an app, and a program that takes no more messages is not ended here.
        if reads::concerns(&m) {
            let out = Outside {
                clients: &self.clients,
                child,
                children,
                desk: &desk,
            };
            let reads = &mut self.reads;
            let told = reads.message(peer, child.system(), protected, &m, &out);
            self.tell(told);
            return None;
        }
        if protected {
            self.end_drag();
            self.cancel();
            let reply = match m {
                Clip::DragCopy(q) | Clip::DragMove(q) => Clip::DragCancelled(q.serial),
                Clip::Input(_) | Clip::RichInput(_) | Clip::MoveInput(_) => Clip::Denied,
                _ => return None,
            };
            return self.send(peer, reply).err().map(|_| i);
        }
        if !terminal && matches!(m, Clip::Selected(_)) {
            return self.send(peer, Clip::Denied).err().map(|_| i);
        }
        self.message(peer, child, children, m).err().map(|_| i)
    }
    fn tell(&mut self, told: Option<Told>) {
        let clients = &self.clients;
        self.reads.send(told, |to, m| {
            let its = clients.values().find(|c| c.peer == to);
            its.is_some_and(|c| c.send(m).is_ok())
        })
    }
    fn message(
        &mut self,
        peer: Peer,
        child: &ChildJob,
        jobs: &BTreeMap<Instance, ChildJob>,
        m: Clip,
    ) -> Result<(), Error> {
        use Clip::*;
        let rich = matches!(m, RichInput(_));
        let moving = matches!(m, MoveInput(_) | DragMove(_));
        let tagged = matches!(m, DragCopy(_) | DragMove(_));
        match m {
            Selected(v) => {
                let q = Evidence {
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
            DragMotion | DragRelease => {
                self.update_drag(peer, jobs, m == DragRelease);
                Ok(())
            }
            DragCancel => {
                if self.drag.is_some_and(|d| d.src == peer) {
                    self.clear_drag()
                }
                Ok(())
            }
            Input(q) | RichInput(q) | MoveInput(q) | DragCopy(q) | DragMove(q) => {
                if moving && q.purpose != Purpose::Drag {
                    return self.send(peer, Denied);
                }
                if rich && !matches!(q.purpose, Purpose::Copy | Purpose::Cut | Purpose::Paste) {
                    return self.send(peer, Denied);
                }
                if !matches!(
                    q.purpose,
                    Purpose::Copy
                        | Purpose::Cut
                        | Purpose::Paste
                        | Purpose::Primary
                        | Purpose::Drag
                ) {
                    return self.send(peer, Denied);
                }
                if child.exchange(q, deadline_after(PRESS_NS)).is_err() {
                    return self.send(
                        peer,
                        if tagged {
                            DragCancelled(q.serial)
                        } else {
                            Denied
                        },
                    );
                }
                match q.purpose {
                    Purpose::Drag => self.begin_drag(
                        peer,
                        child,
                        q.serial,
                        if moving {
                            Operation::Move
                        } else {
                            Operation::Copy
                        },
                        tagged,
                    ),
                    Purpose::Copy | Purpose::Cut => {
                        if self
                            .pending
                            .is_some_and(|p| p.ticket.offer.slot == Slot::Clipboard)
                        {
                            self.cancel()
                        }
                        let mut formats = vec![Format::Text];
                        if rich {
                            formats.push(Format::Rich);
                        }
                        let Ok(o) = self.transfers.offer(peer, Slot::Clipboard, formats, false)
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
                        let Ok(t) = self.transfers.paste(peer, gesture, rich, now) else {
                            return self.send(peer, Denied);
                        };
                        let Ok((src, format)) = self.transfers.fetch(t) else {
                            return self.send(peer, Denied);
                        };
                        self.pending = Some(Pending {
                            src,
                            dst: peer,
                            ticket: t,
                            until: now.saturating_add(PRESS_NS),
                            delivered: false,
                        });
                        let fetch = if t.offer.slot == Slot::Primary {
                            let Some((_, version)) = self.selection.filter(|(p, _)| *p == src)
                            else {
                                self.cancel();
                                return Ok(());
                            };
                            FetchPrimary(t.serial, version)
                        } else if *format == Format::Rich {
                            FetchRich(t.serial)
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
            data @ (Data(id, _) | RichData(id, _)) => {
                let Some(p) = self
                    .pending
                    .filter(|p| p.src == peer && p.ticket.serial == id && !p.delivered)
                else {
                    return Ok(());
                };
                let drop = p.ticket.offer.slot == Slot::Drag;
                if drop && self.target(jobs, Purpose::Deliver) != Some(p.dst) {
                    self.end_drag();
                    return Ok(());
                }
                // A slow provider can outlive the receiving window's
                // focus or lease. Recheck before any bytes leave appd.
                if !drop {
                    let active = Evidence {
                        purpose: Purpose::Active,
                        epoch: 0,
                        serial: 0,
                    };
                    let receiver = self
                        .clients
                        .iter()
                        .find(|(_, c)| c.peer == p.dst)
                        .and_then(|(i, _)| jobs.get(i));
                    if receiver.is_none_or(|job| job.exchange(active, p.until).is_err()) {
                        self.cancel();
                        return Ok(());
                    }
                }
                // Readability may race closure. Check both endpoints after
                // the potentially blocking lease query, before forwarding.
                if !self.live(p) {
                    self.fail_pending();
                    return Ok(());
                }
                let (format, bytes) = match data {
                    Data(_, text) => (Format::Text, text.into_bytes()),
                    RichData(_, bytes) => (Format::Rich, bytes),
                    _ => unreachable!(),
                };
                let rich = format == Format::Rich;
                let Ok(d) =
                    self.transfers
                        .deliver_bytes(peer, p.ticket, format, bytes, clock_get())
                else {
                    self.fail_pending();
                    return Ok(());
                };
                let Payload::Bytes(bytes) = d.payload else {
                    return Err(Error::Invalid);
                };
                if d.destination != p.dst {
                    return Err(Error::Invalid);
                }
                let insert = if rich {
                    InsertRich(id, bytes)
                } else {
                    let text = String::from_utf8(bytes).map_err(|_| Error::Invalid)?;
                    if drop {
                        self.drag.ok_or(Error::Invalid)?.drop_text(id, text)
                    } else {
                        Insert(id, text)
                    }
                };
                if self.send(p.dst, insert).is_err() {
                    self.fail_pending()
                } else {
                    self.pending = Some(Pending {
                        delivered: true,
                        ..p
                    });
                }
                Ok(())
            }
            Accepted(id) | Published(id) => {
                if let Some(p) = self
                    .pending
                    .filter(|p| p.ticket.serial == id && p.dst == peer)
                {
                    if p.ticket.offer.slot == Slot::Drag {
                        // A queued receipt can outlive its endpoint. Fail closed
                        // even if the close notification hasn't been dispatched.
                        self.pending = None;
                        if p.delivered
                            && self.live(p)
                            && let Some(d) = self.drag
                        {
                            if let Some(reply) =
                                d.finish(&mut self.transfers, peer, p.ticket, &m, clock_get())
                            {
                                let _ = self.send(d.src, reply);
                            }
                            self.clear_drag()
                        } else {
                            self.end_drag()
                        }
                    } else if p.delivered && matches!(m, Accepted(_)) {
                        self.pending = None;
                        let _ = self.transfers.finish(peer, p.ticket, true, clock_get());
                    }
                }
                Ok(())
            }
            Refused(id) => {
                if self.pending.is_some_and(|p| p.refused(peer, id)) {
                    self.fail_pending()
                }
                Ok(())
            }
            Denied | Cancelled => {
                // Older clients cannot correlate refusals. Only accept one
                // from the expected responder, never a tagged drag source.
                if self.pending.is_some_and(|p| {
                    p.refused(peer, p.ticket.serial)
                        && (p.delivered
                            || !self
                                .drag
                                .is_some_and(|d| d.offer == p.ticket.offer && d.tagged))
                }) {
                    self.fail_pending()
                }
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }
}
