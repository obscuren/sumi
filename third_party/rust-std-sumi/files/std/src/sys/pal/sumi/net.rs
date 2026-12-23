//! `std::net` (phase 11 networking spec §5.7): `TcpStream`, `TcpListener`, `UdpSocket` and
//! `lookup_host` over `sumi-net`, the client of `netd` (`/svc/net`) and `dnsd` (`/svc/dns`).
//!
//! - **A clone is the same socket.** Each type is an `Arc` of a socket of `sumi-net`'s, which
//!   any number of threads may use at once, and of what `std` keeps beside it: the timeouts,
//!   the non-blocking flag, the options `netd` has no question for, and a UDP socket's peer.
//!   `duplicate` clones the `Arc`, so a clone shares all of it, as on Unix.
//! - **Waits.** `read`, `write`, `accept` and `recv` look at the timeouts and the flag when
//!   they start. A timeout that runs out is `TimedOut`; a non-blocking call that would wait is
//!   `WouldBlock`. Requests `netd` answers at once (an address, an option, `bind`, a datagram
//!   it takes) are waited for without a deadline, as `std`'s file requests are: a datagram that
//!   was sent must not be reported as failed.
//! - **UDP room.** `netd` refuses a datagram with `BUSY` while the socket's send buffer is
//!   full, and cannot say when there is room, so `send_to` tries again after a short sleep,
//!   until the write timeout. Only this waits by the write timeout and the flag.
//! - **Listening beyond loopback** needs a listen grant (invariant NET4). `bind` asks without
//!   one first; refused, it shows `netd` the grants the process was started with
//!   (`startup::with_listen_grants`), so an unmodified server works as a service with a
//!   `net_listen` line. `std::os::sumi::net` binds with a grant the program holds itself.
//! - **`netd` gone.** A connection is reset. A listener and a UDP socket are `NetworkDown` from
//!   then on, which a server does not try again at once as it does a reset.
//! - **IPv4 only.** An IPv6 address is `Unsupported` without asking `netd`, so a list of
//!   addresses goes on to its next one. There is no multicast, broadcast or linger either.

use sumi_net::{Datagram, During, Ipv4, Kind, Net, NetError, Opt, Sys};
use sumi_proto::dns::TIMEOUT_DEFAULT_MS;
use sumi_proto::net::{MAX_DATAGRAM, SHUT_BOTH, SHUT_READ, SHUT_WRITE};
use sumi_sys::{Handle, WAIT_FOREVER, clock_get, deadline_after};

use super::each_addr;
use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, ToSocketAddrs};
use crate::os::sumi::handle::OwnedHandle;
use crate::panic::RefUnwindSafe;
use crate::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use crate::sync::{Arc, Mutex, MutexGuard, PoisonError};
use crate::sys::pal::handle::OwnedHandle as PalHandle;
use crate::sys::pal::{ns, startup};
use crate::time::Duration;
use crate::vec;

/// The backlog `std` asks for everywhere; `sumi-net` cuts it to what `netd` holds (32).
const BACKLOG: u32 = 128;
/// The time to live of a socket's packets until it is set: `netd`'s own default, which it has
/// no request to ask for.
const DEFAULT_TTL: u32 = 64;
/// The seconds between keep-alives once they are on: how long Unix systems leave a connection
/// idle before the first, and the most `netd` takes.
const KEEPALIVE_S: u32 = 7200;
/// The longest sleep before a datagram that found no room is sent again.
const ROOM_WAIT_MAX: Duration = Duration::from_millis(16);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `d` in nanoseconds; one too long to count is forever.
fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// The address `netd` is given for `addr`.
fn v4(addr: &SocketAddr) -> io::Result<(Ipv4, u16)> {
    match addr {
        SocketAddr::V4(a) => Ok((a.ip().octets(), a.port())),
        SocketAddr::V6(_) => no_ipv6(),
    }
}

fn socket_addr((ip, port): (Ipv4, u16)) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::from(ip), port))
}

fn no_ipv6<T>() -> io::Result<T> {
    Err(io::const_error!(
        io::ErrorKind::Unsupported,
        "Sumi's network has no IPv6"
    ))
}

