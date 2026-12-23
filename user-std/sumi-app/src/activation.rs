//! Main-thread endpoint handed to an application by appd. Startup
//! carries context only. Each subsequent delivery owns its payload.
use super::{Dispatcher, Launch, Phase};
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::{marker::PhantomData, rc::Rc};
use sumi_proto::{
    Stamp,
    app::{DOCUMENT_MAX, Event, Instance, Intent, Packet, Reply, SIZE},
};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write, wait_one,
};
pub mod actions;
pub mod tray;
pub struct Connection {
    presence: Rc<std::cell::Cell<Option<u32>>>,
    exports: Option<Vec<actions::Method>>,
    action_result: Option<actions::Type>,
    endpoint: OwnedHandle,
    broker: Stamp,
    instance: Instance,
    last: u64,
    registered: bool,
    pending: Option<u64>,
    _main: PhantomData<Rc<()>>,
}
pub struct Delivery {
    pub request: u64,
    pub intent: Intent,
    pub transfer: Option<OwnedHandle>,
    /// For an opened document, its name and whether the app may write to it.
    /// The name is only for showing.
    pub document: Option<(String, bool)>,
}
use sumi_proto::app::termination::{Message, Step, TERMINATION};
enum Payload {
    Work(Packet, Option<(String, bool)>),
    Termination(Message),
}
/// Session messages never share the activation completion slot.
pub enum Incoming {
    Work(Delivery),
    Termination(Message),
}
fn read(h: Handle, until: u64) -> Result<(Stamp, Payload, Option<OwnedHandle>), Error> {
    wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until)?;
    let mut b = [0; DOCUMENT_MAX];
    let mut a = [Handle(0)];
    let mut info = MsgInfo::default();
    channel_read(h, &mut b, &mut a, &mut info)?;
    // SAFETY: a successful read transfers exactly info.handles fresh handles.
    let transfer = (info.handles == 1).then(|| unsafe { OwnedHandle::from_raw_handle(a[0].0) });
    let bytes = &b[..info.bytes as usize];
    let p = if sumi_proto::Header::decode(bytes)
        .map_err(|_| Error::Invalid)?
        .ordinal
        == TERMINATION
    {
        Payload::Termination(
            Message::decode(bytes, info.handles as usize).map_err(|_| Error::Invalid)?,
        )
    } else {
        let (packet, document) =
            Packet::receive(bytes, info.handles as usize).map_err(|_| Error::Invalid)?;
        Payload::Work(packet, document.map(|d| (d.name.to_owned(), d.writable)))
    };
    Ok((info.stamp, p, transfer))
}
impl Connection {
    pub fn start(endpoint: OwnedHandle, window: u64, until: u64) -> Result<(Self, Launch), Error> {
        let (broker, Payload::Work(p, _), _) = read(Handle(endpoint.as_raw_handle()), until)?
        else {
            return Err(Error::Invalid);
        };
        let Event::Context(reason) = p.event else {
            return Err(Error::Invalid);
        };
        if broker.pid == 0 || p.instance.serial != p.request {
            return Err(Error::Invalid);
        }
        Ok((
            Self {
                endpoint,
                presence: Default::default(),
                broker,
                instance: p.instance,
                last: p.request - 1,
                registered: false,
                exports: None,
                action_result: None,
                pending: None,
                _main: PhantomData,
            },
            Launch {
                generation: p.instance.session,
                instance: Some(p.instance),
                reason,
                window,
            },
        ))
    }
    pub fn handle(&self) -> Handle {
        Handle(self.endpoint.as_raw_handle())
    }
    fn send(&self, event: Event, request: u64) -> Result<(), Error> {
        let mut b = [0; SIZE];
        Packet {
            instance: self.instance,
            request,
            event,
        }
        .encode(&mut b)
        .map_err(|_| Error::Invalid)?;
        channel_write(self.handle(), &b, &[])
    }
    /// A launcher cannot receive Ready until both launch events have run.
    pub fn register<E>(&mut self, app: &Dispatcher<E>, handlers: u16) -> Result<(), Error> {
        if self.registered
            || app.phase != Phase::Ready
            || app.target.instance != Some(self.instance)
        {
            return Err(Error::Invalid);
        }
        self.send(Event::Ready(handlers), 0)?;
        self.registered = true;
        Ok(())
    }
    fn vote(&self, m: Message) -> Result<(), Error> {
        if self.instance != m.instance
            || !matches!(m.step, Step::Pending | Step::Ready | Step::Cancel)
        {
            return Err(Error::AccessDenied);
        }
        let mut b = [0; SIZE];
        let n = m.encode(&mut b).map_err(|_| Error::Invalid)?;
        channel_write(self.handle(), &b[..n], &[])
    }
    pub fn flush_votes<E>(&self, d: &mut Dispatcher<E>) -> Result<(), Error> {
        if d.target.instance != Some(self.instance) {
            return Err(Error::AccessDenied);
        }
        while let Some(q) = d.take_vote() {
            self.vote(q)?
        }
        Ok(())
    }
    /// Activation-only consumers cannot promise that all documents
    /// are saved. They veto prepare and still obey a forced end.
    pub fn receive(&mut self, until: u64) -> Result<Delivery, Error> {
        loop {
            match self.incoming(until)? {
                Incoming::Work(d) => return Ok(d),
                Incoming::Termination(q) => match q.step {
                    Step::Prepare(_) => self.vote(Message {
                        step: Step::Cancel,
                        ..q
                    })?,
                    Step::Abort => (),
                    Step::Commit | Step::Force => return Err(Error::PeerClosed),
                    _ => return Err(Error::Invalid),
                },
            }
        }
    }
    pub fn incoming(&mut self, until: u64) -> Result<Incoming, Error> {
        if !self.registered || self.pending.is_some() {
            return Err(Error::Invalid);
        }
        let (stamp, p, transfer) = read(self.handle(), until)?;
        if stamp != self.broker {
            return Err(Error::AccessDenied);
        }
        let (p, document) = match p {
            Payload::Work(p, document) => (p, document),
            Payload::Termination(m)
                if m.instance == self.instance
                    && matches!(
                        m.step,
                        Step::Prepare(_) | Step::Abort | Step::Commit | Step::Force
                    ) =>
            {
                return Ok(Incoming::Termination(m));
            }
            _ => return Err(Error::AccessDenied),
        };
        if p.instance != self.instance || p.request <= self.last {
            return Err(Error::AccessDenied);
        }
        let Event::Deliver(intent) = p.event else {
            return Err(Error::Invalid);
        };
        self.pending = Some(p.request);
        self.last = p.request;
        Ok(Incoming::Work(Delivery {
            request: p.request,
            intent,
            transfer,
            document,
        }))
    }
    /// Read the versioned placement of this outstanding restore exactly once.
    pub fn restore_state(
        &self,
        work: &mut Delivery,
        until: u64,
    ) -> Result<sumi_exchange::restore::State, Error> {
        use sumi_exchange::restore::{LEN, State};
        if work.intent != Intent::Restore || self.pending != Some(work.request) {
            return Err(Error::Invalid);
        }
        let reader = work.transfer.take().ok_or(Error::Invalid)?;
        let h = Handle(reader.as_raw_handle());
        wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until)?;
        let mut b = [0; LEN];
        let mut info = MsgInfo::default();
        channel_read(h, &mut b, &mut [], &mut info)?;
        if info.stamp != self.broker || info.handles != 0 {
            return Err(Error::AccessDenied);
        }
        State::decode(&b[..info.bytes as usize]).ok_or(Error::Invalid)
    }
    pub fn complete(&mut self, request: u64, result: Reply) -> Result<(), Error> {
        if self.pending != Some(request) || self.action_result.is_some() && result == Reply::Handled
        {
            return Err(Error::Invalid);
        }
        self.send(Event::Complete(result), request)?;
        self.action_result = None;
        self.pending = None;
        Ok(())
    }
    pub fn dispatch(
        &mut self,
        until: u64,
        handler: impl FnOnce(Delivery) -> Reply,
    ) -> Result<(), Error> {
        let work = self.receive(until)?;
        let id = work.request;
        let status = handler(work);
        self.complete(id, status)
    }
}

