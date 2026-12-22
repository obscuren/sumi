//! Serving the directory protocol's `Open` (spec §10.2, §10.4, §11.2): [`on_open`] answers an
//! open, and [`Server`] is the loop helper every service uses.
//!
//! A [`Server`] watches its `outgoing` end (the mount connection the namespace service
//! forwards opens into) and every connection it accepted on one port, one packet at a time,
//! and hands its [`Handler`] the opens and the requests:
//! - **Opens** (on `outgoing`, or on an accepted connection) are admitted by `sumi-ns`'s
//!   [`Admission`] (host-tested there): the path is checked ([`sumi_proto::path`], no leading
//!   `/`), a malformed open is answered `BAD_MESSAGE`, and the handler decides.
//!   `on_behalf_of` reaches the handler only for opens that arrived on `outgoing`, or on a node
//!   connection accepted from a `NODE` open on `outgoing` (the server keeps their keys,
//!   [`is_trusted_node`]; plan 7d Task 1) or adopted with [`Server::adopt_node`] (phase 10
//!   stage 3, Task 11): the other end of each only the namespace service holds ([`trusted`]).
//!   Anywhere else any client could have written it.
//! - **Caps** (spec §10.2, hardening §4.6): at most [`CONNECTIONS_PER_APP`] connections per
//!   client app, or the allowance given to [`Server::with_allowance`] (the app of the trusted
//!   `on_behalf_of`, of the stamp elsewhere; connections the program hands the server with
//!   [`Server::adopt`] count too); beyond that `NoMemory`. So the opens `nsd` forwards on a
//!   node connection (`/admin/devices`' control connections) count for each opener's app.
//! - **Shedding** (spec §7.4): a connection whose reply write fails (`ShouldWait`: the
//!   client's queue is full; `NoMemory`: its job cannot pay; or its peer is gone) is closed
//!   and the handler told.
//! - **Failures** are decided by `sumi-ns`'s [`serve_failure`] (host-tested there; carried
//!   item 6): only `PEER_CLOSED` closes `outgoing` or a connection on a read or watch. A read
//!   or watch that fails for the service's own trouble (`NoMemory`: its handle table is full,
//!   or it cannot pay for the watch) is logged ([`Server::set_log`]) and **stalls** that
//!   channel: its message stays queued and nothing watches it until the server has let go of
//!   something (closed a connection or handles it was sent), when stalled channels are watched
//!   again. So a stall never spins.
//! - **Holding** (KuraFS 6J-5b): a connection the handler holds ([`Handler::holds`], asked
//!   once it accepted the open) is not watched: what comes on it waits in its channel, as if
//!   the server were not serving yet, until [`Server::release`] watches every held connection
//!   (`kurafsd` holds its published nodes while its pool opens).
//!
//! The server uses the port keys from [`KEY_BASE`] up; a program may watch other things on
//! the same port with keys below it and pass the server only its own packets
//! ([`Server::owns`], [`Server::dispatch`]).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_proto::dir::{self, OnOpen};
use sumi_proto::header::Header;
use sumi_proto::{OK, Status, from_error};

pub use sumi_ns::admission::{Admission, is_trusted_node, serve_failure, trusted};
pub use sumi_ns::server::{Next, Op};
pub use sumi_ns::{CONNECTIONS_PER_APP, PerApp};

use crate::{
    Error, Handle, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE, Stamp, WAIT_FOREVER,
    channel_read, channel_write, debug_format, handle_close, port_wait, wait_async,
};

