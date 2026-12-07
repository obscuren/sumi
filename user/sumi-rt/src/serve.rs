//! Serving the directory protocol's `Open` (spec §10.2, §10.4, §11.2): [`on_open`] answers an
//! open, and [`Server`] is the loop helper every service uses.
//!
//! A [`Server`] watches its `outgoing` end (the mount connection the namespace service
//! forwards opens into) and every connection it accepted on one port, one packet at a time,
//! and hands its [`Handler`] the opens and the requests:
//! - **Opens** (on `outgoing`, or on an accepted connection): the path is checked
//!   ([`sumi_proto::path`], no leading `/`), a malformed open is answered `BAD_MESSAGE`, and
//!   the handler decides. `on_behalf_of` reaches the handler only for opens that arrived on
//!   `outgoing`, whose other end only the namespace service holds; anywhere else any client
//!   could have written it.
//! - **Caps** (spec §10.2): at most [`CONNECTIONS_PER_PID`] connections per client pid (the
//!   trusted `on_behalf_of` on `outgoing`, the stamp elsewhere); beyond that `NoMemory`.
//! - **Shedding** (spec §7.4): a connection whose reply write fails (`ShouldWait`: the
//!   client's queue is full; `NoMemory`: its job cannot pay; or its peer is gone) is closed
//!   and the handler told.
//!
//! The server uses the port keys from [`KEY_BASE`] up; a program may watch other things on
//! the same port with keys below it and pass the server only its own packets
//! ([`Server::owns`], [`Server::dispatch`]).

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_proto::dir::{self, OnOpen, Open};
use sumi_proto::header::Header;
use sumi_proto::{BAD_MESSAGE, OK, Status, from_error, path};

pub use sumi_ns::{CONNECTIONS_PER_PID, PerPid};

use crate::{
    Error, Handle, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE, Stamp, WAIT_FOREVER,
    channel_read, channel_write, handle_close, port_wait, wait_async,
};

/// The first port key a [`Server`] uses (bit 62); `outgoing` is watched under it, and its
/// connections under the keys above it.
pub const KEY_BASE: u64 = 1 << 62;

/// Writes `OnOpen { status, kind }` on the server end `end` (spec §10.4); if `status` is not
/// OK, or the write fails, closes `end`. `Err` if the write failed (`end` is then closed).
pub fn on_open(end: Handle, status: Status, kind: u32) -> Result<(), Error> {
    let mut buf = [0u8; 32];
    let written = OnOpen { status, kind }
        .encode(&mut buf)
        .map_err(|_| Error::Invalid)
        .and_then(|n| channel_write(end, &buf[..n], &[]));
    if written.is_err() || status != OK {
        let _ = handle_close(end);
    }
    written
}

/// An `Open` a [`Server`] received.
#[derive(Clone, Copy, Debug)]
pub struct OpenRequest<'a> {
    /// The connection it arrived on, or `None` for `outgoing`.
    pub from: Option<u64>,
    /// The key the new connection gets if the handler accepts it.
    pub conn: u64,
    /// The path, checked: relative, no `.`/`..`/empty components.
    pub path: &'a str,
    /// `dir::NODE` or 0.
    pub flags: u32,
    /// The client the namespace service forwarded it for; only for opens on `outgoing`.
    pub on_behalf_of: Option<&'a Stamp>,
}

/// A reply for a [`Server`] to write: a whole message and its handles.
pub struct Reply {
    pub bytes: Vec<u8>,
    pub handles: Vec<Handle>,
}

impl Reply {
    /// A bare status reply to the request with `header`.
    pub fn status(header: &Header, status: Status) -> Reply {
        let mut bytes = vec![0u8; sumi_proto::HEADER_LEN];
        // A header always fits its own length.
        let _ = header.reply(status).encode(&mut bytes);
        Reply {
            bytes,
            handles: Vec::new(),
        }
    }
}

/// What a service does with what its [`Server`] receives.
pub trait Handler {
    /// An open: `Ok(kind)` accepts it (the server writes `OnOpen { OK, kind }` and serves the
    /// connection as `open.conn`), `Err(status)` refuses it.
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status>;

    /// A message other than `Open` on the accepted connection `conn`; its `handles` are the
    /// handler's. The reply to write, if any.
    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply>;

    /// The connection `conn` is gone (its client closed it, or the server shed it).
    fn closed(&mut self, _conn: u64) {}
}

/// A connection the server accepted.
struct Conn {
    end: Handle,
    pid: u64,
}

/// The loop helper (see the module docs).
pub struct Server {
    port: Handle,
    /// `None` once the namespace service has closed it (the mount was replaced or unbound).
    outgoing: Option<Handle>,
    conns: BTreeMap<u64, Conn>,
    per_pid: PerPid,
    next: u64,
    buf: Vec<u8>,
}

