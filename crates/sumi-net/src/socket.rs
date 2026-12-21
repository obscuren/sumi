//! The sockets: a control channel each ([`Control`]), and for TCP two one-way streams.
//!
//! Every call that waits takes an absolute `deadline_ns` (as `wait_one`'s: 0 polls once,
//! `WAIT_FOREVER` never runs out); a wait that runs out is [`NetError::Deadline`]. Handles a
//! call hands `netd` are consumed: sent, or closed if they could not be. The one exception is
//! a listen grant shown in `Bind`, which `netd` hands back ([`TcpListener::bind`]).
//!
//! **Two threads** use a socket by splitting it: [`TcpStream::split`] and [`UdpSocket::split`]
//! give a receiver and a sender, one for each. Only the receiver reads the control channel, so
//! neither can take a message the other waits for, and no lock is needed: the sender's calls
//! ask nothing that needs an answer. What `netd` says of a send, or of why the connection
//! ended, reaches the receiver. The socket closes when both are gone.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{Error, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE};
use sumi_proto::header::Header;
use sumi_proto::net::{
    self, Accept, Accepted, Bind, Connect, EchoReply, Ipv4, Kind, Listen, LocalAddr,
    LocalAddrReply, MAX_BACKLOG, Opt, PeerAddr, PeerAddrReply, Received, SendTo, SetOption,
};
use sumi_proto::{HEADER_LEN, OK, Status};

use crate::{
    ErrorState, Failure, Handle, Kernel, Message, Net, NetError, SMALL, await_reply, call, encode,
    send,
};

/// The most datagrams or echo replies a socket keeps unread, and the most bytes of payload
/// they may hold together; later ones are dropped (UDP and ICMP are lossy), so a peer cannot
/// grow the client's heap without bound (at most 256 KiB, not 256 of the largest datagrams).
pub const INBOX_MAX: usize = 256;
pub const INBOX_BYTES: usize = 256 << 10;

/// The backlog [`TcpListener::listen`] sends for `asked`: at least 1 (0 means "the smallest"),
/// at most [`MAX_BACKLOG`] (`std` asks for 128).
pub fn backlog(asked: u32) -> u16 {
    // Clamped to 1..=32 first: fits.
    asked.clamp(1, u32::from(MAX_BACKLOG)) as u16
}

/// A UDP datagram that arrived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Datagram {
    pub addr: Ipv4,
    pub port: u16,
    pub bytes: Vec<u8>,
}

/// An event kept for a later `recv`.
enum Inbound {
    Datagram(Datagram),
    Echo(EchoReply),
}

impl Inbound {
    /// The payload bytes it holds, as [`INBOX_BYTES`] counts them.
    fn bytes(&self) -> usize {
        match self {
            Inbound::Datagram(d) => d.bytes.len(),
            Inbound::Echo(r) => r.payload.len(),
        }
    }
}

/// The events kept for a later `recv`, within [`INBOX_MAX`] and [`INBOX_BYTES`].
#[derive(Default)]
struct Inbox {
    queue: VecDeque<Inbound>,
    bytes: usize,
}

impl Inbox {
    /// Keeps `inbound` if it fits; else it is dropped.
    fn push(&mut self, inbound: Inbound) {
        let bytes = inbound.bytes();
        if self.queue.len() < INBOX_MAX && self.bytes + bytes <= INBOX_BYTES {
            self.bytes += bytes;
            self.queue.push_back(inbound);
        }
    }

    fn pop(&mut self) -> Option<Inbound> {
        let inbound = self.queue.pop_front()?;
        self.bytes -= inbound.bytes();
        Some(inbound)
    }
}

/// A handle the client owns: closed when this drops.
pub(crate) struct Owned<K: Kernel> {
    k: K,
    pub(crate) h: Handle,
}

impl<K: Kernel> Drop for Owned<K> {
    fn drop(&mut self) {
        self.k.close(self.h);
    }
}