fn no_multicast<T>() -> io::Result<T> {
    Err(io::const_error!(
        io::ErrorKind::Unsupported,
        "Sumi's network has no multicast"
    ))
}

/// Why this process has no network at all.
fn no_network() -> io::Error {
    io::const_error!(
        io::ErrorKind::NetworkDown,
        "this program has no network: /svc/net is not in its view",
    )
}

/// The error `e` of the call `during` (`NetError::kind` says of which kind). `netd_gone` is
/// whether it came from a listener or a UDP socket that has lost its `netd`.
fn error(e: NetError, during: During, netd_gone: bool) -> io::Error {
    use io::ErrorKind::*;
    match e.kind(during, netd_gone) {
        // `BUSY` is both, and `netd` does not say which.
        Kind::AddrInUse => io::const_error!(
            AddrInUse,
            "the port is taken, or the network service has no room for another socket",
        ),
        Kind::AddrNotAvailable => {
            io::const_error!(AddrNotAvailable, "not an address of this machine")
        }
        Kind::BrokenPipe => io::const_error!(BrokenPipe, "the connection takes no more data"),
        Kind::ConnectionRefused => {
            io::const_error!(
                ConnectionRefused,
                "nothing accepts connections at that address"
            )
        }
        Kind::ConnectionReset => io::const_error!(ConnectionReset, "the connection was reset"),
        Kind::HostUnreachable => io::const_error!(HostUnreachable, "no route to the address"),
        Kind::InvalidInput => {
            io::const_error!(
                InvalidInput,
                "an address, size or value the network cannot use"
            )
        }
        Kind::NetworkDown => io::const_error!(
            NetworkDown,
            "the network service has stopped, and the socket with it",
        ),
        Kind::NotConnected => io::const_error!(NotConnected, "the socket is not connected"),
        Kind::NotFound => io::const_error!(NotFound, "no such host"),
        Kind::Other => io::const_error!(Other, "the network service failed"),
        Kind::OutOfMemory => {
            io::const_error!(OutOfMemory, "not enough memory, or too many sockets open")
        }
        Kind::PermissionDenied => io::const_error!(
            PermissionDenied,
            "listening beyond this machine needs a listen grant for the port",
        ),
        Kind::ResourceBusy => {
            io::const_error!(ResourceBusy, "the network service has no room for this now")
        }
        Kind::TimedOut => io::const_error!(TimedOut, "timed out"),
        Kind::Unsupported => {
            io::const_error!(Unsupported, "the network service does not support this")
        }
    }
}

/// A new connection to `/svc/net` from the process's view. A socket stands on its own channel:
/// this one is needed only to open it.
fn net(deadline_ns: u64) -> io::Result<Net<Sys>> {
    match ns::open_until(sumi_net::PATH, 0, deadline_ns) {
        Ok((conn, _)) => Ok(Net::from_connection(Sys, Handle(conn.into_raw()))),
        Err(e) => Err(match e.kind() {
            // No such path, or no view at all.
            io::ErrorKind::NotFound => no_network(),
            // `netd` hung up, or `nsd` has no server behind the path or no room in its queue.
            io::ErrorKind::BrokenPipe | io::ErrorKind::Other => io::const_error!(
                io::ErrorKind::NetworkDown,
                "the network service is not running, is still starting, or has no room now",
            ),
            io::ErrorKind::TimedOut => error(NetError::Deadline, During::Request, false),
            _ => e,
        }),
    }
}

/// Why an address was not bound.
struct Unbound {
    error: io::Error,
    /// The listen grant shown for it did not come back.
    grant_lost: bool,
}

impl Unbound {
    fn new(e: NetError, grant_lost: bool) -> Unbound {
        Unbound {
            // A socket that is not there yet can only have lost its `netd`.
            error: error(e, During::Bind, true),
            grant_lost,
        }
    }
}

impl From<io::Error> for Unbound {
    fn from(error: io::Error) -> Unbound {
        Unbound {
            error,
            grant_lost: false,
        }
    }
}