/// A nonblocking permission result. Include the handle in the app's wait
/// set. Dropping this object releases the reply endpoint.
pub struct Permission {
    local: OwnedHandle,
    broker: Stamp,
    serial: u64,
    instance: u64,
}
impl Permission {
    pub fn handle(&self) -> Handle {
        Handle(self.local.as_raw_handle())
    }
    pub fn finish(self) -> Result<sumi_proto::app::control::ResultCode, Error> {
        use sumi_proto::app::control::Answer;
        let mut b = [0; 64];
        let mut info = MsgInfo::default();
        channel_read(self.handle(), &mut b, &mut [], &mut info)?;
        let a = Answer::decode(&b[..info.bytes as usize]).map_err(|_| Error::Invalid)?;
        if info.stamp != self.broker || a.serial != self.serial || a.instance != self.instance {
            return Err(Error::AccessDenied);
        }
        Ok(a.result)
    }
}
impl Connection {
    /// Request manifest-declared optional access from a current user gesture.
    /// This consumes the same gesture as window activation.
    pub fn request_access(
        &self,
        gesture: sumi_proto::window::Gesture,
        rights: u16,
    ) -> Result<Permission, Error> {
        use std::os::sumi::handle::IntoRawHandle;
        use sumi_proto::app::permissions::Request;
        if !self.registered {
            return Err(Error::Invalid);
        }
        let mut b = [0; Request::SIZE];
        let q = Request {
            epoch: gesture.epoch,
            serial: gesture.serial,
            rights,
        };
        let n = q.encode(&mut b).map_err(|_| Error::Invalid)?;
        let (a, z) = sumi_rt::channel_create()?;
        // SAFETY: channel_create transferred two fresh handles.
        let (local, remote) = unsafe {
            (
                OwnedHandle::from_raw_handle(a.0),
                OwnedHandle::from_raw_handle(z.0),
            )
        };
        channel_write(self.handle(), &b[..n], &[z])?;
        let _ = remote.into_raw_handle();
        Ok(Permission {
            local,
            broker: self.broker,
            serial: q.serial,
            instance: self.instance.serial,
        })
    }
}