/// A socket's control channel (the client end), its error state and its inbox.
pub(crate) struct Control<K: Kernel> {
    pub(crate) k: K,
    /// The channel's client end. The socket stands until the last holder (the sender of a split
    /// socket is another) is gone.
    pub(crate) socket: Arc<Owned<K>>,
    state: Arc<ErrorState>,
    inbox: Inbox,
}

impl<K: Kernel> Control<K> {
    fn new(k: K, ch: Handle) -> Control<K> {
        Control {
            socket: Arc::new(Owned {
                k: k.clone(),
                h: ch,
            }),
            k,
            state: Arc::new(ErrorState::default()),
            inbox: Inbox::default(),
        }
    }

    /// Takes an event (`txid` 0) into the state or the inbox. An event of any other ordinal,
    /// or one that does not decode, is dropped; handles an event carries are closed.
    fn event(k: &K, state: &ErrorState, inbox: &mut Inbox, h: Header, m: Message) {
        for &x in &m.handles {
            k.close(x);
        }
        let inbound = match h.ordinal {
            net::ERROR => {
                if let Ok(e) = net::Error::decode(&m.bytes) {
                    state.set_error(e.kind);
                }
                return;
            }
            net::CONNECTED => {
                if net::Connected::decode(&m.bytes).is_ok() {
                    state.set_connected();
                }
                return;
            }
            net::RECEIVED => match Received::decode(&m.bytes) {
                Ok(r) => Inbound::Datagram(Datagram {
                    addr: r.addr,
                    port: r.port,
                    bytes: r.bytes,
                }),
                Err(_) => return,
            },
            net::ECHO_REPLY => match EchoReply::decode(&m.bytes) {
                Ok(r) => Inbound::Echo(r),
                Err(_) => return,
            },
            _ => return,
        };
        inbox.push(inbound);
    }

    /// Takes one message, a stale reply or an event, waiting until `deadline_ns` for one: the
    /// status of a reply, if it was one. `Reset` once `netd` has closed the control channel
    /// (`PeerClosed`, which alone marks `netd` gone); any other failure is its own error.
    fn pump(&mut self, deadline_ns: u64) -> Result<Option<Status>, NetError> {
        match self.k.channel_read(self.socket.h) {
            Ok(m) => Ok(self.take(m)),
            Err(Error::ShouldWait) => self
                .k
                .wait_one(self.socket.h, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns)
                .map(|_| None)
                .map_err(NetError::from_error),
            Err(e) => {
                if e == Error::PeerClosed {
                    self.state.set_gone();
                }
                Err(NetError::from_error(e))
            }
        }
    }

    /// Sorts a message read outside a request: an event, or a reply nobody waits for, which is
    /// discarded and its status returned.
    fn take(&mut self, m: Message) -> Option<Status> {
        match Header::decode(&m.bytes) {
            Ok(h) if h.txid == 0 => {
                Self::event(&self.k, &self.state, &mut self.inbox, h, m);
                None
            }
            other => {
                m.handles.iter().for_each(|&x| self.k.close(x));
                other.ok().map(|h| h.status)
            }
        }
    }

    /// Reads every queued message without waiting. Returns whether the control channel still
    /// stands (`false` once `netd` closed it, which marks it gone, or it cannot be read).
    fn drain(&mut self) -> bool {
        loop {
            match self.k.channel_read(self.socket.h) {
                Ok(m) => {
                    self.take(m);
                }
                Err(Error::ShouldWait) => return true,
                Err(e) => {
                    if e == Error::PeerClosed {
                        self.state.set_gone();
                    }
                    return false;
                }
            }
        }
    }

    /// What ended a stream with no error of its own: the `Error` event drained from the
    /// control channel, else `Reset` if the control channel could not be read (`netd` gone,
    /// or a passing error such as `NoMemory`, which ends this socket's answer as a reset
    /// though only `PeerClosed` marks `netd` gone for the others), else `None` (a clean end).
    fn end_verdict(&mut self) -> Option<NetError> {
        let stands = self.drain();
        if let Some(kind) = self.state.error() {
            Some(NetError::from_kind(kind))
        } else if !stands {
            Some(NetError::Reset)
        } else {
            None
        }
    }

