//! The socket client (phase 11 networking spec §5.3, §5.7): what a program uses to reach `netd`
//! on `/svc/net`.
//!
//! - **The client creates and pays.** Every per-socket kernel object is created here and one end
//!   handed to `netd`: the control channel ([`Net`] sends its server end in `Socket`) and, for
//!   TCP, two one-way streams ([`TcpStream::connect`], [`TcpListener::accept`]). The kernel
//!   charges each to the job that created it, so a client that never reads fills only its own
//!   job.
//! - **TCP is a control channel and two one-way streams.** `Connect` hands `netd` the write end
//!   of the receive stream and the read end of the send stream; the client keeps the other two.
//!   A one-way stream's ends carry exactly one direction's rights from creation
//!   (`STREAM_WRITE_END_RIGHTS`, `STREAM_READ_END_RIGHTS`), which is what `netd` checks, so no
//!   end needs narrowing.
//! - **Events are kept apart from replies.** Every message read from a control channel with
//!   `txid` 0 is an event: an `Error` or `Connected` goes into the socket's [`ErrorState`], a
//!   datagram or echo reply into its inbox; a reply is matched by its `txid`, and a stale one is
//!   discarded (its handles closed).
//! - **A listen grant is shown in `Bind`.** `netd` serves it (spec §5.4) and recognises it by
//!   the kernel's `handle_info`; [`TcpListener::bind`] and [`UdpSocket::bind`] open the socket
//!   on the plain connection as always and send the grant's end in `Bind`, so the socket may
//!   bind the grant's protocol and port outside loopback. `netd` hands the end back in the
//!   reply, `OK` or a refusal, and the caller holds its grant again for the next socket
//!   ([`TcpListener::bind`] says when it does not).
//! - **A service's listen grants** come from its configuration (`net_listen`): `init` asks
//!   `netd` for them before the service is spawned and passes them as start handles named
//!   `net_listen`, `net_listen:1`, `net_listen:2`, ... in the order the configuration lists
//!   them (`sumi_supervise::net_listen::net_listen_name`); the service takes them by name like
//!   any other start handle.
//! - **A service ends when its grants die** (ruling R6). A listen grant is a channel `netd`
//!   serves, so it dies with `netd`. A listener keeps what its grant allowed only as long as
//!   `netd` lives: once `netd` is gone [`TcpListener::accept`] is [`NetError::Reset`], and a
//!   restarted `netd` knows neither the listener nor the grant. A service therefore adds each
//!   grant to its port with `SIG_PEER_CLOSED` and, when it fires ([`grant_gone`] tells it
//!   without waiting), exits with a nonzero code, so `init`'s restart policy (`on-crash` or
//!   `always`) starts it again with fresh grants.
//! - **Names**: [`resolve`] asks `dnsd` on `/svc/dns` (`sumi_proto::dns`) once per call; the
//!   lookup, the cache and the servers are `dnsd`'s.
//! - **End of input.** A reader that meets end of input (or a writer `PeerClosed`) drains the
//!   control channel without waiting and looks at the state: an `Error` is
//!   [`NetError::Reset`], [`Refused`](NetError::Refused), [`TimedOut`](NetError::TimedOut) or
//!   [`Unreachable`](NetError::Unreachable); a control channel that `netd` closed with no event
//!   (`netd` gone) is [`NetError::Reset`]; nothing, with the control channel still standing, is
//!   a clean end (`Ok(0)` for a reader, [`NetError::Closed`] for a writer). `netd` queues the
//!   event before it closes the stream ends, so it is always there by then. A channel that
//!   cannot be read for now (`NoMemory`) is that error, once, and says nothing of the
//!   connection. [`NetError::kind`] is what each error means to a program (`std::io`'s kinds).
//!
//! - **Changing the settings** goes through a [`ConfigureGrant`], a channel `netd` serves for
//!   one interface (`Configure`, `Save`, `Renew`, `GetStatus`), never over the `/svc/net`
//!   connection. A refusal of `Configure` or `Save` may come with a reason (`Failed`), which
//!   [`NetError::Declined`] carries; `call` drops a non-`OK` reply's body, so these calls read
//!   the reply themselves. [`Net::sockets`] and [`Net::grants`] list the asking app's own
//!   sockets and listen grants.
//!
//! **Threads.** Any number of threads may use a socket at once: every call takes `&self`, a
//! thread that waits holds up no other, and each gets its own reply (the `control` module
//! tells how). A [`Net`] and a [`ConfigureGrant`] are for **one thread at a time** (not
//! `Sync`), as `sumi-rt`'s `call` is: a second reader of their channel would take the first's
//! reply.
//!
//! `no_std` + `alloc` and free of `sumi-rt`: tools, `dnsd` and `std::net` share it. The
//! kernel calls go through [`Kernel`], implemented for the target by `Sys` (over `sumi-sys`).
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod control;
mod error;
mod lock;
mod socket;
#[cfg(test)]
mod tests;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;
use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