/// Tries `bind` with each of the addresses of `addr` until one is bound, as `each_addr` does,
/// but not past one that lost a grant: the next may be refused for want of it, or bind less than
/// was asked for, and either would hide the error that says what happened.
fn each_bind<A: ToSocketAddrs, T>(
    addr: A,
    mut bind: impl FnMut(&SocketAddr) -> Result<T, Unbound>,
) -> io::Result<T> {
    let mut last = io::Error::NO_ADDRESSES;
    for addr in addr.to_socket_addrs()? {
        match bind(&addr) {
            Ok(bound) => return Ok(bound),
            Err(Unbound { error, grant_lost }) => {
                last = error;
                if grant_lost {
                    break;
                }
            }
        }
    }
    Err(last)
}

/// Opens a socket bound to `addr` with `ask`: without a listen grant, and if that is refused
/// with each one the process was started with, until one is for this port.
fn bind<S>(
    addr: &SocketAddr,
    ask: impl Fn(&Net<Sys>, Ipv4, u16, &mut Option<Handle>, u64) -> Result<S, NetError>,
) -> Result<S, Unbound> {
    let (ip, port) = v4(addr)?;
    let net = net(WAIT_FOREVER)?;
    let mut bound = ask(&net, ip, port, &mut None, WAIT_FOREVER);
    let mut grant_lost = false;
    if let Err(NetError::AccessDenied) = bound {
        bound = startup::with_listen_grants(|grant| {
            let answer = ask(&net, ip, port, grant, WAIT_FOREVER);
            grant_lost = grant.is_none();
            match answer {
                // A grant for another port or protocol.
                Err(NetError::AccessDenied) => None,
                answer => Some(answer),
            }
        })
        .unwrap_or(Err(NetError::AccessDenied));
    }
    bound.map_err(|e| Unbound::new(e, grant_lost))
}

/// As [`bind`], but showing `grant` and nothing else. It is back in `grant` afterwards unless
/// `netd` ended before it answered, or this program had no room for the answer in all the time
/// `sumi-net` tries to read it.
fn bind_showing<S>(
    addr: &SocketAddr,
    grant: &mut Option<OwnedHandle>,
    ask: impl Fn(&Net<Sys>, Ipv4, u16, &mut Option<Handle>, u64) -> Result<S, NetError>,
) -> Result<S, Unbound> {
    let (ip, port) = v4(addr)?;
    let net = net(WAIT_FOREVER)?;
    let given = grant.is_some();
    let mut shown = grant.take().map(|h| Handle(h.into_inner().into_raw()));
    let bound = ask(&net, ip, port, &mut shown, WAIT_FOREVER);
    *grant = shown.map(|h| OwnedHandle::from_inner(PalHandle::from_raw(h.0)));
    bound.map_err(|e| Unbound::new(e, given && grant.is_none()))
}

/// How long one call may wait.
#[derive(Clone, Copy)]
struct Wait {
    nonblocking: bool,
    deadline_ns: u64,
}

impl Wait {
    /// `timeout_ns` from now (0: no timeout), or not at all.
    fn new(nonblocking: bool, timeout_ns: u64) -> Wait {
        let deadline_ns = match (nonblocking, timeout_ns) {
            (true, _) => 0,
            (false, 0) => WAIT_FOREVER,
            (false, ns) => deadline_after(ns),
        };
        Wait {
            nonblocking,
            deadline_ns,
        }
    }

    /// [`error`], where a wait that ran out is `WouldBlock` if there was to be none.
    fn error(self, e: NetError, during: During, netd_gone: bool) -> io::Error {
        if self.nonblocking && e == NetError::Deadline {
            io::const_error!(io::ErrorKind::WouldBlock, "the call would have to wait")
        } else {
            error(e, during, netd_gone)
        }
    }
}

/// A socket's timeouts and its non-blocking flag. Each stands alone, so `Relaxed` does.
#[derive(Default)]
struct Waits {
    nonblocking: AtomicBool,
    /// In nanoseconds; 0 is none, which no timeout can be.
    read_ns: AtomicU64,
    write_ns: AtomicU64,
}