    /// Sends the request `msg` with `handles` (consumed) and waits for its reply, sorting
    /// events into the state and the inbox meanwhile. A reply's handles are the caller's.
    fn request(
        &mut self,
        mut msg: Vec<u8>,
        handles: &[Handle],
        deadline_ns: u64,
    ) -> Result<Message, NetError> {
        let Control {
            k,
            socket,
            state,
            inbox,
            ..
        } = self;
        let result = call(k, socket.h, &mut msg, handles, deadline_ns, |h, m| {
            Self::event(k, state, inbox, h, m)
        });
        result.map_err(|f| {
            if f == Failure::Kernel(Error::PeerClosed) {
                state.set_gone();
            }
            f.into()
        })
    }

    /// A request answered by a bare status header.
    fn request_ok(
        &mut self,
        msg: Result<Vec<u8>, Status>,
        handles: &[Handle],
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let msg = match msg {
            Ok(msg) => msg,
            Err(status) => {
                handles.iter().for_each(|&x| self.k.close(x));
                return Err(NetError::from_status(status));
            }
        };
        let reply = self.request(msg, handles, deadline_ns)?;
        reply.handles.iter().for_each(|&x| self.k.close(x));
        Ok(())
    }

    fn local_addr(&mut self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        let msg = encode(SMALL, |b| LocalAddr.encode(b)).map_err(NetError::from_status)?;
        let reply = self.request(msg, &[], deadline_ns)?;
        reply.handles.iter().for_each(|&x| self.k.close(x));
        let a = LocalAddrReply::decode(&reply.bytes).map_err(NetError::from_status)?;
        Ok((a.addr, a.port))
    }

    fn peer_addr(&mut self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        let msg = encode(SMALL, |b| PeerAddr.encode(b)).map_err(NetError::from_status)?;
        let reply = self.request(msg, &[], deadline_ns)?;
        reply.handles.iter().for_each(|&x| self.k.close(x));
        let a = PeerAddrReply::decode(&reply.bytes).map_err(NetError::from_status)?;
        Ok((a.addr, a.port))
    }

    fn set_option(&mut self, option: Opt, value: u32, deadline_ns: u64) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| SetOption { option, value }.encode(b));
        self.request_ok(msg, &[], deadline_ns)
    }

    /// `Bind`, showing the listen grant `grant` if it holds one (spec §5.4). `netd` hands the
    /// grant back in its reply, `OK` or a refusal, and it is put back in `grant`; a `Bind` that
    /// could not be sent leaves it there untouched. Only a `Bind` sent and never answered (the
    /// deadline, or `netd` gone) leaves `grant` empty: the handle went with the request.
    fn bind(
        &mut self,
        addr: Ipv4,
        port: u16,
        grant: &mut Option<Handle>,
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let mut msg =
            encode(SMALL, |b| Bind { addr, port }.encode(b)).map_err(NetError::from_status)?;
        let Control {
            k,
            socket,
            state,
            inbox,
            ..
        } = self;
        let gone = |f: Failure| {
            if f == Failure::Kernel(Error::PeerClosed) {
                state.set_gone();
            }
            NetError::from(f)
        };
        let shown: Vec<Handle> = grant.iter().copied().collect();
        let txid = send(k, socket.h, &mut msg, &shown).map_err(gone)?;
        let sent = grant.take().is_some();
        let (status, reply) = await_reply(k, socket.h, txid, deadline_ns, |h, m| {
            Self::event(k, state, inbox, h, m)
        })
        .map_err(gone)?;
        let mut back = reply.handles.into_iter();
        if sent {
            *grant = back.next();
        }
        back.for_each(|x| k.close(x));
        if status == OK {
            Ok(())
        } else {
            Err(NetError::from_status(status))
        }
    }
}

