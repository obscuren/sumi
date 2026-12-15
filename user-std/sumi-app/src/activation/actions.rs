//! Explicit exports are installed before Ready. The receiver checks the
//! authenticated broker, exact instance, delivery ID and local signature.
use super::*;
use std::os::sumi::handle::IntoRawHandle;
use sumi_proto::app::action::{Body, MAX, Message};
pub use sumi_proto::app::action::{Call, Caller, Method, Type, Value};
pub struct Invocation {
    pub call: Call,
    pub caller: Caller,
    pub document: Option<OwnedHandle>,
    pub request: u64,
}
impl Connection {
    fn send_action(&self, serial: u64, body: Body, doc: Option<OwnedHandle>) -> Result<(), Error> {
        let m = Message {
            serial,
            target: self.instance,
            body,
        };
        if m.handles() != usize::from(doc.is_some()) {
            return Err(Error::Invalid);
        }
        let mut buf = vec![0; MAX];
        let n = m.encode(&mut buf).map_err(|_| Error::Invalid)?;
        if let Some(h) = doc {
            channel_write(self.handle(), &buf[..n], &[Handle(h.as_raw_handle())])?;
            let _ = h.into_raw_handle();
            Ok(())
        } else {
            channel_write(self.handle(), &buf[..n], &[])
        }
    }
    pub fn register_actions<E>(
        &mut self,
        app: &Dispatcher<E>,
        handlers: u16,
        mut methods: Vec<Method>,
    ) -> Result<(), Error> {
        if self.registered
            || self.exports.is_some()
            || app.phase != Phase::Ready
            || app.target.instance != Some(self.instance)
            || handlers & !Intent::ALL != 0
        {
            return Err(Error::Invalid);
        }
        methods.sort_by(|x, y| x.name.cmp(&y.name));
        self.send_action(0, Body::Register(methods.clone()), None)?;
        self.exports = Some(methods);
        self.register(app, handlers | Intent::Action.bit())
    }
    pub fn invocation(&mut self, work: Delivery, until: u64) -> Result<Invocation, Error> {
        if work.intent != Intent::Action
            || self.pending != Some(work.request)
            || self.action_result.is_some()
        {
            return Err(Error::Invalid);
        }
        let port = work.transfer.ok_or(Error::Invalid)?;
        let h = Handle(port.as_raw_handle());
        wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until)?;
        let mut buf = vec![0; MAX];
        let mut handles = [Handle(0)];
        let mut info = MsgInfo::default();
        channel_read(h, &mut buf, &mut handles, &mut info)?;
        // SAFETY: the successful channel read transfers one fresh document.
        let document =
            (info.handles == 1).then(|| unsafe { OwnedHandle::from_raw_handle(handles[0].0) });
        let m = Message::decode(&buf[..info.bytes as usize], info.handles as usize)
            .map_err(|_| Error::Invalid)?;
        if info.stamp != self.broker || m.serial != work.request || m.target != self.instance {
            return Err(Error::AccessDenied);
        }
        let Body::Invoke { caller, call } = m.body else {
            return Err(Error::Invalid);
        };
        let method = self
            .exports
            .as_ref()
            .and_then(|ms| ms.iter().find(|m| m.accepts(caller, &call)))
            .ok_or(Error::AccessDenied)?;
        self.action_result = Some(method.result);
        Ok(Invocation {
            caller,
            call,
            request: work.request,
            document,
        })
    }
    pub fn complete_action(
        &mut self,
        request: u64,
        result: Value,
        document: Option<OwnedHandle>,
    ) -> Result<(), Error> {
        if self.pending != Some(request) || self.action_result != Some(result.kind()) {
            return Err(Error::Invalid);
        }
        self.send_action(request, Body::Result(result), document)?;
        self.pending = None;
        self.action_result = None;
        Ok(())
    }
}