/// Wait on this handle while continuing to dispatch lifecycle events.
/// Dropping the receiver does not retry or undo an accepted request.
pub struct LaunchResult {
    local: OwnedHandle,
    broker: Stamp,
    serial: u64,
}
impl LaunchResult {
    pub fn handle(&self) -> Handle {
        Handle(self.local.as_raw_handle())
    }
    pub fn finish(self) -> Result<sumi_proto::app::control::Answer, Error> {
        let mut bytes = [0; 64];
        let mut info = MsgInfo::default();
        channel_read(self.handle(), &mut bytes, &mut [], &mut info)?;
        let answer = sumi_proto::app::control::Answer::decode(&bytes[..info.bytes as usize])
            .map_err(|_| Error::Invalid)?;
        if info.stamp != self.broker || answer.serial != self.serial {
            return Err(Error::AccessDenied);
        }
        Ok(answer)
    }
}
impl Connection {
    /// Ask the session to open an ordinary application from a fresh user
    /// gesture. This does not grant access to the launcher's catalogue.
    pub fn open_application(
        &self,
        gesture: sumi_proto::window::Gesture,
        directory: &str,
    ) -> Result<LaunchResult, Error> {
        use std::os::sumi::handle::IntoRawHandle;
        if !self.registered {
            return Err(Error::Invalid);
        }
        let bytes = sumi_exchange::program::ApplicationOpen {
            epoch: gesture.epoch,
            serial: gesture.serial,
            directory: directory.to_owned(),
        }
        .encode()
        .map_err(|_| Error::Invalid)?;
        let (a, b) = sumi_rt::channel_create()?;
        // SAFETY: both fresh endpoints immediately enter sole ownership.
        let (local, remote) = unsafe {
            (
                OwnedHandle::from_raw_handle(a.0),
                OwnedHandle::from_raw_handle(b.0),
            )
        };
        channel_write(self.handle(), &bytes, &[b])?;
        let _ = remote.into_raw_handle();
        Ok(LaunchResult {
            local,
            broker: self.broker,
            serial: gesture.serial,
        })
    }
}

/// A second top-level surface has an independent lease. Return this
/// token after destroying the surface, even if its connection failed.
/// Dropping it also signals abandonment if the explicit release cannot be sent.
pub struct RootLease {
    _liveness: OwnedHandle,
    instance: Instance,
    release: [u8; 21],
}
impl Connection {
    /// Consume a fresh Open gesture from the primary window. The returned
    /// endpoint is for Window::connect and has no optional window scopes.
    pub fn reserve_root(
        &self,
        gesture: &sumi_proto::window::Gesture,
    ) -> Result<(OwnedHandle, RootLease), Error> {
        use std::os::sumi::handle::IntoRawHandle;
        use sumi_exchange::root::Request;
        if !self.registered {
            return Err(Error::Invalid);
        }
        let request = Request::CreateTracked {
            epoch: gesture.epoch,
            serial: gesture.serial,
        }
        .encode()
        .map_err(|_| Error::Invalid)?;
        let (a, b) = sumi_rt::channel_create()?;
        // SAFETY: fresh pair from channel_create, each owned exactly once.
        let (local, remote) = unsafe {
            (
                OwnedHandle::from_raw_handle(a.0),
                OwnedHandle::from_raw_handle(b.0),
            )
        };
        channel_write(self.handle(), &request, &[b])?;
        let _ = remote.into_raw_handle();
        wait_one(
            a,
            SIG_READABLE | SIG_PEER_CLOSED,
            sumi_rt::deadline_after(2_000_000_000),
        )?;
        let mut release = [0; 21];
        let mut info = MsgInfo::default();
        let mut handles = [Handle(0)];
        channel_read(a, &mut release, &mut handles, &mut info)?;
        if info.handles != 1 {
            return Err(Error::Invalid);
        }
        // SAFETY: the single transferred handle is now owned by this process.
        let end = unsafe { OwnedHandle::from_raw_handle(handles[0].0) };
        if info.stamp != self.broker
            || info.bytes != 21
            || !matches!(Request::decode(&release, 0), Ok(Request::Release { .. }))
        {
            return Err(Error::AccessDenied);
        }
        Ok((
            end,
            RootLease {
                _liveness: local,
                instance: self.instance,
                release,
            },
        ))
    }
    pub fn release_root(&self, lease: RootLease) -> Result<(), Error> {
        if self.instance != lease.instance {
            return Err(Error::AccessDenied);
        }
        channel_write(self.handle(), &lease.release, &[])
    }
}