impl Waits {
    fn read(&self) -> Wait {
        self.with(&self.read_ns)
    }

    fn write(&self) -> Wait {
        self.with(&self.write_ns)
    }

    fn with(&self, timeout_ns: &AtomicU64) -> Wait {
        Wait::new(
            self.nonblocking.load(Ordering::Relaxed),
            timeout_ns.load(Ordering::Relaxed),
        )
    }

    fn set_nonblocking(&self, nonblocking: bool) {
        self.nonblocking.store(nonblocking, Ordering::Relaxed);
    }
}

fn set_timeout(kept: &AtomicU64, timeout: Option<Duration>) -> io::Result<()> {
    if timeout == Some(Duration::ZERO) {
        return Err(io::Error::ZERO_TIMEOUT);
    }
    kept.store(timeout.map_or(0, nanos), Ordering::Relaxed);
    Ok(())
}

fn timeout(kept: &AtomicU64) -> Option<Duration> {
    match kept.load(Ordering::Relaxed) {
        0 => None,
        ns => Some(Duration::from_nanos(ns)),
    }
}

/// Asks `netd` for a change with `ask` and keeps `value` once it agreed. `kept` stays locked
/// meanwhile, so that of two threads' changes the one `netd` made last is the one kept.
fn change<T>(
    kept: &Mutex<T>,
    value: T,
    ask: impl FnOnce() -> Result<(), io::Error>,
) -> io::Result<()> {
    let mut kept = lock(kept);
    ask()?;
    *kept = value;
    Ok(())
}

struct Tcp {
    socket: sumi_net::TcpStream<Sys>,
    waits: Waits,
    nodelay: Mutex<bool>,
    keepalive: Mutex<bool>,
    ttl: Mutex<u32>,
}

// A panic leaves none of the sockets half changed: each call is one request, or a read or
// write of a stream.
impl RefUnwindSafe for Tcp {}
impl RefUnwindSafe for Listener {}
impl RefUnwindSafe for Udp {}

pub struct TcpStream(Arc<Tcp>);

impl TcpStream {
    /// A connection whose packets have the time to live `ttl`.
    fn new(socket: sumi_net::TcpStream<Sys>, ttl: u32) -> TcpStream {
        TcpStream(Arc::new(Tcp {
            socket,
            waits: Waits::default(),
            nodelay: Mutex::new(false),
            keepalive: Mutex::new(false),
            ttl: Mutex::new(ttl),
        }))
    }

    fn connect_until(addr: &SocketAddr, deadline_ns: u64) -> io::Result<TcpStream> {
        let (ip, port) = v4(addr)?;
        sumi_net::TcpStream::connect(&net(deadline_ns)?, ip, port, deadline_ns)
            .map(|socket| TcpStream::new(socket, DEFAULT_TTL))
            .map_err(|e| error(e, During::Connect, false))
    }

    pub fn connect<A: ToSocketAddrs>(addr: A) -> io::Result<TcpStream> {
        // `netd` gives a handshake up after a while of its own.
        each_addr(addr, |addr| TcpStream::connect_until(addr, WAIT_FOREVER))
    }

    pub fn connect_timeout(addr: &SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        if timeout.is_zero() {
            return Err(io::Error::ZERO_TIMEOUT);
        }
        TcpStream::connect_until(addr, deadline_after(nanos(timeout)))
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        set_timeout(&self.0.waits.read_ns, timeout)
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        set_timeout(&self.0.waits.write_ns, timeout)
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(timeout(&self.0.waits.read_ns))
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(timeout(&self.0.waits.write_ns))
    }