/// Opens a socket of `kind` on `net`.
fn open<K: Kernel>(net: &Net<K>, kind: Kind, deadline_ns: u64) -> Result<Control<K>, NetError> {
    let ch = net.socket(kind, deadline_ns)?;
    Ok(Control::new(net.k.clone(), ch))
}

/// The client's halves of a TCP socket's two one-way streams, and the far ends for `netd`.
struct Streams {
    /// The receive stream's read end (the client keeps it).
    rx: Handle,
    /// The send stream's write end (the client keeps it).
    tx: Handle,
    /// The receive stream's write end (for `netd`).
    rx_far: Handle,
    /// The send stream's read end (for `netd`).
    tx_far: Handle,
}

impl Streams {
    /// Creates both streams. A one-way stream's ends already carry exactly one direction's
    /// rights (`STREAM_WRITE_END_RIGHTS`, `STREAM_READ_END_RIGHTS`), which is what `netd`
    /// checks: nothing to narrow.
    fn create<K: Kernel>(k: &K) -> Result<Streams, NetError> {
        let (rx_far, rx) = k.stream_create_one_way().map_err(NetError::from_error)?;
        let (tx, tx_far) = match k.stream_create_one_way() {
            Ok(ends) => ends,
            Err(e) => {
                k.close(rx_far);
                k.close(rx);
                return Err(NetError::from_error(e));
            }
        };
        Ok(Streams {
            rx,
            tx,
            rx_far,
            tx_far,
        })
    }
}

/// Reads what arrived on the receive stream `rx` ([`TcpStream::read`]).
fn read_stream<K: Kernel>(
    control: &mut Control<K>,
    rx: Handle,
    buf: &mut [u8],
    deadline_ns: u64,
) -> Result<usize, NetError> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        match control.k.stream_read(rx, buf) {
            Ok(n) => return Ok(n),
            Err(Error::ShouldWait) => {
                control
                    .k
                    .wait_one(rx, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns)
                    .map_err(NetError::from_error)?;
            }
            Err(Error::PeerClosed) => {
                return match control.end_verdict() {
                    Some(e) => Err(e),
                    None => Ok(0),
                };
            }
            Err(e) => return Err(NetError::from_error(e)),
        }
    }
}

/// Writes some of `bytes` to the send stream `tx` ([`TcpStream::write`]); `verdict` is why
/// `netd` no longer reads it.
fn write_stream<K: Kernel>(
    tx: Option<&Owned<K>>,
    bytes: &[u8],
    deadline_ns: u64,
    verdict: impl FnOnce() -> NetError,
) -> Result<usize, NetError> {
    let Some(tx) = tx else {
        return Err(NetError::Closed);
    };
    if bytes.is_empty() {
        return Ok(0);
    }
    loop {
        match tx.k.stream_write(tx.h, bytes) {
            Ok(n) => return Ok(n),
            Err(Error::ShouldWait) => {
                tx.k.wait_one(tx.h, SIG_WRITABLE | SIG_PEER_CLOSED, deadline_ns)
                    .map_err(NetError::from_error)?;
            }
            Err(Error::PeerClosed) => return Err(verdict()),
            Err(e) => return Err(NetError::from_error(e)),
        }
    }
}

/// A TCP connection: its control channel and the client's ends of its two one-way streams.
///
/// Dropped in this order: the ends, then the control channel, so that `netd` sends what was
/// written, then FIN.
pub struct TcpStream<K: Kernel> {
    /// The receive stream's read end.
    pub(crate) rx: Owned<K>,
    /// The send stream's write end; `None` once the write side is shut down.
    pub(crate) tx: Option<Owned<K>>,
    pub(crate) control: Control<K>,
}

impl<K: Kernel> TcpStream<K> {
    /// The connection of `control`, over the client's ends `rx` and `tx` (taken over).
    fn new(control: Control<K>, rx: Handle, tx: Handle) -> TcpStream<K> {
        let own = |h| Owned {
            k: control.k.clone(),
            h,
        };
        TcpStream {
            rx: own(rx),
            tx: Some(own(tx)),
            control,
        }
    }