pub use sumi_abi::{Error, Handle};
use sumi_abi::{SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE};
use sumi_proto::dir::{OnOpen, Open};
use sumi_proto::dns::{self, Resolve, Resolved};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::net::{
    Configure, Failed, GetStatus, Grants, Kind as SocketKind, Renew, Save, Socket, Sockets,
};
pub use sumi_proto::net::{
    EchoReply, ErrKind, FileState, GrantList, Iface, Ipv4, Opt, Proto, Setting, SocketList,
    SocketRow, StatusReply,
};
use sumi_proto::{BAD_MESSAGE, BUSY, HEADER_LEN, NOT_FOUND, OK, Status, UNAVAILABLE, from_error};

pub use control::{INBOX_BYTES, INBOX_MAX};
pub use error::{During, Kind};
pub use socket::{Datagram, Echo, TcpListener, TcpStream, UdpSocket, backlog};

/// The path [`Net::open`] opens through the caller's view.
pub const PATH: &str = "/svc/net";

/// A message read from a channel: its bytes and the handles it carried (now the caller's).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub bytes: Vec<u8>,
    pub handles: Vec<Handle>,
}

/// The kernel calls the client makes. `Sys` implements them over `sumi-sys` on the target;
/// the host tests use a fake. Each returns the kernel's [`Error`] as the system call does.
pub trait Kernel: Clone {
    /// A new channel's two ends.
    fn channel_create(&self) -> Result<(Handle, Handle), Error>;
    /// A new one-way stream's ends: end 0 (the write end, `STREAM_WRITE_END_RIGHTS`), then
    /// end 1 (the read end, `STREAM_READ_END_RIGHTS`).
    fn stream_create_one_way(&self) -> Result<(Handle, Handle), Error>;
    /// Sends `bytes` and `handles` on the channel end `h`. On success the handles are no
    /// longer the caller's; on an error they all still are.
    fn channel_write(&self, h: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error>;
    /// The oldest message queued for `h`, whatever its size. Never blocks: `ShouldWait` if none
    /// is queued, `PeerClosed` once the peer is gone and everything it wrote has been read.
    fn channel_read(&self, h: Handle) -> Result<Message, Error>;
    /// Reads from a stream end (`ShouldWait` if empty, `PeerClosed` at end of input).
    fn stream_read(&self, h: Handle, buf: &mut [u8]) -> Result<usize, Error>;
    /// As [`stream_read`](Self::stream_read), but the bytes stay in the stream: the next read
    /// gets them again.
    fn stream_peek(&self, h: Handle, buf: &mut [u8]) -> Result<usize, Error>;
    /// Writes to a stream end; may write fewer bytes than given (`ShouldWait` if full,
    /// `PeerClosed` if the reader is gone).
    fn stream_write(&self, h: Handle, bytes: &[u8]) -> Result<usize, Error>;
    /// Waits until `h` asserts any of `signals` or the clock reaches `deadline_ns`
    /// (`TimedOut`). If another thread closes `h` meanwhile it is `BadHandle`.
    fn wait_one(&self, h: Handle, signals: u32, deadline_ns: u64) -> Result<u32, Error>;
    /// Sleeps while `word` holds `expected`, until a [`futex_wake`](Self::futex_wake) of it
    /// chooses this thread, or the clock reaches `deadline_ns` (`TimedOut`). `ValueChanged` at
    /// once if it holds another value. A wake made after the word changed finds every thread
    /// that slept on the old value.
    fn futex_wait(&self, word: &AtomicU32, expected: u32, deadline_ns: u64) -> Result<(), Error>;
    /// Wakes up to `count` threads of this process that sleep on `word`.
    fn futex_wake(&self, word: &AtomicU32, count: u64);
    /// Closes `h` (an error is ignored: the handle is gone either way).
    fn close(&self, h: Handle);
    /// The clock deadlines are given on (`clock_get`: nanoseconds since boot).
    fn clock_ns(&self) -> u64;
}

/// Why a network call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    /// The connection was reset, or `netd` went away (its control channel closed with no
    /// event).
    Reset,
    /// The peer refused the connection.
    Refused,
    /// The connection timed out (`netd`'s verdict, an `Error` event).
    TimedOut,
    /// No route to the address (`UNAVAILABLE`), or for [`resolve`] no name service or no
    /// server to ask.
    Unreachable,
    /// `ACCESS_DENIED`: e.g. a bind outside loopback without a grant.
    AccessDenied,
    /// `NO_MEMORY`: the app's sockets or buffers are used up, or the kernel's.
    NoMemory,
    /// `BUSY`: `netd`'s sockets in all are used up, or the port is taken.
    Busy,
    /// `INVALID` (or `BAD_MESSAGE`): the request was refused as malformed.
    Invalid,
    /// `NOT_FOUND`: e.g. a name with no address ([`resolve`]).
    NotFound,
    /// A writer met the far end gone with no `Error` (the stream was shut down), or the
    /// socket's write side was shut down here.
    Closed,
    /// The caller's deadline passed before the answer came.
    Deadline,
    /// `netd` refused a `Configure` or `Save` and said why (a `Failed` followed the refusing
    /// status). (Not [`Refused`](NetError::Refused), which is a peer refusing a
    /// connection.) A refusal with no reason is the ordinary status error.
    Declined(String),
    /// Any other status.
    Other(Status),
}