    pub fn peek(&self, buf: &mut [u8]) -> io::Result<usize> {
        let wait = self.0.waits.read();
        self.0
            .socket
            .peek(buf, wait.deadline_ns)
            .map_err(|e| wait.error(e, During::Stream, false))
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let wait = self.0.waits.read();
        self.0
            .socket
            .read(buf, wait.deadline_ns)
            .map_err(|e| wait.error(e, During::Stream, false))
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|buf| self.read(buf), cursor)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        let wait = self.0.waits.write();
        self.0
            .socket
            .write(buf, wait.deadline_ns)
            .map_err(|e| wait.error(e, During::Stream, false))
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        let wait = self.0.waits.write();
        self.0
            .socket
            .write_vectored(bufs.iter().map(|buf| &**buf), wait.deadline_ns)
            .map_err(|e| wait.error(e, During::Stream, false))
    }

    pub fn is_write_vectored(&self) -> bool {
        true
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.0
            .socket
            .peer_addr(WAIT_FOREVER)
            .map(socket_addr)
            .map_err(|e| error(e, During::Peer, false))
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        self.0
            .socket
            .local_addr(WAIT_FOREVER)
            .map(socket_addr)
            .map_err(|e| error(e, During::Peer, false))
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        let how = match how {
            Shutdown::Read => SHUT_READ,
            Shutdown::Write => SHUT_WRITE,
            Shutdown::Both => SHUT_BOTH,
        };
        self.0
            .socket
            .shutdown(how, WAIT_FOREVER)
            .map_err(|e| error(e, During::Peer, false))
    }

    pub fn duplicate(&self) -> io::Result<TcpStream> {
        Ok(TcpStream(self.0.clone()))
    }

    /// Closing a connection always leaves `netd` to send what was written.
    pub fn set_linger(&self, linger: Option<Duration>) -> io::Result<()> {
        match linger {
            None => Ok(()),
            Some(_) => Err(io::const_error!(
                io::ErrorKind::Unsupported,
                "Sumi's connections do not linger",
            )),
        }
    }

    pub fn linger(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    fn set_option(&self, option: Opt, value: u32) -> io::Result<()> {
        self.0
            .socket
            .set_option(option, value, WAIT_FOREVER)
            .map_err(|e| error(e, During::Request, false))
    }

    pub fn set_keepalive(&self, keepalive: bool) -> io::Result<()> {
        change(&self.0.keepalive, keepalive, || {
            self.set_option(Opt::KeepAliveS, if keepalive { KEEPALIVE_S } else { 0 })
        })
    }

    pub fn keepalive(&self) -> io::Result<bool> {
        Ok(*lock(&self.0.keepalive))
    }

    pub fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
        change(&self.0.nodelay, nodelay, || {
            self.set_option(Opt::NoDelay, nodelay.into())
        })
    }

    pub fn nodelay(&self) -> io::Result<bool> {
        Ok(*lock(&self.0.nodelay))
    }

    pub fn set_ttl(&self, ttl: u32) -> io::Result<()> {
        change(&self.0.ttl, ttl, || self.set_option(Opt::Ttl, ttl))
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(*lock(&self.0.ttl))
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        no_ipv6()
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        no_ipv6()
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        let stored = self.0.socket.take_error();
        Ok(stored.map(|e| error(e, During::Stream, false)))
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.0.waits.set_nonblocking(nonblocking);
        Ok(())
    }
}

impl fmt::Debug for TcpStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut res = f.debug_struct("TcpStream");
        if let Ok(addr) = self.socket_addr() {
            res.field("addr", &addr);
        }
        if let Ok(peer) = self.peer_addr() {
            res.field("peer", &peer);
        }
        res.finish()
    }
}

struct Listener {
    socket: sumi_net::TcpListener<Sys>,
    nonblocking: AtomicBool,
    ttl: Mutex<u32>,
}

pub struct TcpListener(Arc<Listener>);

impl TcpListener {
    fn listen(socket: sumi_net::TcpListener<Sys>) -> io::Result<TcpListener> {
        socket
            .listen(BACKLOG, WAIT_FOREVER)
            // The port is bound by now: `BUSY` is no room to listen, not a port that is taken.
            .map_err(|e| error(e, During::Request, true))?;
        Ok(TcpListener(Arc::new(Listener {
            socket,
            nonblocking: AtomicBool::new(false),
            ttl: Mutex::new(DEFAULT_TTL),
        })))
    }

    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<TcpListener> {
        each_bind(addr, |addr| {
            let socket = bind(addr, sumi_net::TcpListener::bind)?;
            Ok(TcpListener::listen(socket)?)
        })
    }

