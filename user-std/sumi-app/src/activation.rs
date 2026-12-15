//! Main-thread endpoint handed to an application by appd. Startup
//! carries context only. Each subsequent delivery owns its payload.
use super::{Dispatcher, Launch, Phase};
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::{marker::PhantomData, rc::Rc};
use sumi_proto::{
    Stamp,
    app::{Event, Instance, Intent, Packet, Reply, SIZE},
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
}
fn read(h: Handle, until: u64) -> Result<(Stamp, Packet, Option<OwnedHandle>), Error> {
    wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until)?;
    let mut b = [0; SIZE];
    let mut a = [Handle(0)];
    let mut info = MsgInfo::default();
    channel_read(h, &mut b, &mut a, &mut info)?;
    // SAFETY: a successful read transfers exactly info.handles fresh handles.
    let transfer = (info.handles == 1).then(|| unsafe { OwnedHandle::from_raw_handle(a[0].0) });
    let p = Packet::decode(&b[..info.bytes as usize], info.handles as usize)
        .map_err(|_| Error::Invalid)?;
    Ok((info.stamp, p, transfer))
}
impl Connection {
    pub fn start(endpoint: OwnedHandle, window: u64, until: u64) -> Result<(Self, Launch), Error> {
        let (broker, p, _) = read(Handle(endpoint.as_raw_handle()), until)?;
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
    pub fn receive(&mut self, until: u64) -> Result<Delivery, Error> {
        if !self.registered || self.pending.is_some() {
            return Err(Error::Invalid);
        }
        let (stamp, p, transfer) = read(self.handle(), until)?;
        if stamp != self.broker || p.instance != self.instance || p.request <= self.last {
            return Err(Error::AccessDenied);
        }
        let Event::Deliver(intent) = p.event else {
            return Err(Error::Invalid);
        };
        self.pending = Some(p.request);
        self.last = p.request;
        Ok(Delivery {
            request: p.request,
            intent,
            transfer,
        })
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