    /// Connects to `addr:port`, waiting until `deadline_ns` for the handshake to end
    /// (`Connected`, or an `Error` event's error).
    pub fn connect(
        net: &Net<K>,
        addr: Ipv4,
        port: u16,
        deadline_ns: u64,
    ) -> Result<TcpStream<K>, NetError> {
        let control = open(net, Kind::TcpStream, deadline_ns)?;
        let streams = Streams::create(&control.k)?;
        let mut stream = TcpStream::new(control, streams.rx, streams.tx);
        // From here on dropping `stream` closes the client's ends.
        let msg = encode(SMALL, |b| Connect { addr, port }.encode(b));
        stream
            .control
            .request_ok(msg, &[streams.rx_far, streams.tx_far], deadline_ns)?;
        loop {
            if let Some(kind) = stream.control.state.error() {
                return Err(NetError::from_kind(kind));
            }
            if stream.control.state.is_connected() {
                return Ok(stream);
            }
            stream.control.pump(deadline_ns)?;
        }
    }

    /// The socket's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.state
    }

    /// Reads what arrived into `buf`, waiting on the receive stream alone until
    /// `deadline_ns`. `Ok(0)` is a clean end (the peer's FIN); an `Error` event or `netd`
    /// gone is its error (spec §5.3).
    pub fn read(&mut self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, NetError> {
        read_stream(&mut self.control, self.rx.h, buf, deadline_ns)
    }

    /// Writes some of `bytes` (how many is returned), waiting on the send stream alone until
    /// `deadline_ns` for room. A send stream `netd` no longer reads is the `Error` event's
    /// error, `Reset` if `netd` is gone, else [`NetError::Closed`].
    pub fn write(&mut self, bytes: &[u8], deadline_ns: u64) -> Result<usize, NetError> {
        let TcpStream { control, tx, .. } = self;
        write_stream(tx.as_ref(), bytes, deadline_ns, || {
            control.end_verdict().unwrap_or(NetError::Closed)
        })
    }

    /// Shuts down reading, writing or both (`net::SHUT_*`). Shutting down writing also closes
    /// the send stream's write end here, so `netd` sends FIN once it has drained the stream.
    pub fn shutdown(&mut self, how: u8, deadline_ns: u64) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| net::Shutdown { how }.encode(b));
        self.control.request_ok(msg, &[], deadline_ns)?;
        if how & net::SHUT_WRITE != 0 {
            self.tx = None;
        }
        Ok(())
    }

    /// The connection's two directions, for a thread each (module docs). An option is set and
    /// an address asked for before the split.
    pub fn split(self) -> (TcpReceiver<K>, TcpSender<K>) {
        let TcpStream { rx, tx, control } = self;
        let sender = TcpSender {
            tx,
            state: control.state.clone(),
            _socket: control.socket.clone(),
        };
        (TcpReceiver { rx, control }, sender)
    }

    /// The connection's own address and port.
    pub fn local_addr(&mut self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.local_addr(deadline_ns)
    }

    /// The peer's address and port.
    pub fn peer_addr(&mut self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.peer_addr(deadline_ns)
    }

    /// Sets one of the connection's options.
    pub fn set_option(
        &mut self,
        option: Opt,
        value: u32,
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        self.control.set_option(option, value, deadline_ns)
    }
}

/// The receiving direction of a split connection ([`TcpStream::split`]).
pub struct TcpReceiver<K: Kernel> {
    rx: Owned<K>,
    control: Control<K>,
}