    /// `std::os::sumi::net::TcpListenerExt::bind_with_grant`.
    pub fn bind_with_grant<A: ToSocketAddrs>(
        addr: A,
        grant: &mut Option<OwnedHandle>,
    ) -> io::Result<TcpListener> {
        each_bind(addr, |addr| {
            let socket = bind_showing(addr, grant, sumi_net::TcpListener::bind)?;
            Ok(TcpListener::listen(socket)?)
        })
    }

    fn netd_gone(&self) -> bool {
        self.0.socket.netd_gone()
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        self.0
            .socket
            .local_addr(WAIT_FOREVER)
            .map(socket_addr)
            .map_err(|e| error(e, During::Request, self.netd_gone()))
    }

    /// The new connection has the listener's time to live (`netd` gives it the listener's
    /// options), and blocks, whether the listener does or not.
    ///
    /// `netd` gives the options when it takes the connection for a request, and one request
    /// may have been left by an earlier call that did not wait. A connection it took before a
    /// `set_ttl` has the older value, though `ttl` then says the new one: `netd` has no
    /// question for it.
    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        let wait = Wait::new(self.0.nonblocking.load(Ordering::Relaxed), 0);
        let (socket, peer) = self
            .0
            .socket
            .accept(wait.deadline_ns)
            .map_err(|e| wait.error(e, During::Accept, self.netd_gone()))?;
        let ttl = *lock(&self.0.ttl);
        Ok((TcpStream::new(socket, ttl), socket_addr(peer)))
    }

    pub fn duplicate(&self) -> io::Result<TcpListener> {
        Ok(TcpListener(self.0.clone()))
    }

    pub fn set_ttl(&self, ttl: u32) -> io::Result<()> {
        change(&self.0.ttl, ttl, || {
            self.0
                .socket
                .set_option(Opt::Ttl, ttl, WAIT_FOREVER)
                .map_err(|e| error(e, During::Request, self.netd_gone()))
        })
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(*lock(&self.0.ttl))
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        no_ipv6()
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        no_ipv6()
    }

    pub fn set_only_v6(&self, _: bool) -> io::Result<()> {
        no_ipv6()
    }

    pub fn only_v6(&self) -> io::Result<bool> {
        no_ipv6()
    }

    /// A listener stores no error: `accept` tells what went wrong, every time.
    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.0.nonblocking.store(nonblocking, Ordering::Relaxed);
        Ok(())
    }
}

impl fmt::Debug for TcpListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut res = f.debug_struct("TcpListener");
        if let Ok(addr) = self.socket_addr() {
            res.field("addr", &addr);
        }
        res.finish()
    }
}

struct Udp {
    socket: sumi_net::UdpSocket<Sys>,
    waits: Waits,
    ttl: Mutex<u32>,
    /// The peer the socket is connected to.
    peer: Mutex<Option<(Ipv4, u16)>>,
}

pub struct UdpSocket(Arc<Udp>);

impl UdpSocket {
    fn new(socket: sumi_net::UdpSocket<Sys>) -> UdpSocket {
        UdpSocket(Arc::new(Udp {
            socket,
            waits: Waits::default(),
            ttl: Mutex::new(DEFAULT_TTL),
            peer: Mutex::new(None),
        }))
    }

    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<UdpSocket> {
        each_bind(addr, |addr| {
            bind(addr, sumi_net::UdpSocket::bind).map(UdpSocket::new)
        })
    }

    /// `std::os::sumi::net::UdpSocketExt::bind_with_grant`.
    pub fn bind_with_grant<A: ToSocketAddrs>(
        addr: A,
        grant: &mut Option<OwnedHandle>,
    ) -> io::Result<UdpSocket> {
        each_bind(addr, |addr| {
            bind_showing(addr, grant, sumi_net::UdpSocket::bind).map(UdpSocket::new)
        })
    }

    fn netd_gone(&self) -> bool {
        self.0.socket.state().netd_gone()
    }

