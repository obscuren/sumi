//! A lease never leaves appd. Only the returned raw window endpoint
//! goes into the child. Closing the lease revokes the whole family.
use crate::Owner;
use std::os::sumi::handle::{AsRawHandle, FromRawHandle};
pub mod shell;
fn own(h: Handle) -> OwnedHandle {
    // SAFETY: this module only adopts newly returned live handles.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
fn raw(h: &OwnedHandle) -> Handle {
    Handle(h.as_raw_handle())
}
use std::os::sumi::handle::OwnedHandle;
use sumi_proto::{
    ACCESS_DENIED, Header, OK, Stamp, Status, from_error, kind,
    window::{
        admission::*,
        listing::{self, Row},
        starting::{self, Shown},
    },
};
use sumi_rt::{Error, Handle, SIG_PEER_CLOSED, call, ns, wait_async, wait_one};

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
        || endpoint.is_some() != matches!(op, TAKE | TAKE_SHEET)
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
    /// Only the issuer selects the profile. The process identity comes
    /// from its job. A fresh channel per join keeps transfer errors local.
    pub fn component(
        view: Handle,
        startup: Handle,
        owner: Owner,
        profile: Component,
        until: u64,
    ) -> Result<Self, Error> {
        use std::os::sumi::handle::IntoRawHandle;
        use sumi_rt::{MsgInfo, SIG_READABLE, channel_read, channel_write};
        let receive = |h, bytes: &mut [u8], n| -> Result<_, Error> {
            wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until)?;
            let mut info = MsgInfo::default();
            let mut hs = [Handle(0); 4];
            channel_read(h, bytes, &mut hs, &mut info)?;
            let owned = hs
                .into_iter()
                .take(info.handles as usize)
                .map(own)
                .collect::<Vec<_>>();
            if info.bytes as usize != bytes.len() || owned.len() != n {
                return Err(Error::Invalid);
            }
            Ok((info.stamp, owned))
        };
        let mut request = [0; 16];
        let mut join = Header::new(JOIN);
        join.txid = 1;
        let (sender, handles) = receive(startup, &mut request, 4)?;
        if Owner::from(&sender) != owner || Header::decode(&request) != Ok(join) {
            return Err(Error::AccessDenied);
        }
        let (conn, node) = ns::open_wait(view, PATH, 0, until).map_err(|_| Error::AccessDenied)?;
        let connection = own(conn);
        if node != kind::SERVICE {
            return Err(Error::Invalid);
        }
        let b = Binding {
            pid: owner.pid,
            app: owner.app,
            uid: owner.uid,
            ..Default::default()
        };
        let mut header = Header::new(profile as u32);
        header.txid = 1;
        channel_write(
            conn,
            &b.encode(header),
            &handles.iter().map(raw).collect::<Vec<_>>(),
        )?;
        for h in handles {
            let _ = h.into_raw_handle();
        }
        let mut answer = [0; 52];
        let (server, mut reply) = receive(conn, &mut answer, 1)?;
        let binding = Binding::decode(&answer).map_err(|_| Error::Invalid)?;
        if server.pid == 0
            || Header::decode(&answer) != Ok(header)
            || binding.generation == 0
            || binding.launch == 0
            || (Binding {
                generation: 0,
                launch: 0,
                ..binding
            }) != b
        {
            return Err(Error::AccessDenied);
        }
        let endpoint = reply.pop().ok_or(Error::Invalid)?;
        channel_write(startup, &request, &[raw(&endpoint)])?;
        let _ = endpoint.into_raw_handle();
        Ok(Self {
            connection,
            server,
            binding,
        })
    }

    pub fn reserve(view: Handle, until: u64) -> Result<(Self, OwnedHandle), Error> {
        Self::take(view, TAKE, until)
    }
    /// The place of the sheet, of which there is one. Its program can still be an ordinary window.
    pub fn sheet(view: Handle, until: u64) -> Result<(Self, OwnedHandle), Error> {
        Self::take(view, TAKE_SHEET, until)
    }
    fn take(view: Handle, op: u32, until: u64) -> Result<(Self, OwnedHandle), Error> {
        let (conn, node) = ns::open_wait(view, PATH, 0, until).map_err(|_| Error::AccessDenied)?;
        let connection = own(conn);
        if node != kind::SERVICE {
            return Err(Error::Invalid);
        }
        let (binding, server, endpoint) = request(conn, op, Binding::default(), until)?;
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
    pub fn appearance(&self, text: &str, until: u64) -> Result<(), Error> {
        use sumi_proto::window::admission::APPEARANCE;
        if text.len() > 1024 {
            return Err(Error::Invalid);
        }
        let mut bytes = self.binding.encode(Header::new(APPEARANCE)).to_vec();
        bytes.extend_from_slice(text.as_bytes());
        self.update(&mut bytes, APPEARANCE, until)
    }
    pub fn reopen(&self, until: u64) -> Result<(), Error> {
        use sumi_proto::window::placement::REOPEN;
        self.update(&mut self.binding.encode(Header::new(REOPEN)), REOPEN, until)
    }
    pub fn placement(&self, until: u64) -> Result<crate::checkpoint::Placement, Error> {
        use sumi_proto::window::placement::{Placement, READ, SIZE};
        let mut req = self.binding.encode(Header::new(READ));
        let mut bytes = [0; 16 + SIZE];
        let info = call(
            raw(&self.connection),
            &mut req,
            &[],
            &mut bytes,
            &mut [],
            until,
        )?;
        let h = Header::decode(&bytes[..info.bytes as usize]).map_err(|_| Error::Invalid)?;
        if info.stamp != self.server
            || h.ordinal != READ
            || h.flags != 0
            || h.status != OK
            || info.handles != 0
            || info.bytes as usize != bytes.len()
        {
            return Err(Error::AccessDenied);
        }
        Placement::decode(&bytes[16..]).map_err(|_| Error::Invalid)
    }
    /// The windows of the lease's user but this lease's own, the front one
    /// first. The titles are text from the programs. `UNAVAILABLE` says not
    /// now: this lease's window is not the active one, or the desktop is not on
    /// the screen. Another status is a refusal for good, or the call itself
    /// failed (`TimedOut`, `ShouldWait`).
    pub fn windows(&self, until: u64) -> Result<Vec<Row>, Status> {
        let mut req = self.binding.encode(Header::new(listing::LIST));
        let mut bytes = [0; listing::SIZE];
        let info = call(
            raw(&self.connection),
            &mut req,
            &[],
            &mut bytes,
            &mut [],
            until,
        )
        .map_err(from_error)?;
        if info.stamp != self.server || info.handles != 0 {
            return Err(ACCESS_DENIED);
        }
        listing::decode(&bytes[..info.bytes as usize])
    }
    /// How long the desktop was on the screen since this lease was reserved.
    /// Another status is a refusal, or the call itself failed (`TimedOut`,
    /// `ShouldWait`).
    pub fn shown(&self, until: u64) -> Result<Shown, Status> {
        let mut req = self.binding.encode(Header::new(starting::SHOWN));
        let mut bytes = [0; starting::SIZE];
        let info = call(
            raw(&self.connection),
            &mut req,
            &[],
            &mut bytes,
            &mut [],
            until,
        )
        .map_err(from_error)?;
        if info.stamp != self.server || info.handles != 0 {
            return Err(ACCESS_DENIED);
        }
        starting::decode(&bytes[..info.bytes as usize])
    }
    /// Gives the place back for a program that did not answer in time, so that
    /// `windowd` can say why it goes.
    pub fn late(&self, until: u64) -> Result<(), Status> {
        request(raw(&self.connection), starting::LATE, self.binding, until).map_err(from_error)?;
        Ok(())
    }
    pub fn restore(&self, p: crate::checkpoint::Placement, until: u64) -> Result<(), Error> {
        use sumi_proto::window::placement::{RESTORE, SIZE};
        let mut bytes = [0; 52 + SIZE];
        bytes[..52].copy_from_slice(&self.binding.encode(Header::new(RESTORE)));
        bytes[52..].copy_from_slice(&p.encode().map_err(|_| Error::Invalid)?);
        self.update(&mut bytes, RESTORE, until)
    }
    pub fn scope(&self, rights: u16, until: u64) -> Result<(), Error> {
        let mut req = scope(self.binding, rights).map_err(|_| Error::Invalid)?;
        self.update(&mut req, SCOPE, until)
    }
    /// Says that the screen is locked, or not any more. Only for the place of the sheet, which stays
    /// closed while it is.
    pub fn locked(&self, on: bool, until: u64) -> Result<(), Error> {
        self.update(&mut locked(self.binding, on), LOCKED, until)
    }
    /// `windowd` closes the connection when it takes the place back.
    pub fn watch(&self, port: Handle, key: u64) -> Result<(), Error> {
        wait_async(raw(&self.connection), SIG_PEER_CLOSED, port, key)
    }
    pub fn lost(&self) -> bool {
        wait_one(raw(&self.connection), SIG_PEER_CLOSED, 0).is_ok()
    }
    pub fn identity(&self) -> (u64, u64) {
        (self.binding.generation, self.binding.launch)
    }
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
        self.bind_as(owner, until, BIND)
    }
    pub fn bind_direct(&mut self, owner: Owner, until: u64) -> Result<(), Error> {
        self.bind_as(owner, until, sumi_proto::window::direct::BIND_DIRECT)
    }
    fn bind_as(&mut self, owner: Owner, until: u64, op: u32) -> Result<(), Error> {
        let b = Binding {
            app: owner.app,
            pid: owner.pid,
            uid: owner.uid,
            ..self.binding
        };
        let (reply, server, _) = request(raw(&self.connection), op, b, until)?;
        if server != self.server || reply != b {
            return Err(Error::AccessDenied);
        }
        self.binding = b;
        Ok(())
    }
    pub fn release(self, until: u64) -> Result<(), Error> {
        let (reply, server, _) = request(raw(&self.connection), EXIT, self.binding, until)?;
        if server != self.server || reply != self.binding {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
}