/// Wait on handle() along with the main event loop. Closing this object
/// abandons the request and does not grant any filesystem authority.
pub struct Picker {
    local: OwnedHandle,
    broker: Stamp,
}
impl Picker {
    pub fn handle(&self) -> Handle {
        Handle(self.local.as_raw_handle())
    }
    /// The chosen file, then its name and whether the app may write to it, as
    /// in a [`Delivery`].
    pub fn finish(self) -> Result<(OwnedHandle, (String, bool)), Error> {
        let mut b = [0; sumi_exchange::picker::REPLY_MAX];
        let mut handles = [Handle(0)];
        let mut info = MsgInfo::default();
        channel_read(self.handle(), &mut b, &mut handles, &mut info)?;
        if info.handles != 1 {
            return Err(Error::Invalid);
        }
        // SAFETY: exactly one new transferred handle is now owned.
        let file = unsafe { OwnedHandle::from_raw_handle(handles[0].0) };
        if info.stamp != self.broker {
            return Err(Error::AccessDenied);
        }
        let d = sumi_exchange::picker::picked(&b[..info.bytes as usize], 1)
            .map_err(|_| Error::Invalid)?;
        Ok((file, (d.name.to_owned(), d.writable)))
    }
}
impl Connection {
    pub fn pick_document(&self, gesture: &sumi_proto::window::Gesture) -> Result<Picker, Error> {
        use std::os::sumi::handle::IntoRawHandle;
        if !self.registered {
            return Err(Error::Invalid);
        }
        let bytes = sumi_exchange::picker::encode(gesture.epoch, gesture.serial)
            .map_err(|_| Error::Invalid)?;
        let (a, b) = sumi_rt::channel_create()?;
        // SAFETY: new pair, owned once, transfer remote only on success.
        let (local, remote) = unsafe {
            (
                OwnedHandle::from_raw_handle(a.0),
                OwnedHandle::from_raw_handle(b.0),
            )
        };
        channel_write(self.handle(), &bytes, &[b])?;
        let _ = remote.into_raw_handle();
        Ok(Picker {
            local,
            broker: self.broker,
        })
    }
}

/// A missing acknowledgement can indicate a lost reply. Never resubmit
/// automatically, and keep the source document in that case.
pub struct Publication(Picker);
impl Publication {
    pub fn handle(&self) -> Handle {
        self.0.handle()
    }
    pub fn finish(self) -> Result<(), Error> {
        let mut b = [0; 4];
        let mut info = MsgInfo::default();
        channel_read(self.handle(), &mut b, &mut [], &mut info)?;
        if info.stamp != self.0.broker || info.bytes != 4 || b != sumi_exchange::picker::SAVE {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
}
impl Connection {
    pub fn publish_copy(
        &self,
        gesture: &sumi_proto::window::Gesture,
        name: &str,
        bytes: &[u8],
    ) -> Result<Publication, Error> {
        use std::os::sumi::handle::IntoRawHandle;
        if !self.registered {
            return Err(Error::Invalid);
        }
        let msg = sumi_exchange::picker::Save {
            epoch: gesture.epoch,
            serial: gesture.serial,
            name,
            size: bytes.len(),
        }
        .encode()
        .map_err(|_| Error::Invalid)?;
        let h = sumi_rt::vmo_create(bytes.len().max(1) as u64)?;
        // SAFETY: fresh object, ownership passes only on a successful write.
        let data = unsafe { OwnedHandle::from_raw_handle(h.0) };
        if !bytes.is_empty() {
            sumi_rt::vmo_write(h, 0, bytes)?;
        }
        let (a, b) = sumi_rt::channel_create()?;
        // SAFETY: fresh pair from channel_create.
        let (local, remote) = unsafe {
            (
                OwnedHandle::from_raw_handle(a.0),
                OwnedHandle::from_raw_handle(b.0),
            )
        };
        channel_write(self.handle(), &msg, &[h, b])?;
        let _ = remote.into_raw_handle();
        let _ = data.into_raw_handle();
        Ok(Publication(Picker {
            local,
            broker: self.broker,
        }))
    }
}