    /// The peer the socket is connected to; `NotConnected` without one.
    fn peer(&self) -> io::Result<(Ipv4, u16)> {
        let peer = *lock(&self.0.peer);
        peer.ok_or(io::const_error!(
            io::ErrorKind::NotConnected,
            "the socket is not connected",
        ))
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.peer().map(socket_addr)
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        self.0
            .socket
            .local_addr(WAIT_FOREVER)
            .map(socket_addr)
            .map_err(|e| error(e, During::Request, self.netd_gone()))
    }

    /// The next datagram, as `take` gets it by a deadline: what of it fits in `buf`, and its
    /// sender.
    fn receive(
        &self,
        buf: &mut [u8],
        take: impl FnOnce(&sumi_net::UdpSocket<Sys>, u64) -> Result<Datagram, NetError>,
    ) -> io::Result<(usize, SocketAddr)> {
        let wait = self.0.waits.read();
        let Datagram { addr, port, bytes } = take(&self.0.socket, wait.deadline_ns)
            .map_err(|e| wait.error(e, During::Datagram, self.netd_gone()))?;
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        Ok((n, socket_addr((addr, port))))
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.receive(buf, |socket, deadline_ns| socket.recv_from(deadline_ns))
    }

    pub fn peek_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.receive(buf, |socket, deadline_ns| socket.peek_from(deadline_ns))
    }

    pub fn send_to(&self, buf: &[u8], addr: &SocketAddr) -> io::Result<usize> {
        self.send_datagram(buf, v4(addr)?)
    }

    /// Sends `buf` to `to`, trying again while `netd` has no room for it (module docs).
    fn send_datagram(&self, buf: &[u8], (ip, port): (Ipv4, u16)) -> io::Result<usize> {
        if buf.len() > MAX_DATAGRAM {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "a datagram holds at most 65507 bytes",
            ));
        }
        let wait = self.0.waits.write();
        let mut pause = Duration::from_millis(1);
        loop {
            let e = match self.0.socket.send_to(ip, port, buf, WAIT_FOREVER) {
                Ok(()) => return Ok(buf.len()),
                // Only this one says that the datagram was not taken for want of room.
                Err(NetError::Busy) => NetError::Deadline,
                Err(e) => return Err(error(e, During::Datagram, self.netd_gone())),
            };
            let left = wait.deadline_ns.saturating_sub(clock_get());
            if left == 0 {
                return Err(wait.error(e, During::Datagram, false));
            }
            crate::thread::sleep(pause.min(Duration::from_nanos(left)));
            pause = (pause * 2).min(ROOM_WAIT_MAX);
        }
    }

    pub fn duplicate(&self) -> io::Result<UdpSocket> {
        Ok(UdpSocket(self.0.clone()))
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        set_timeout(&self.0.waits.read_ns, timeout)
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        set_timeout(&self.0.waits.write_ns, timeout)
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(timeout(&self.0.waits.read_ns))
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(timeout(&self.0.waits.write_ns))
    }

    pub fn set_broadcast(&self, broadcast: bool) -> io::Result<()> {
        if broadcast {
            return Err(io::const_error!(
                io::ErrorKind::Unsupported,
                "Sumi's network has no broadcast",
            ));
        }
        Ok(())
    }

    pub fn broadcast(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_loop_v4(&self, _: bool) -> io::Result<()> {
        no_multicast()
    }

    pub fn multicast_loop_v4(&self) -> io::Result<bool> {
        no_multicast()
    }

    pub fn set_multicast_ttl_v4(&self, _: u32) -> io::Result<()> {
        no_multicast()
    }

    pub fn multicast_ttl_v4(&self) -> io::Result<u32> {
        no_multicast()
    }

    pub fn set_multicast_loop_v6(&self, _: bool) -> io::Result<()> {
        no_multicast()
    }

    pub fn multicast_loop_v6(&self) -> io::Result<bool> {
        no_multicast()
    }

    pub fn join_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        no_multicast()
    }

    pub fn join_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        no_multicast()
    }

    pub fn leave_multicast_v4(&self, _: &Ipv4Addr, _: &Ipv4Addr) -> io::Result<()> {
        no_multicast()
    }

    pub fn leave_multicast_v6(&self, _: &Ipv6Addr, _: u32) -> io::Result<()> {
        no_multicast()
    }

    pub fn set_ttl(&self, ttl: u32) -> io::Result<()> {
        change(&self.0.ttl, ttl, || {
            self.0
                .socket
                .set_option(Opt::Ttl, ttl, WAIT_FOREVER)
                .map_err(|e| error(e, During::Request, self.netd_gone()))
        })
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(*lock(&self.0.ttl))
    }

    pub fn set_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        no_ipv6()
    }

    pub fn hop_limit_v6(&self) -> io::Result<u8> {
        no_ipv6()
    }

    pub fn set_multicast_hop_limit_v6(&self, _: u8) -> io::Result<()> {
        no_multicast()
    }

    pub fn multicast_hop_limit_v6(&self) -> io::Result<u8> {
        no_multicast()
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        let stored = self.0.socket.take_error();
        Ok(stored.map(|e| error(e, During::Datagram, self.netd_gone())))
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.0.waits.set_nonblocking(nonblocking);
        Ok(())
    }

    /// `std` documents that it fails on a socket that is not connected, so it does, though
    /// Unix's then takes any sender's.
    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.peer()?;
        self.recv_from(buf).map(|(n, _)| n)
    }

    pub fn peek(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.peer()?;
        self.peek_from(buf).map(|(n, _)| n)
    }

    pub fn send(&self, buf: &[u8]) -> io::Result<usize> {
        self.send_datagram(buf, self.peer()?)
    }

    /// From now on `netd` takes datagrams from this peer alone. One from another that came
    /// before is still received, as on Unix.
    pub fn connect<A: ToSocketAddrs>(&self, addr: A) -> io::Result<()> {
        each_addr(addr, |addr| {
            let (ip, port) = v4(addr)?;
            change(&self.0.peer, Some((ip, port)), || {
                self.0
                    .socket
                    .connect(ip, port, WAIT_FOREVER)
                    .map_err(|e| error(e, During::Datagram, self.netd_gone()))
            })
        })
    }
}