impl<K: Kernel> TcpReceiver<K> {
    /// As [`TcpStream::read`].
    pub fn read(&mut self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, NetError> {
        read_stream(&mut self.control, self.rx.h, buf, deadline_ns)
    }
}

/// The sending direction of a split connection ([`TcpStream::split`]). Dropped, it ends its
/// direction as [`shutdown`](Self::shutdown) does.
pub struct TcpSender<K: Kernel> {
    tx: Option<Owned<K>>,
    state: Arc<ErrorState>,
    /// Keeps the socket open while only the sender is left; dropped after `tx`.
    _socket: Arc<Owned<K>>,
}

impl<K: Kernel> TcpSender<K> {
    /// As [`TcpStream::write`], but why `netd` no longer reads is known here only once the
    /// receiver has met the end; until then it is [`NetError::Closed`].
    pub fn write(&mut self, bytes: &[u8], deadline_ns: u64) -> Result<usize, NetError> {
        let state = &self.state;
        write_stream(self.tx.as_ref(), bytes, deadline_ns, || {
            match state.error() {
                Some(kind) => NetError::from_kind(kind),
                None if state.netd_gone() => NetError::Reset,
                None => NetError::Closed,
            }
        })
    }

    /// Ends this direction: `netd` sends what was written, then FIN. The other goes on.
    pub fn shutdown(&mut self) {
        self.tx = None;
    }
}

/// A TCP listener.
pub struct TcpListener<K: Kernel> {
    control: Control<K>,
}

impl<K: Kernel> TcpListener<K> {
    /// Opens a listener bound to `addr:port` (port 0: an ephemeral one). `grant`, if it holds
    /// one, is a listen grant for TCP and `port` (a service's start handle `net_listen`, or
    /// one `privd` handed a tool), needed for 0.0.0.0 or an interface's address: it is shown to
    /// `netd` in `Bind` and handed back, so the caller holds it again afterwards, on success
    /// and on failure alike, to listen again later. Only a `Bind` `netd` never answered (the
    /// deadline, `netd` gone) leaves `grant` empty, the handle gone with it. The listener
    /// keeps what the grant allowed for its life, whatever becomes of the grant.
    pub fn bind(
        net: &Net<K>,
        addr: Ipv4,
        port: u16,
        grant: &mut Option<Handle>,
        deadline_ns: u64,
    ) -> Result<TcpListener<K>, NetError> {
        let mut control = open(net, Kind::TcpListener, deadline_ns)?;
        control.bind(addr, port, grant, deadline_ns)?;
        Ok(TcpListener { control })
    }

    /// Starts listening, with up to [`backlog`]`(asked)` connections waiting.
    pub fn listen(&mut self, asked: u32, deadline_ns: u64) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| {
            Listen {
                backlog: backlog(asked),
            }
            .encode(b)
        });
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// Accepts the next connection, waiting until `deadline_ns`: the new socket's objects are
    /// created here and handed to `netd`. If the wait runs out, `netd` still holds the request;
    /// the client's ends are closed, so `netd` finds them gone and drops it. Once `netd` is
    /// gone (before the request or while it waits) it is [`NetError::Reset`], and stays so: a
    /// restarted `netd` knows neither this listener nor the grant that allowed it, so a
    /// service exits and is started again with fresh grants (ruling R6, [`crate::grant_gone`]).
    pub fn accept(&mut self, deadline_ns: u64) -> Result<(TcpStream<K>, (Ipv4, u16)), NetError> {
        let k = self.control.k.clone();
        let (client, server) = k.channel_create().map_err(NetError::from_error)?;
        let streams = match Streams::create(&k) {
            Ok(s) => s,
            Err(e) => {
                k.close(client);
                k.close(server);
                return Err(e);
            }
        };
        let stream = TcpStream::new(Control::new(k.clone(), client), streams.rx, streams.tx);
        let msg = encode(SMALL, |b| Accept.encode(b)).map_err(NetError::from_status);
        let msg = match msg {
            Ok(m) => m,
            Err(e) => {
                [server, streams.rx_far, streams.tx_far]
                    .iter()
                    .for_each(|&x| k.close(x));
                return Err(e);
            }
        };
        let reply =
            self.control
                .request(msg, &[server, streams.rx_far, streams.tx_far], deadline_ns)?;
        reply.handles.iter().for_each(|&x| k.close(x));
        let peer = Accepted::decode(&reply.bytes).map_err(NetError::from_status)?;
        stream.control.state.set_connected();
        Ok((stream, (peer.addr, peer.port)))
    }