impl NetError {
    /// The error an `Error` event's kind means.
    pub const fn from_kind(kind: ErrKind) -> NetError {
        match kind {
            ErrKind::Reset => NetError::Reset,
            ErrKind::Refused => NetError::Refused,
            ErrKind::TimedOut => NetError::TimedOut,
            ErrKind::Unreachable => NetError::Unreachable,
        }
    }

    /// The error a reply's status (or a kernel error's code) means. `OK` is not an error:
    /// it reads as `Other(OK)`.
    pub const fn from_status(status: Status) -> NetError {
        const ACCESS_DENIED: Status = from_error(Error::AccessDenied);
        const NO_MEMORY: Status = from_error(Error::NoMemory);
        const KERNEL_BUSY: Status = from_error(Error::Busy);
        const INVALID: Status = from_error(Error::Invalid);
        const PEER_CLOSED: Status = from_error(Error::PeerClosed);
        const TIMED_OUT: Status = from_error(Error::TimedOut);
        match status {
            ACCESS_DENIED => NetError::AccessDenied,
            NO_MEMORY => NetError::NoMemory,
            BUSY | KERNEL_BUSY => NetError::Busy,
            INVALID | BAD_MESSAGE => NetError::Invalid,
            NOT_FOUND => NetError::NotFound,
            UNAVAILABLE => NetError::Unreachable,
            // The far end of the connection (`netd`) is gone.
            PEER_CLOSED => NetError::Reset,
            // A wait of the caller's ran out.
            TIMED_OUT => NetError::Deadline,
            other => NetError::Other(other),
        }
    }

    /// The error a kernel error means (as [`from_status`](Self::from_status) of its code).
    pub const fn from_error(e: Error) -> NetError {
        NetError::from_status(from_error(e))
    }
}

/// One socket's error state (spec §5.3): what the events on its control channel said, kept
/// apart from replies, and whether `netd` is gone. The socket has it in an `Arc`, which a caller
/// may keep (`state()`).
///
/// The thread that sorts an event writes it here, with the socket's lock held; so does one that
/// finds `netd` gone as it reads or sends. `accept` marks a new connection connected without the
/// lock, before anyone else has the socket. An error is taken without it too
/// ([`UdpSocket::take_error`]): the swap alone lets one thread have it.
#[derive(Debug, Default)]
pub struct ErrorState {
    /// 0, or the first `Error` event's kind (a UDP socket's: the first not told yet).
    error: AtomicU8,
    /// A `Connected` event arrived (or the socket came from `Accept`).
    connected: AtomicBool,
    /// The control channel's peer (`netd`) is gone.
    gone: AtomicBool,
}

impl ErrorState {
    /// The first `Error` event's kind, if one arrived. A UDP socket's is there only until a
    /// call has told it.
    pub fn error(&self) -> Option<ErrKind> {
        // Relaxed throughout: each flag stands alone. Who must see what another thread sorted
        // holds the socket's lock, which orders it.
        Self::kind(self.error.load(Ordering::Relaxed))
    }