impl fmt::Debug for UdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut res = f.debug_struct("UdpSocket");
        if let Ok(addr) = self.socket_addr() {
            res.field("addr", &addr);
        }
        if let Ok(peer) = self.peer_addr() {
            res.field("peer", &peer);
        }
        res.finish()
    }
}

/// The addresses of a name, each with the port asked for.
pub struct LookupHost {
    addrs: vec::IntoIter<Ipv4>,
    port: u16,
}

impl Iterator for LookupHost {
    type Item = SocketAddr;

    fn next(&mut self) -> Option<SocketAddr> {
        self.addrs.next().map(|ip| socket_addr((ip, self.port)))
    }
}

/// Asks `dnsd` for the IPv4 addresses of `host`, for as long as it takes by itself (12 s).
pub fn lookup_host(host: &str, port: u16) -> io::Result<LookupHost> {
    use io::ErrorKind::*;
    // The start-up connection to the process's view, which stays `std`'s.
    let view = startup::std_handle(startup::NS).ok_or_else(no_network)?;
    let deadline_ns = deadline_after(u64::from(TIMEOUT_DEFAULT_MS) * 1_000_000);
    match sumi_net::resolve(Sys, view, host, deadline_ns) {
        Ok(found) => Ok(LookupHost {
            addrs: found.addrs.into_iter(),
            port,
        }),
        // The kinds are `error`'s; the words are a lookup's.
        Err(e) => Err(match e.clone().kind(During::Request, false) {
            Kind::HostUnreachable => {
                io::const_error!(HostUnreachable, "no name service, or no name server to ask")
            }
            Kind::InvalidInput => io::const_error!(InvalidInput, "not a host name"),
            Kind::ResourceBusy => {
                io::const_error!(ResourceBusy, "too many names are being looked up")
            }
            Kind::TimedOut => io::const_error!(TimedOut, "no name server answered in time"),
            Kind::PermissionDenied => {
                io::const_error!(
                    PermissionDenied,
                    "this program may not use the name service"
                )
            }
            _ => error(e, During::Request, false),
        }),
    }
}