    /// The listener's own address and port.
    pub fn local_addr(&mut self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.local_addr(deadline_ns)
    }

    /// The listener's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.state
    }
}

/// The request that sends one datagram.
fn encode_send_to(addr: Ipv4, port: u16, bytes: &[u8]) -> Result<Vec<u8>, Status> {
    let req = SendTo {
        addr,
        port,
        bytes: bytes.to_vec(),
    };
    encode(HEADER_LEN + 10 + bytes.len(), |b| req.encode(b))
}

/// A UDP socket: datagrams travel as messages on its control channel.
pub struct UdpSocket<K: Kernel> {
    control: Control<K>,
}

impl<K: Kernel> UdpSocket<K> {
    /// Opens a UDP socket bound to `addr:port` (port 0: an ephemeral one). `grant`, if it
    /// holds one, is a listen grant for UDP and `port`, shown and handed back as for
    /// [`TcpListener::bind`]: needed for 0.0.0.0 or an interface's address with a fixed port,
    /// and it lets datagrams in from any sender (without one, only from peers sent to).
    pub fn bind(
        net: &Net<K>,
        addr: Ipv4,
        port: u16,
        grant: &mut Option<Handle>,
        deadline_ns: u64,
    ) -> Result<UdpSocket<K>, NetError> {
        let mut control = open(net, Kind::Udp, deadline_ns)?;
        control.bind(addr, port, grant, deadline_ns)?;
        Ok(UdpSocket { control })
    }

    /// Sends one datagram (at most `net::MAX_DATAGRAM` bytes) to `addr:port`.
    pub fn send_to(
        &mut self,
        addr: Ipv4,
        port: u16,
        bytes: &[u8],
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let msg = encode_send_to(addr, port, bytes);
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// The next datagram, waiting until `deadline_ns`. An `Error` event (e.g. `Unreachable`)
    /// is returned once no datagram is waiting. With a deadline already past (0 included) it
    /// never blocks: a datagram or event already queued, else [`NetError::Deadline`].
    pub fn recv_from(&mut self, deadline_ns: u64) -> Result<Datagram, NetError> {
        loop {
            while let Some(inbound) = self.control.inbox.pop() {
                if let Inbound::Datagram(d) = inbound {
                    return Ok(d);
                }
            }
            if let Some(kind) = self.control.state.error() {
                return Err(NetError::from_kind(kind));
            }
            self.control.pump(deadline_ns)?;
        }
    }

    /// The socket's control channel, for a caller's port loop to wait on (`SIG_READABLE`,
    /// `SIG_PEER_CLOSED`); never to read, close or send on: only the socket's own calls read
    /// it, so a message is never taken from under them. A request made on the socket
    /// (`send_to`, `connect`, ...) may read a datagram into the socket's inbox while it waits
    /// for its reply, leaving no new signal behind, so a port loop calls
    /// [`recv_from`](Self::recv_from) with a past deadline after every request it makes on the
    /// socket, as well as when the channel is readable.
    pub fn handle(&self) -> Handle {
        self.control.socket.h
    }

    /// Narrows the socket to the one peer `addr:port`.
    pub fn connect(&mut self, addr: Ipv4, port: u16, deadline_ns: u64) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| Connect { addr, port }.encode(b));
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// The socket's two directions, for a thread each (module docs). An option is set, an
    /// address asked for and a peer connected to before the split.
    pub fn split(self) -> (UdpReceiver<K>, UdpSender<K>) {
        let sender = UdpSender {
            socket: self.control.socket.clone(),
        };
        (
            UdpReceiver {
                control: self.control,
            },
            sender,
        )
    }

    /// The socket's own address and port.
    pub fn local_addr(&mut self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.local_addr(deadline_ns)
    }

    /// The connected peer's address and port.
    pub fn peer_addr(&mut self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.peer_addr(deadline_ns)
    }

    /// Sets one of the socket's options.
    pub fn set_option(
        &mut self,
        option: Opt,
        value: u32,
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        self.control.set_option(option, value, deadline_ns)
    }