    /// Takes the stored error, so that it is told once; the next event's is stored again.
    fn take_error(&self) -> Option<ErrKind> {
        Self::kind(self.error.swap(0, Ordering::Relaxed))
    }

    fn kind(stored: u8) -> Option<ErrKind> {
        match stored {
            1 => Some(ErrKind::Reset),
            2 => Some(ErrKind::Refused),
            3 => Some(ErrKind::TimedOut),
            4 => Some(ErrKind::Unreachable),
            _ => None,
        }
    }

    /// Whether a `Connected` event arrived (or the socket was accepted).
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// Whether `netd` closed the control channel.
    pub fn netd_gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }

    /// Records an `Error` event; the first one stays.
    fn set_error(&self, kind: ErrKind) {
        let _ = self
            .error
            .compare_exchange(0, kind as u8, Ordering::Relaxed, Ordering::Relaxed);
    }

    fn set_connected(&self) {
        self.connected.store(true, Ordering::Relaxed);
    }

    fn set_gone(&self) {
        self.gone.store(true, Ordering::Relaxed);
    }
}

/// The next `txid` a request gets (0 is skipped: it marks events).
static NEXT_TXID: AtomicU32 = AtomicU32::new(1);

/// A `txid` no other request of this process has in flight: never 0.
fn fresh_txid() -> u32 {
    loop {
        // Relaxed: only uniqueness matters.
        let txid = NEXT_TXID.fetch_add(1, Ordering::Relaxed);
        if txid != 0 {
            return txid;
        }
    }
}

/// How a request failed, before it is turned into a [`NetError`]: a kernel error of the
/// channel (`PeerClosed` tells that `netd` is gone) or the reply's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Kernel(Error),
    Status(Status),
}

impl From<Failure> for NetError {
    fn from(f: Failure) -> NetError {
        match f {
            Failure::Kernel(e) => NetError::from_error(e),
            Failure::Status(s) => NetError::from_status(s),
        }
    }
}

fn close_all<K: Kernel>(k: &K, handles: &[Handle]) {
    for &h in handles {
        k.close(h);
    }
}

/// Sends the encoded request `msg` with `handles` on `ch` and waits until `deadline_ns` for
/// the reply with its `txid`. `handles` are consumed: sent, or closed if the write failed.
/// Every other message read meanwhile goes to `other` (events, `txid` 0) or is discarded with
/// its handles closed (a stale reply). A reply whose status is not `OK` is
/// `Failure::Status` (its handles closed).
pub(crate) fn call<K: Kernel>(
    k: &K,
    ch: Handle,
    msg: &mut [u8],
    handles: &[Handle],
    deadline_ns: u64,
    other: impl FnMut(Header, Message),
) -> Result<Message, Failure> {
    let txid = match send(k, ch, msg, handles) {
        Ok(txid) => txid,
        Err(f) => {
            close_all(k, handles);
            return Err(f);
        }
    };
    let (status, m) = await_reply(k, ch, txid, deadline_ns, other)?;
    if status != OK {
        close_all(k, &m.handles);
        return Err(Failure::Status(status));
    }
    Ok(m)
}

/// Writes the encoded request `msg`, with a fresh `txid`, and `handles` on `ch`: the `txid`.
/// On failure nothing was sent and `handles` are still the caller's (not closed).
pub(crate) fn send<K: Kernel>(
    k: &K,
    ch: Handle,
    msg: &mut [u8],
    handles: &[Handle],
) -> Result<u32, Failure> {
    let txid = fresh_txid();
    set_txid(msg, txid).map_err(|_| Failure::Status(BAD_MESSAGE))?;
    k.channel_write(ch, msg, handles).map_err(Failure::Kernel)?;
    Ok(txid)
}

/// Waits until `deadline_ns` for the reply to `txid` on `ch`: its status and the message,
/// whatever the status (its handles the caller's). Every other message read meanwhile goes to
/// `other` (events, `txid` 0) or is discarded with its handles closed (a stale reply).
pub(crate) fn await_reply<K: Kernel>(
    k: &K,
    ch: Handle,
    txid: u32,
    deadline_ns: u64,
    mut other: impl FnMut(Header, Message),
) -> Result<(Status, Message), Failure> {
    loop {
        match k.channel_read(ch) {
            Ok(m) => match Header::decode(&m.bytes) {
                Ok(h) if h.txid == txid => return Ok((h.status, m)),
                Ok(h) if h.txid == 0 => other(h, m),
                // A stale reply, or something shorter than a header.
                _ => close_all(k, &m.handles),
            },
            Err(Error::ShouldWait) => {
                k.wait_one(ch, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns)
                    .map_err(Failure::Kernel)?;
            }
            Err(e) => return Err(Failure::Kernel(e)),
        }
    }
}

