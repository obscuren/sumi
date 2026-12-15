//! A lease never leaves appd. Only the returned raw window endpoint
//! goes into the child. Closing the lease revokes the whole family.
use super::{own, raw};
use appd::Owner;
use std::os::sumi::handle::OwnedHandle;
use sumi_proto::{Header, OK, Stamp, kind, window::admission::*};
use sumi_rt::{Error, Handle, call, ns};

pub struct Lease {
    connection: OwnedHandle,
    server: Stamp,
    binding: Binding,
}
fn request(
    h: Handle,
    op: u32,
    b: Binding,
    until: u64,
) -> Result<(Binding, Stamp, Option<OwnedHandle>), Error> {
    let mut req = b.encode(Header::new(op));
    let mut reply = [0; 52];
    let mut handles = [Handle(0)];
    let info = call(h, &mut req, &[], &mut reply, &mut handles, until)?;
    let endpoint = (info.handles == 1).then(|| own(handles[0]));
    let msg = &reply[..info.bytes as usize];
    let header = Header::decode(msg).map_err(|_| Error::Invalid)?;
    if header.ordinal != op
        || header.status != OK
        || header.flags != 0
        || endpoint.is_some() != (op == TAKE)
        || info.stamp.pid == 0
    {
        return Err(Error::AccessDenied);
    }
    Ok((
        Binding::decode(msg).map_err(|_| Error::Invalid)?,
        info.stamp,
        endpoint,
    ))
}
impl Lease {
    pub fn reserve(view: Handle, until: u64) -> Result<(Self, OwnedHandle), Error> {
        let (conn, node) = ns::open_wait(view, PATH, 0, until).map_err(|_| Error::AccessDenied)?;
        let connection = own(conn);
        if node != kind::SERVICE {
            return Err(Error::Invalid);
        }
        let (binding, server, endpoint) = request(conn, TAKE, Binding::default(), until)?;
        if binding.launch == 0 || binding.generation == 0 || binding.pid != 0 || binding.app != 0 {
            return Err(Error::Invalid);
        }
        Ok((
            Self {
                connection,
                server,
                binding,
            },
            endpoint.ok_or(Error::Invalid)?,
        ))
    }
    pub fn scope(&self, rights: u16, until: u64) -> Result<(), Error> {
        let mut req = scope(self.binding, rights).map_err(|_| Error::Invalid)?;
        self.update(&mut req, SCOPE, until)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn identity(&self) -> (u64, u64) {
        (self.binding.generation, self.binding.launch)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn exchange(&self, q: Evidence, until: u64) -> Result<(), Error> {
        self.update(&mut q.encode(self.binding), EXCHANGE, until)
    }
    pub fn optional(&self, op: u32, q: sumi_proto::app::permissions::Request) -> Result<(), Error> {
        let mut req = proof(op, self.binding, q).map_err(|_| Error::Invalid)?;
        self.update(&mut req, op, sumi_rt::deadline_after(1_000_000_000))
    }
    fn update(&self, req: &mut [u8], op: u32, until: u64) -> Result<(), Error> {
        let mut bytes = [0; 16];
        let info = call(raw(&self.connection), req, &[], &mut bytes, &mut [], until)?;
        let h = Header::decode(&bytes[..info.bytes as usize]).map_err(|_| Error::Invalid)?;
        if info.stamp != self.server || h.ordinal != op || h.status != OK || h.flags != 0 {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
    pub fn bind(&mut self, owner: Owner, until: u64) -> Result<(), Error> {
        let b = Binding {
            app: owner.app,
            pid: owner.pid,
            uid: owner.uid,
            ..self.binding
        };
        let (reply, server, _) = request(raw(&self.connection), BIND, b, until)?;
        if server != self.server || reply != b {
            return Err(Error::AccessDenied);
        }
        self.binding = b;
        Ok(())
    }
    #[cfg(feature = "desktop-tests")]
    pub fn release(self, until: u64) -> Result<(), Error> {
        let (reply, server, _) = request(raw(&self.connection), EXIT, self.binding, until)?;
        if server != self.server || reply != self.binding {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
}