    /// The socket's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.state
    }
}

/// The receiving direction of a split UDP socket ([`UdpSocket::split`]).
pub struct UdpReceiver<K: Kernel> {
    control: Control<K>,
}

impl<K: Kernel> UdpReceiver<K> {
    /// As [`UdpSocket::recv_from`]. A datagram of the sender's that `netd` refused is an error
    /// here too, once, after which the socket goes on: e.g. [`NetError::Unreachable`] (no
    /// route) or [`NetError::Busy`] (its buffer was full, and the datagram is lost).
    pub fn recv_from(&mut self, deadline_ns: u64) -> Result<Datagram, NetError> {
        loop {
            while let Some(inbound) = self.control.inbox.pop() {
                if let Inbound::Datagram(d) = inbound {
                    return Ok(d);
                }
            }
            if let Some(kind) = self.control.state.error() {
                return Err(NetError::from_kind(kind));
            }
            if let Some(status) = self.control.pump(deadline_ns)?
                && status != OK
            {
                return Err(NetError::from_status(status));
            }
        }
    }
}

/// The sending direction of a split UDP socket ([`UdpSocket::split`]).
pub struct UdpSender<K: Kernel> {
    socket: Arc<Owned<K>>,
}

impl<K: Kernel> UdpSender<K> {
    /// Hands `netd` one datagram (at most `net::MAX_DATAGRAM` bytes) for `addr:port`, waiting
    /// until `deadline_ns` for room in the control channel. If `netd` refuses it, the receiver
    /// is told ([`UdpReceiver::recv_from`]).
    ///
    /// The receiver must go on reading. Every send leaves a reply for it; once those fill the
    /// channel `netd` stops taking requests, and when the channel is full that way too this
    /// waits until `deadline_ns`: for good with `WAIT_FOREVER`, and also after the receiver was
    /// dropped, since nobody reads then.
    pub fn send_to(
        &mut self,
        addr: Ipv4,
        port: u16,
        bytes: &[u8],
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let mut msg = encode_send_to(addr, port, bytes).map_err(NetError::from_status)?;
        let Owned { k, h } = &*self.socket;
        loop {
            match send(k, *h, &mut msg, &[]) {
                Ok(_) => return Ok(()),
                Err(Failure::Kernel(Error::ShouldWait)) => {
                    k.wait_one(*h, SIG_WRITABLE | SIG_PEER_CLOSED, deadline_ns)
                        .map_err(NetError::from_error)?;
                }
                Err(f) => return Err(f.into()),
            }
        }
    }
}

/// An ICMP echo socket (`ping`).
pub struct Echo<K: Kernel> {
    control: Control<K>,
}

impl<K: Kernel> Echo<K> {
    /// Opens an echo socket.
    pub fn open(net: &Net<K>, deadline_ns: u64) -> Result<Echo<K>, NetError> {
        Ok(Echo {
            control: open(net, Kind::Echo, deadline_ns)?,
        })
    }

    /// Sends an echo request to `addr` (at most `net::MAX_ECHO_PAYLOAD` bytes of payload).
    pub fn send(
        &mut self,
        addr: Ipv4,
        id: u16,
        seq: u16,
        payload: &[u8],
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let msg = encode(HEADER_LEN + 12 + payload.len(), |b| {
            net::Echo {
                addr,
                id,
                seq,
                payload: payload.to_vec(),
            }
            .encode(b)
        });
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// The next echo reply, waiting until `deadline_ns`. An `Error` event is returned once no
    /// reply is waiting.
    pub fn recv(&mut self, deadline_ns: u64) -> Result<EchoReply, NetError> {
        loop {
            while let Some(inbound) = self.control.inbox.pop() {
                if let Inbound::Echo(r) = inbound {
                    return Ok(r);
                }
            }
            if let Some(kind) = self.control.state.error() {
                return Err(NetError::from_kind(kind));
            }
            self.control.pump(deadline_ns)?;
        }
    }

    /// The socket's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.state
    }
}