/// The first port key a [`Server`] uses (bit 62); `outgoing` is watched under it, and its
/// connections under the keys above it.
pub const KEY_BASE: u64 = 1 << 62;
/// The key [`Server::run_until_stop`] watches the program's lifecycle channel under.
pub const STOP_KEY: u64 = 1 << 61;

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
    /// `dir::NODE` (only on `outgoing`), or any of the other `dir::OPEN_FLAGS`. The write flags
    /// (`WRITE`, `CREATE`, `EXCLUSIVE`, `TRUNCATE`) reach the handler only if it honours them
    /// ([`Handler::open_flags`]): the [`Server`] refuses the rest with `ACCESS_DENIED`.
    pub flags: u32,
    /// The mode of a file that `dir::CREATE` makes (at most `sumi_proto::MODE_BITS`; a server
    /// keeps `dir::CREATE_MODE_BITS` of it); not read without `CREATE`.
    pub mode: u16,
    /// The client the namespace service forwarded it for; only for opens on `outgoing` or on a
    /// node connection accepted from `outgoing` ([`trusted`]).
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
    /// The open flags this handler honours: an open that asks for a write flag
    /// (`dir::WRITE_FLAGS`) outside them is refused with `ACCESS_DENIED` by the [`Server`],
    /// before [`Handler::open`] sees it (phase 7.6 Task 7). The default is `NODE | DIRECTORY`:
    /// a handler that writes nothing honours no write flag.
    fn open_flags(&self) -> u32 {
        dir::NODE | dir::DIRECTORY
    }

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

    /// Whether the connection `conn`, just accepted, is held (module docs): not watched until
    /// [`Server::release`]. The default holds nothing.
    fn holds(&self, _conn: u64) -> bool {
        false
    }
}

/// Zeroes `bytes` in a way the compiler may not drop as a dead store.
fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// A connection the server accepted (or adopted).
struct Conn {
    end: Handle,
    /// The app it counts for.
    app: u64,
}

/// The loop helper (see the module docs).
pub struct Server {
    port: Handle,
    /// `None` once the namespace service has closed it (the mount was replaced or unbound).
    outgoing: Option<Handle>,
    conns: BTreeMap<u64, Conn>,
    /// The keys of the node connections accepted from `NODE` opens on `outgoing`
    /// ([`is_trusted_node`]) or adopted with [`Server::adopt_node`], whose opens'
    /// `on_behalf_of` is trusted ([`trusted`]).
    node_conns: BTreeSet<u64>,
    admission: Admission,
    next: u64,
    buf: Vec<u8>,
    /// The keys of stalled channels (see the module docs).
    stalled: BTreeSet<u64>,
    /// The keys of held connections, not watched until [`Server::release`] (module docs).
    held: BTreeSet<u64>,
    /// Whether the server let go of something since stalled channels were last watched again.
    released: bool,
    /// Where stalls are logged (none: not logged).
    log: Option<Handle>,
}

