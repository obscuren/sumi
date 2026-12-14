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
pub struct Connection {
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
                broker,
                instance: p.instance,
                last: p.request - 1,
                registered: false,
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
        if self.pending != Some(request) {
            return Err(Error::Invalid);
        }
        self.send(Event::Complete(result), request)?;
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