/// The room every fixed-size request here fits in (the largest, `Bind` or `Connect`, is a
/// header and 6 bytes).
pub(crate) const SMALL: usize = 64;

/// Encodes a message into a fresh buffer of `cap` bytes (at least what it needs), trimmed to
/// its length.
pub(crate) fn encode(
    cap: usize,
    f: impl Fn(&mut [u8]) -> Result<usize, Status>,
) -> Result<Vec<u8>, Status> {
    let mut buf = vec![0u8; cap];
    let n = f(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

/// Asks `ch` the request `f` encodes, which carries no handles, and waits until `deadline_ns`
/// for its reply: the reply's bytes (every handle that came is closed).
fn query<K: Kernel>(
    k: &K,
    ch: Handle,
    f: impl Fn(&mut [u8]) -> Result<usize, Status>,
    deadline_ns: u64,
) -> Result<Vec<u8>, NetError> {
    let mut msg = encode(SMALL, f).map_err(NetError::from_status)?;
    let reply = call(k, ch, &mut msg, &[], deadline_ns, |_, m| {
        close_all(k, &m.handles)
    })?;
    close_all(k, &reply.handles);
    Ok(reply.bytes)
}

/// A connection to `netd`'s `/svc/net`: opens sockets and asks for the status.
///
/// **One thread at a time.** Every request reads its reply from the one connection, so two
/// threads calling at once would each take the other's reply and one would wait out its
/// deadline. A `Net` may move to another thread (`Send`) but is not `Sync`, so the compiler
/// refuses to share it; a program with several threads opens one `Net` per thread or puts it
/// behind a lock.
///
/// ```compile_fail
/// fn shared<K: sumi_net::Kernel + Sync>() {
///     fn sync<T: Sync>() {}
///     sync::<sumi_net::Net<K>>();
/// }
/// ```
pub struct Net<K: Kernel> {
    pub(crate) k: K,
    conn: Handle,
    /// Not `Sync`: see the type's docs.
    one_thread: PhantomData<Cell<()>>,
}

impl<K: Kernel> Net<K> {
    /// Opens [`PATH`] through the caller's view `view` (a directory connection to the root of
    /// its view, which it keeps), waiting until `deadline_ns` for room on the view and for the
    /// open's answer. Returns the open's status on failure: `NOT_FOUND` when the view does not
    /// hold `/svc/net`, a kernel error's (`TimedOut`, `PeerClosed`) otherwise.
    pub fn open(k: K, view: Handle, deadline_ns: u64) -> Result<Net<K>, Status> {
        let conn = open_service(&k, view, PATH, deadline_ns)?;
        Ok(Net {
            k,
            conn,
            one_thread: PhantomData,
        })
    }

    /// A `Net` over `conn`, a connection to `/svc/net` the caller opened itself (taken over:
    /// closed when the `Net` drops).
    pub fn from_connection(k: K, conn: Handle) -> Net<K> {
        Net {
            k,
            conn,
            one_thread: PhantomData,
        }
    }

    /// Every interface's settings and counters, waiting until `deadline_ns`.
    pub fn status(&self, deadline_ns: u64) -> Result<StatusReply, NetError> {
        let reply = query(&self.k, self.conn, |b| GetStatus.encode(b), deadline_ns)?;
        StatusReply::decode(&reply).map_err(NetError::from_status)
    }

    /// The open sockets of the asking app (`netd` lists only its own on a plain connection),
    /// waiting until `deadline_ns`.
    pub fn sockets(&self, deadline_ns: u64) -> Result<SocketList, NetError> {
        let reply = query(&self.k, self.conn, |b| Sockets.encode(b), deadline_ns)?;
        SocketList::decode(&reply).map_err(NetError::from_status)
    }

    /// The live listen grants of the asking app (protocol and port), waiting until
    /// `deadline_ns`.
    pub fn grants(&self, deadline_ns: u64) -> Result<GrantList, NetError> {
        let reply = query(&self.k, self.conn, |b| Grants.encode(b), deadline_ns)?;
        GrantList::decode(&reply).map_err(NetError::from_status)
    }

    /// Opens a socket of `kind`: creates its control channel and hands `netd` the server end
    /// on the plain connection. Returns the client end.
    pub(crate) fn socket(&self, kind: SocketKind, deadline_ns: u64) -> Result<Handle, NetError> {
        let mut msg =
            encode(SMALL, |buf| Socket { kind }.encode(buf)).map_err(NetError::from_status)?;
        let (client, server) = self.k.channel_create().map_err(NetError::from_error)?;
        let reply = call(
            &self.k,
            self.conn,
            &mut msg,
            &[server],
            deadline_ns,
            |_, m| close_all(&self.k, &m.handles),
        );
        match reply {
            Ok(m) => {
                close_all(&self.k, &m.handles);
                Ok(client)
            }
            Err(f) => {
                self.k.close(client);
                Err(f.into())
            }
        }
    }
}

impl<K: Kernel> Drop for Net<K> {
    fn drop(&mut self) {
        self.k.close(self.conn);
    }
}

/// A configure grant (spec §5.4): a channel `netd` serves, which allows changing one
/// interface's settings. Requests go on the grant's own handle, never on the `/svc/net`
/// connection (there they are `ACCESS_DENIED`). `GetStatus` is taken on it too.
///
/// Like [`Net`], **one thread at a time** (not `Sync`): each request reads its reply from the
/// one channel.
pub struct ConfigureGrant<K: Kernel> {
    k: K,
    grant: Handle,
    one_thread: PhantomData<Cell<()>>,
}

impl<K: Kernel> ConfigureGrant<K> {
    /// A client over `grant`, a configure grant's client end the caller holds (taken over:
    /// closed when this drops).
    pub fn from_handle(k: K, grant: Handle) -> ConfigureGrant<K> {
        ConfigureGrant {
            k,
            grant,
            one_thread: PhantomData,
        }
    }

    /// Changes the settings of `iface` to `setting`, waiting until `deadline_ns`. A refusal
    /// with a reason is [`NetError::Declined`].
    pub fn configure(
        &self,
        iface: &str,
        setting: Setting,
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let req = Configure {
            iface: iface.into(),
            setting,
        };
        self.ask(|b| req.encode(b), deadline_ns)
    }

    /// Writes the running settings to `/etc/net.conf`, waiting until `deadline_ns`. A refusal
    /// carries its reason as [`NetError::Declined`].
    pub fn save(&self, deadline_ns: u64) -> Result<(), NetError> {
        self.ask(|b| Save.encode(b), deadline_ns)
    }

    /// Asks `iface` to renew its DHCP lease, waiting until `deadline_ns`. `OK` is that it asks
    /// again, not that a lease came. A refusal is a bare status, never a reason.
    pub fn renew(&self, iface: &str, deadline_ns: u64) -> Result<(), NetError> {
        let req = Renew {
            iface: iface.into(),
        };
        self.ask(|b| req.encode(b), deadline_ns)
    }

    /// Every interface's settings and counters, waiting until `deadline_ns`.
    pub fn status(&self, deadline_ns: u64) -> Result<StatusReply, NetError> {
        let reply = query(&self.k, self.grant, |b| GetStatus.encode(b), deadline_ns)?;
        StatusReply::decode(&reply).map_err(NetError::from_status)
    }

    /// Sends the request `f` encodes on the grant and reads the whole reply: `OK`, or the
    /// refusal's status, with the reason if a `Failed` came with it (which `call` would drop).
    fn ask(
        &self,
        f: impl Fn(&mut [u8]) -> Result<usize, Status>,
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let mut msg = encode(SMALL, f).map_err(NetError::from_status)?;
        let txid = send(&self.k, self.grant, &mut msg, &[])?;
        let (status, m) = await_reply(&self.k, self.grant, txid, deadline_ns, |_, m| {
            close_all(&self.k, &m.handles)
        })?;
        close_all(&self.k, &m.handles);
        if status == OK {
            return Ok(());
        }
        Err(match Failed::decode(&m.bytes) {
            Ok(Failed { reason }) => NetError::Declined(reason),
            Err(_) => NetError::from_status(status),
        })
    }
}

impl<K: Kernel> Drop for ConfigureGrant<K> {
    fn drop(&mut self) {
        self.k.close(self.grant);
    }
}

/// Opens the service at `path` through the view `view`, waiting until `deadline_ns` for the
/// open's answer: the connection, or the open's status (nothing is left open on failure).
///
/// The view is often the process's start-up connection, where every thread's opens queue
/// (at most 64): a full queue is waited out, until the same deadline (invariant P2).
fn open_service<K: Kernel>(
    k: &K,
    view: Handle,
    path: &str,
    deadline_ns: u64,
) -> Result<Handle, Status> {
    let open = Open {
        flags: 0,
        mode: 0,
        path,
        on_behalf_of: None,
    };
    let msg = encode(open.encoded_len(), |buf| open.encode(buf))?;
    let (client, server) = k.channel_create().map_err(from_error)?;
    let sent = loop {
        match k.channel_write(view, &msg, &[server]) {
            Err(Error::ShouldWait) => {
                if let Err(e) = k.wait_one(view, SIG_WRITABLE | SIG_PEER_CLOSED, deadline_ns) {
                    break Err(e);
                }
            }
            sent => break sent,
        }
    };
    if let Err(e) = sent {
        close_all(k, &[client, server]);
        return Err(from_error(e));
    }
    match await_on_open(k, client, deadline_ns) {
        Ok(()) => Ok(client),
        Err(status) => {
            k.close(client);
            Err(status)
        }
    }
}

/// The IPv4 addresses of `name`, asked of `dnsd` (`/svc/dns`, opened through the caller's view
/// `view`, which it keeps), waiting until `deadline_ns`. It opens the service, asks once with
/// the time left after the open as the request's `timeout_ms` (at least 1 ms, at most
/// [`dns::TIMEOUT_MAX_MS`]), and closes the connection.
///
/// Errors: [`NetError::NotFound`] (the name has no address), [`NetError::TimedOut`] (`dnsd`'s
/// verdict: no server answered in time), [`NetError::Unreachable`] (no server to ask, no
/// `/svc/dns` in the view, or `dnsd` gone), [`NetError::Busy`] (too many queries outstanding),
/// [`NetError::Invalid`] (the name breaks the name rules, or is over [`dns::NAME_MAX`] bytes),
/// [`NetError::Deadline`] (the caller's deadline passed first; if it had passed before the
/// request, nothing is asked).
pub fn resolve<K: Kernel>(
    k: K,
    view: Handle,
    name: &str,
    deadline_ns: u64,
) -> Result<Resolved, NetError> {
    // The request, asking for the time left now.
    let ask = || {
        let left_ns = deadline_ns.saturating_sub(k.clock_ns());
        if left_ns == 0 {
            return Err(NetError::Deadline);
        }
        // Rounded up, so time left is never asked as 0 (which means the default, 12 s).
        let timeout_ms = left_ns
            .div_ceil(1_000_000)
            .min(u64::from(dns::TIMEOUT_MAX_MS)) as u32;
        let ask = Resolve {
            name: name.into(),
            timeout_ms,
        };
        encode(HEADER_LEN + 1 + dns::NAME_MAX + 4, |buf| ask.encode(buf))
            .map_err(NetError::from_status)
    };
    // A name that cannot be asked, or no time, opens nothing.
    ask()?;
    const PEER_CLOSED: Status = from_error(Error::PeerClosed);
    const TIMED_OUT: Status = from_error(Error::TimedOut);
    let conn = open_service(&k, view, dns::PATH, deadline_ns).map_err(|status| match status {
        // No name service in the view, or it is gone.
        NOT_FOUND | UNAVAILABLE | PEER_CLOSED => NetError::Unreachable,
        other => NetError::from_status(other),
    })?;
    // Again: the open may have waited, and `dnsd` must not work past the caller's deadline.
    let mut msg = match ask() {
        Ok(msg) => msg,
        Err(e) => {
            k.close(conn);
            return Err(e);
        }
    };
    let reply = call(&k, conn, &mut msg, &[], deadline_ns, |_, m| {
        close_all(&k, &m.handles)
    });
    k.close(conn);
    match reply {
        Ok(m) => {
            close_all(&k, &m.handles);
            Resolved::decode(&m.bytes).map_err(NetError::from_status)
        }
        // `dnsd`'s verdict, not the caller's wait.
        Err(Failure::Status(TIMED_OUT)) => Err(NetError::TimedOut),
        // `dnsd` went away.
        Err(Failure::Kernel(Error::PeerClosed)) => Err(NetError::Unreachable),
        Err(f) => Err(f.into()),
    }
}

/// Whether the listen grant `grant`'s other end is closed: `netd`, which serves it, has gone,
/// and with it every listener the grant allowed (ruling R6). It never waits. A service that
/// holds grants also adds each to its port with `SIG_PEER_CLOSED`, and when one fires (or this
/// says so after it listens) exits with a nonzero code, so `init`'s restart policy starts it
/// again with fresh grants. Any other answer (the grant standing, or a handle that cannot be
/// waited on) is `false`.
pub fn grant_gone<K: Kernel>(k: &K, grant: Handle) -> bool {
    matches!(
        k.wait_one(grant, SIG_PEER_CLOSED, 0),
        Ok(signals) if signals & SIG_PEER_CLOSED != 0
    )
}

/// Waits for the `OnOpen` on `client`: `Ok` for `OK`, else the open's status.
fn await_on_open<K: Kernel>(k: &K, client: Handle, deadline_ns: u64) -> Result<(), Status> {
    loop {
        match k.channel_read(client) {
            Ok(m) => {
                close_all(k, &m.handles);
                let on_open = OnOpen::decode(&m.bytes)?;
                return if on_open.status == OK {
                    Ok(())
                } else {
                    Err(on_open.status)
                };
            }
            Err(Error::ShouldWait) => {
                k.wait_one(client, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns)
                    .map_err(from_error)?;
            }
            Err(e) => return Err(from_error(e)),
        }
    }
}

/// The target's kernel: [`Kernel`] over `sumi-sys`.
#[cfg(all(not(test), any(target_os = "none", target_os = "sumi")))]
#[derive(Clone, Copy, Debug, Default)]
pub struct Sys;

#[cfg(all(not(test), any(target_os = "none", target_os = "sumi")))]
impl Kernel for Sys {
    fn channel_create(&self) -> Result<(Handle, Handle), Error> {
        sumi_sys::channel_create()
    }

    fn stream_create_one_way(&self) -> Result<(Handle, Handle), Error> {
        sumi_sys::stream_create_one_way()
    }

    fn channel_write(&self, h: Handle, bytes: &[u8], handles: &[Handle]) -> Result<(), Error> {
        sumi_sys::channel_write(h, bytes, handles)
    }

    fn channel_read(&self, h: Handle) -> Result<Message, Error> {
        use sumi_abi::{MSG_MAX_HANDLES, MsgInfo};
        let mut small = [0u8; 512];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match sumi_sys::channel_read(h, &mut small, &mut handles, &mut info) {
            Ok(()) => {
                let n = (info.bytes as usize).min(small.len());
                let nh = (info.handles as usize).min(MSG_MAX_HANDLES);
                Ok(Message {
                    bytes: small[..n].to_vec(),
                    handles: handles[..nh].to_vec(),
                })
            }
            // Larger than `small` (a handle count past MSG_MAX_HANDLES cannot be): read it
            // again into a buffer of its size. It stays the oldest message: one reader.
            Err(Error::Invalid) if info.bytes as usize > small.len() => {
                let mut big = vec![0u8; info.bytes as usize];
                let mut info2 = MsgInfo::default();
                sumi_sys::channel_read(h, &mut big, &mut handles, &mut info2)?;
                big.truncate(info2.bytes as usize);
                let nh = (info2.handles as usize).min(MSG_MAX_HANDLES);
                Ok(Message {
                    bytes: big,
                    handles: handles[..nh].to_vec(),
                })
            }
            Err(e) => Err(e),
        }
    }

    fn stream_read(&self, h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
        sumi_sys::stream_read(h, buf)
    }

    fn stream_peek(&self, h: Handle, buf: &mut [u8]) -> Result<usize, Error> {
        sumi_sys::stream_peek(h, buf)
    }

    fn stream_write(&self, h: Handle, bytes: &[u8]) -> Result<usize, Error> {
        sumi_sys::stream_write(h, bytes)
    }

    fn wait_one(&self, h: Handle, signals: u32, deadline_ns: u64) -> Result<u32, Error> {
        sumi_sys::wait_one(h, signals, deadline_ns)
    }

    fn futex_wait(&self, word: &AtomicU32, expected: u32, deadline_ns: u64) -> Result<(), Error> {
        sumi_sys::futex_wait(word, expected, deadline_ns)
    }

    fn futex_wake(&self, word: &AtomicU32, count: u64) {
        // It fails only for a word outside this process's memory, which a reference is not.
        let _ = sumi_sys::futex_wake(word, count);
    }

    fn close(&self, h: Handle) {
        let _ = sumi_sys::handle_close(h);
    }

    fn clock_ns(&self) -> u64 {
        sumi_sys::clock_get()
    }
}