fn close_all(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

impl Server {
    /// A server for `outgoing`, watched on `port` (which the program owns and may share),
    /// allowing [`CONNECTIONS_PER_APP`] connections per app.
    pub fn new(port: Handle, outgoing: Handle) -> Result<Server, Error> {
        Server::with_allowance(port, outgoing, CONNECTIONS_PER_APP)
    }

    /// [`Server::new`] allowing `per_app` connections per app instead (phase 10 stage 3, item
    /// 7: `kurafsd` allows 256, its cost per connection measured).
    pub fn with_allowance(port: Handle, outgoing: Handle, per_app: usize) -> Result<Server, Error> {
        wait_async(outgoing, SIG_READABLE | SIG_PEER_CLOSED, port, KEY_BASE)?;
        Ok(Server {
            port,
            outgoing: Some(outgoing),
            conns: BTreeMap::new(),
            node_conns: BTreeSet::new(),
            admission: Admission::with_cap(per_app),
            next: KEY_BASE + 1,
            buf: vec![0u8; MSG_MAX_BYTES],
            stalled: BTreeSet::new(),
            held: BTreeSet::new(),
            released: false,
            log: None,
        })
    }

    /// Logs the server's own trouble (a stalled channel) through `log`.
    pub fn set_log(&mut self, log: Handle) {
        self.log = Some(log);
    }

    /// Whether the packet key `key` is the server's.
    pub fn owns(&self, key: u64) -> bool {
        key >= KEY_BASE
    }

    /// Check the live kernel signal before starting work for a queued
    /// request. Port delivery can lag a disconnect while a handler waits
    /// for another service. An absent key or a failed check is not live.
    /// This is a point-in-time check and never pins the client.
    pub fn peer_open(&self, key: u64) -> bool {
        self.conns
            .get(&key)
            .is_some_and(|c| crate::wait_one(c.end, SIG_PEER_CLOSED, 0) == Err(Error::TimedOut))
    }

    /// How many connections the server holds.
    pub fn connections(&self) -> usize {
        self.conns.len()
    }

    /// Serves `end`, the server end of a connection the program made itself (no `Open` came
    /// for it), as an accepted connection counted for `app` like an admitted open; returns its
    /// key, which the handler sees in its requests. `NoMemory` if `app` is at its cap
    /// ([`CONNECTIONS_PER_APP`], or the server's allowance), or the error of watching it; on an
    /// error `end` is the caller's still, and nothing is counted.
    pub fn adopt(&mut self, end: Handle, app: u64) -> Result<u64, Error> {
        if !self.admission.adopt(app) {
            return Err(Error::NoMemory);
        }
        let conn = self.next;
        if let Err(e) = wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, conn) {
            self.admission.closed(app);
            return Err(e);
        }
        self.next += 1;
        self.conns.insert(conn, Conn { end, app });
        Ok(conn)
    }

    /// Register a private mount generated by the namespace owner. Only
    /// pass the other end to nsd, which stamps forwarded opens.
    pub fn add_node(&mut self, end: Handle) -> Result<u64, Error> {
        let key = self.adopt(end, 0)?;
        self.node_conns.insert(key);
        Ok(key)
    }

    /// The key the next connection the server serves gets: an admitted open's
    /// ([`OpenRequest::conn`]), or the one [`Server::adopt_node`] serves its end under, so that
    /// the handler can make its entry for it.
    pub fn next_key(&self) -> u64 {
        self.next
    }

    /// Serves `end`, the server end of a node connection that came in a request on the
    /// accepted connection `key` (phase 10 stage 3, Task 11: `kurafsd`'s storage), as a node
    /// connection accepted from a `NODE` open on `outgoing` is served: the opens on it reach
    /// the handler with their `on_behalf_of` ([`trusted`]), from the key [`Server::next_key`]
    /// gave just before this call. It counts for `key`'s app, as [`Server::adopt`] counts.
    ///
    /// Trusting those stamps is the caller's decision, and safe only when nothing but the
    /// namespace service can write on the end's client end: `kurafsd` adopts only the ends
    /// `init` sends on its storage node, which only `init`'s view keeps (`sumi-config`), and
    /// `init` gives each client end to the namespace service as a view's `add` (Derive),
    /// keeping nothing of it. `NODE` opens stay `outgoing`'s alone (ruling K1).
    ///
    /// On an error `end` is the caller's still and nothing is counted: `PeerClosed`'s status
    /// if `key` is no connection of the server's (its client is gone), `NoMemory`'s if its
    /// app is at its cap, or the error of watching `end`.
    pub fn adopt_node(&mut self, end: Handle, key: u64) -> Result<(), Status> {
        let app = self
            .conns
            .get(&key)
            .map(|c| c.app)
            .ok_or(from_error(Error::PeerClosed))?;
        let conn = self.adopt(end, app).map_err(from_error)?;
        self.node_conns.insert(conn);
        Ok(())
    }

    /// Closes the accepted connection `conn` and tells `handler` (nothing if there is none):
    /// for a program that hands its connections from one handler to another and finds one the
    /// new handler does not take (`kurafsd`'s early storage answers, KuraFS 6J-5b).
    pub fn close(&mut self, conn: u64, handler: &mut impl Handler) {
        self.drop_end(Some(conn), handler);
        self.retry(handler);
    }

    /// Watches every held connection (module docs), so that what waited in its channel is
    /// served from now on, by the handler then in use.
    pub fn release(&mut self, handler: &mut impl Handler) {
        for key in core::mem::take(&mut self.held) {
            self.watch(key, handler);
        }
    }

    /// Writes an event (a whole message, no handles) on the accepted connection `conn`
    /// (`PeerClosed` if there is none). Unlike a reply, a failure sheds nothing: the caller
    /// decides (an input driver drops events its reader cannot take, spec §13.3). A connection
    /// whose client is gone ends when its `PEER_CLOSED` is read, as always.
    pub fn send_event(&self, conn: u64, bytes: &[u8]) -> Result<(), Error> {
        let c = self.conns.get(&conn).ok_or(Error::PeerClosed)?;
        channel_write(c.end, bytes, &[])
    }

    /// Writes `reply`, which the handler made after its request was dispatched (a request it
    /// answers when it completes, such as a block read the device finished), on the accepted
    /// connection `conn`, as a reply from [`Handler::request`] is written: a failure sheds the
    /// connection and tells `handler`; a connection that is gone drops it (its handles are
    /// closed). Then watches stalled channels again if the server let go of something.
    pub fn send_reply(&mut self, conn: u64, reply: Reply, handler: &mut impl Handler) {
        self.reply(conn, reply, handler);
        self.retry(handler);
    }

    /// Serves until the port fails: waits on it and dispatches every packet (packets of
    /// other keys are dropped). A port that fails once (its handle is bad, or the process is
    /// out of memory) would fail every time, so this returns its error instead of spinning;
    /// the program logs it and exits.
    pub fn run(mut self, handler: &mut impl Handler) -> Error {
        loop {
            match port_wait(self.port, WAIT_FOREVER) {
                Ok(packet) => self.dispatch(&packet, handler),
                Err(e) => return e,
            }
        }
    }

    /// [`Server::run`] for a service that stops on a polite `STOP` (shutdown spec §6.5): it
    /// watches `lifecycle` (the program's end, if it has one) under [`STOP_KEY`] and returns
    /// `Ok(reason)` when a `STOP` comes; the program then does its row of the table and exits
    /// 0. A program with no `lifecycle` behaves as with [`Server::run`] (it only ever returns
    /// the port's error).
    pub fn run_until_stop(
        mut self,
        handler: &mut impl Handler,
        lifecycle: Option<Handle>,
    ) -> Result<u8, Error> {
        if let Some(own) = lifecycle {
            // A failed watch leaves the program to be killed at its deadline.
            let _ = crate::lifecycle::watch(own, self.port, STOP_KEY);
        }
        loop {
            let packet = port_wait(self.port, WAIT_FOREVER)?;
            match (packet.key, lifecycle) {
                (STOP_KEY, Some(own)) => match crate::lifecycle::read_stop(own) {
                    Some(reason) => return Ok(reason),
                    None => {
                        let _ = crate::lifecycle::watch(own, self.port, STOP_KEY);
                    }
                },
                _ => self.dispatch(&packet, handler),
            }
        }
    }

    /// Handles one packet of the server's ([`Server::owns`]): reads at most one message from
    /// the connection it names and watches the connection again, or drops the connection if
    /// it is gone, or stalls it (see the module docs). Then watches stalled channels again if
    /// the server let go of something.
    pub fn dispatch(&mut self, packet: &Packet, handler: &mut impl Handler) {
        self.dispatch_one(packet.key, handler);
        self.retry(handler);
    }

    /// The channel of `key`: its end and where it came from (`None`: `outgoing`).
    fn end(&self, key: u64) -> Option<(Handle, Option<u64>)> {
        if key == KEY_BASE {
            self.outgoing.map(|end| (end, None))
        } else {
            self.conns.get(&key).map(|c| (c.end, Some(key)))
        }
    }

    /// What a failed `op` with `error` on the channel `from` does (see [`serve_failure`]).
    fn failed(&mut self, from: Option<u64>, op: Op, error: Error, handler: &mut impl Handler) {
        match serve_failure(op, from.is_none(), error) {
            Next::Shed => self.drop_end(from, handler),
            Next::Carry => {}
            Next::Stall => {
                let key = from.unwrap_or(KEY_BASE);
                if let Some(log) = self.log {
                    let _ = debug_format(
                        log,
                        format_args!("connection {key:#x} stalls: {op:?} {error:?}"),
                    );
                }
                self.stalled.insert(key);
            }
        }
    }

    /// Watches the channel of `key` again; a failure goes by [`Server::failed`].
    fn watch(&mut self, key: u64, handler: &mut impl Handler) {
        if let Some((end, from)) = self.end(key)
            && let Err(e) = wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, key)
        {
            self.failed(from, Op::Watch, e, handler);
        }
    }

    /// Watches stalled channels again, if the server let go of something since they stalled
    /// (one that fails again stalls again, without letting go of anything).
    fn retry(&mut self, handler: &mut impl Handler) {
        if !self.released || self.stalled.is_empty() {
            return;
        }
        self.released = false;
        for key in core::mem::take(&mut self.stalled) {
            self.watch(key, handler);
        }
    }

    fn dispatch_one(&mut self, key: u64, handler: &mut impl Handler) {
        // A stalled channel is watched again by `retry` alone.
        if self.stalled.contains(&key) {
            return;
        }
        let Some((end, from)) = self.end(key) else {
            return;
        };
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(end, &mut self.buf, &mut handles, &mut info) {
            Ok(()) => {
                let len = (info.bytes as usize).min(self.buf.len());
                let handles = &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)];
                let msg = core::mem::take(&mut self.buf);
                self.message(from, &msg[..len], &info, handles, handler);
                // What was read may hold a password (`VERIFY`, a box's answer): no copy of it
                // stays in this buffer for the next message to leave behind (phase 7.6 Task 7;
                // `write_volatile` bytes, so the compiler cannot drop it as a dead store).
                self.buf = msg;
                wipe(&mut self.buf[..len]);
            }
            Err(e) => {
                self.failed(from, Op::Read, e, handler);
                // Gone, or stalled: not watched again now.
                if self.end(key).is_none() || self.stalled.contains(&key) {
                    return;
                }
            }
        }
        // The message may have shed the connection (then there is nothing to watch).
        self.watch(key, handler);
    }

    /// Close all server-owned channels when a short-lived service stops.
    /// The caller still owns the port.
    pub fn shutdown(mut self, handler: &mut impl Handler) {
        self.drop_end(None, handler);
        while let Some(&key) = self.conns.keys().next() {
            self.drop_end(Some(key), handler);
        }
    }

    /// Closes `outgoing` (`None`) or the connection `from`, telling the handler.
    fn drop_end(&mut self, from: Option<u64>, handler: &mut impl Handler) {
        self.released = true;
        self.stalled.remove(&from.unwrap_or(KEY_BASE));
        match from {
            None => {
                if let Some(end) = self.outgoing.take() {
                    let _ = handle_close(end);
                }
            }
            Some(conn) => {
                if let Some(c) = self.conns.remove(&conn) {
                    self.node_conns.remove(&conn);
                    self.held.remove(&conn);
                    let _ = handle_close(c.end);
                    self.admission.closed(c.app);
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
            (None, false) => {
                self.released |= !handles.is_empty();
                close_all(handles);
            }
            (Some(conn), false) => {
                // The handler keeps or closes them: either way, worth a retry of stalled ones.
                self.released |= !handles.is_empty();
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
        // Nothing to answer on without a server end.
        let Some((&end, extra)) = handles.split_first() else {
            return;
        };
        self.released |= !extra.is_empty();
        close_all(extra);
        let conn = self.next;
        // `NODE` only on `outgoing` itself (ruling K1); `on_behalf_of` also on node connections.
        let trust = trusted(from, &self.node_conns);
        let honoured = handler.open_flags();
        let admitted = self.admission.open(
            msg,
            handles.len(),
            from.is_none(),
            trust,
            &info.stamp,
            |open| {
                if let Some(status) = dir::open_refused(open.flags, honoured) {
                    return Err(status);
                }
                handler.open(&OpenRequest {
                    from,
                    conn,
                    path: open.path,
                    flags: open.flags,
                    mode: open.mode,
                    on_behalf_of: open.on_behalf_of.as_ref(),
                })
            },
        );
        let (open, kind) = match admitted {
            Ok(admitted) => admitted,
            Err(status) => {
                self.released = true;
                let _ = on_open(end, status, 0);
                return;
            }
        };
        self.next += 1;
        if on_open(end, OK, kind).is_err() {
            // `end` is closed.
            self.released = true;
            self.admission.closed(open.app);
            handler.closed(conn);
            return;
        }
        self.conns.insert(conn, Conn { end, app: open.app });
        if is_trusted_node(from, open.flags) {
            self.node_conns.insert(conn);
        }
        if handler.holds(conn) {
            self.held.insert(conn);
        } else {
            self.watch(conn, handler);
        }
    }

    /// Writes `reply` on `conn`; sheds the connection if that fails.
    fn reply(&mut self, conn: u64, reply: Reply, handler: &mut impl Handler) {
        let Some(c) = self.conns.get(&conn) else {
            close_all(&reply.handles);
            return;
        };
        if let Err(e) = channel_write(c.end, &reply.bytes, &reply.handles) {
            self.released |= !reply.handles.is_empty();
            close_all(&reply.handles);
            self.failed(Some(conn), Op::Write, e, handler);
        }
    }
}