fn close_all(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

impl Server {
    /// A server for `outgoing`, watched on `port` (which the program owns and may share).
    pub fn new(port: Handle, outgoing: Handle) -> Result<Server, Error> {
        wait_async(outgoing, SIG_READABLE | SIG_PEER_CLOSED, port, KEY_BASE)?;
        Ok(Server {
            port,
            outgoing: Some(outgoing),
            conns: BTreeMap::new(),
            per_pid: PerPid::new(CONNECTIONS_PER_PID),
            next: KEY_BASE + 1,
            buf: vec![0u8; MSG_MAX_BYTES],
        })
    }

    /// Whether the packet key `key` is the server's.
    pub fn owns(&self, key: u64) -> bool {
        key >= KEY_BASE
    }

    /// How many connections the server holds.
    pub fn connections(&self) -> usize {
        self.conns.len()
    }

    /// Serves forever: waits on the port and dispatches every packet (packets of other keys
    /// are dropped).
    pub fn run(mut self, handler: &mut impl Handler) -> ! {
        loop {
            if let Ok(packet) = port_wait(self.port, WAIT_FOREVER) {
                self.dispatch(&packet, handler);
            }
        }
    }

    /// Handles one packet of the server's ([`Server::owns`]): reads at most one message from
    /// the connection it names and watches the connection again, or drops the connection if
    /// it is gone.
    pub fn dispatch(&mut self, packet: &Packet, handler: &mut impl Handler) {
        let key = packet.key;
        let (end, from) = if key == KEY_BASE {
            match self.outgoing {
                Some(end) => (end, None),
                None => return,
            }
        } else {
            match self.conns.get(&key) {
                Some(c) => (c.end, Some(key)),
                None => return,
            }
        };
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(end, &mut self.buf, &mut handles, &mut info) {
            Ok(()) => {
                let len = (info.bytes as usize).min(self.buf.len());
                let handles = &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)];
                let msg = core::mem::take(&mut self.buf);
                self.message(from, &msg[..len], &info, handles, handler);
                self.buf = msg;
            }
            // Spurious: nothing queued, the peer still there.
            Err(Error::ShouldWait) => {}
            // Gone (`PeerClosed`), or unreadable.
            Err(_) => return self.drop_end(from, handler),
        }
        // The message may have shed the connection.
        let still = match from {
            None => self.outgoing.is_some(),
            Some(conn) => self.conns.contains_key(&conn),
        };
        if still && wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, key).is_err() {
            self.drop_end(from, handler);
        }
    }

    /// Closes `outgoing` (`None`) or the connection `from`, telling the handler.
    fn drop_end(&mut self, from: Option<u64>, handler: &mut impl Handler) {
        match from {
            None => {
                if let Some(end) = self.outgoing.take() {
                    let _ = handle_close(end);
                }
            }
            Some(conn) => {
                if let Some(c) = self.conns.remove(&conn) {
                    let _ = handle_close(c.end);
                    self.per_pid.remove(c.pid);
                    handler.closed(conn);
                }
            }
        }
    }

    fn message(
        &mut self,
        from: Option<u64>,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
        handler: &mut impl Handler,
    ) {
        let is_open = Header::decode(msg).is_ok_and(|h| h.ordinal == dir::OPEN);
        match (from, is_open) {
            (_, true) => self.open(from, msg, info, handles, handler),
            // Only opens come on `outgoing`.
            (None, false) => close_all(handles),
            (Some(conn), false) => {
                if let Some(reply) = handler.request(conn, msg, info, handles) {
                    self.reply(conn, reply, handler);
                }
            }
        }
    }

    fn open(
        &mut self,
        from: Option<u64>,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
        handler: &mut impl Handler,
    ) {
        let Some((&end, extra)) = handles.split_first() else {
            return;
        };
        close_all(extra);
        let open = match Open::decode(msg) {
            Ok(open) if extra.is_empty() => open,
            _ => {
                let _ = on_open(end, BAD_MESSAGE, 0);
                return;
            }
        };
        if let Err(status) = path::check(open.path, false) {
            let _ = on_open(end, status, 0);
            return;
        }
        let on_behalf_of = if from.is_none() {
            open.on_behalf_of
        } else {
            None
        };
        let pid = on_behalf_of.as_ref().map_or(info.stamp.pid, |s| s.pid);
        if !self.per_pid.try_add(pid) {
            let _ = on_open(end, from_error(Error::NoMemory), 0);
            return;
        }
        let conn = self.next;
        let request = OpenRequest {
            from,
            conn,
            path: open.path,
            flags: open.flags,
            on_behalf_of: on_behalf_of.as_ref(),
        };
        let kind = match handler.open(&request) {
            Ok(kind) => kind,
            Err(status) => {
                self.per_pid.remove(pid);
                let _ = on_open(end, status, 0);
                return;
            }
        };
        self.next += 1;
        if on_open(end, OK, kind).is_err() {
            // `end` is closed.
            self.per_pid.remove(pid);
            handler.closed(conn);
            return;
        }
        self.conns.insert(conn, Conn { end, pid });
        if wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, conn).is_err() {
            self.drop_end(Some(conn), handler);
        }
    }

    /// Writes `reply` on `conn`; sheds the connection if that fails.
    fn reply(&mut self, conn: u64, reply: Reply, handler: &mut impl Handler) {
        let Some(c) = self.conns.get(&conn) else {
            close_all(&reply.handles);
            return;
        };
        if channel_write(c.end, &reply.bytes, &reply.handles).is_err() {
            close_all(&reply.handles);
            self.drop_end(Some(conn), handler);
        }
    }
}
