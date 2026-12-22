//! The sockets: a control channel each ([`Control`]), and for TCP two one-way streams.
//!
//! Every call that waits takes an absolute `deadline_ns` (as `wait_one`'s: 0 polls once,
//! `WAIT_FOREVER` never runs out); a wait that runs out is [`NetError::Deadline`]. Handles a
//! call hands `netd` are consumed: sent, or closed if they could not be. The one exception is
//! a listen grant shown in `Bind`, which `netd` hands back ([`TcpListener::bind`]).
//!
//! **Any number of threads** may use a socket at once, by reference: one may wait for a
//! datagram, a connection or bytes while others send, ask and shut down, and each keeps its
//! own deadline. How they share the control channel is in the `control` module.
//!
//! [`TcpStream::split`] and [`UdpSocket::split`] are the older way to use two threads, still
//! used by `nc`: a receiver and a sender, where only the receiver reads the control channel.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use sumi_abi::{Error, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE};
use sumi_proto::net::{
    self, Accept, Accepted, Connect, EchoReply, Ipv4, Kind, Listen, MAX_BACKLOG, Opt, SendTo,
};
use sumi_proto::{HEADER_LEN, OK, Status};

use crate::control::{Answered, Control, Held, Inbound, Inbox, KeptAccept, Owned, Wait};
use crate::{ErrorState, Failure, Handle, Kernel, Net, NetError, SMALL, close_all, encode, send};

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

/// Opens a socket of `kind` on `net`.
fn open<K: Kernel>(net: &Net<K>, kind: Kind, deadline_ns: u64) -> Result<Control<K>, NetError> {
    let h = net.socket(kind, deadline_ns)?;
    Ok(Control::new(Owned {
        k: net.k.clone(),
        h,
    }))
}

/// The client's halves of a TCP socket's two one-way streams, and the far ends for `netd`.
struct Streams<K: Kernel> {
    /// The receive stream's read end (the client keeps it).
    rx: Owned<K>,
    /// The send stream's write end (the client keeps it).
    tx: SendEnd<K>,
    /// The receive stream's write end, then the send stream's read end: for `netd`, and the
    /// caller's to send or close.
    far: [Handle; 2],
}

impl<K: Kernel> Streams<K> {
    /// Creates both streams. A one-way stream's ends already carry exactly one direction's
    /// rights (`STREAM_WRITE_END_RIGHTS`, `STREAM_READ_END_RIGHTS`), which is what `netd`
    /// checks: nothing to narrow.
    fn create(k: &K) -> Result<Streams<K>, NetError> {
        let (rx_far, rx) = k.stream_create_one_way().map_err(NetError::from_error)?;
        let rx = Owned {
            k: k.clone(),
            h: rx,
        };
        let (tx, tx_far) = match k.stream_create_one_way() {
            Ok(ends) => ends,
            Err(e) => {
                k.close(rx_far);
                return Err(NetError::from_error(e));
            }
        };
        Ok(Streams {
            rx,
            tx: SendEnd {
                k: k.clone(),
                h: tx,
                open: AtomicBool::new(true),
            },
            far: [rx_far, tx_far],
        })
    }
}

/// Takes bytes from the receive stream of `control`'s socket with `take` (`stream_read` or
/// `stream_peek`), waiting on the stream alone until `deadline_ns` for some.
fn receive<K: Kernel>(
    control: &Control<K>,
    rx: &Owned<K>,
    deadline_ns: u64,
    mut take: impl FnMut(&K, Handle) -> Result<usize, Error>,
) -> Result<usize, NetError> {
    loop {
        match take(&rx.k, rx.h) {
            Ok(n) => return Ok(n),
            Err(Error::ShouldWait) => {
                rx.k.wait_one(rx.h, SIG_READABLE | SIG_PEER_CLOSED, deadline_ns)
                    .map_err(NetError::from_error)?;
            }
            Err(Error::PeerClosed) => {
                return match control.end_verdict(deadline_ns)? {
                    Some(e) => Err(e),
                    None => Ok(0),
                };
            }
            Err(e) => return Err(NetError::from_error(e)),
        }
    }
}

/// The send stream's write end, which one thread may close while others write to it: that is
/// how a write that waits for room ends when its direction is shut down.
pub(crate) struct SendEnd<K: Kernel> {
    k: K,
    pub(crate) h: Handle,
    /// Cleared before `h` is closed, so that a write that finds its handle gone knows why. The
    /// kernel never gives a handle's value to another object, so it finds nothing else.
    open: AtomicBool,
}

impl<K: Kernel> SendEnd<K> {
    /// Closes the end, once.
    fn close(&self) {
        if self.open.swap(false, Ordering::AcqRel) {
            self.k.close(self.h);
        }
    }

    /// Writes some of `bytes`, waiting until `deadline_ns` for room; `verdict` is why `netd` no
    /// longer reads them. An end closed here, before the call or during it, is
    /// [`NetError::Closed`].
    fn write(
        &self,
        bytes: &[u8],
        deadline_ns: u64,
        verdict: impl FnOnce() -> NetError,
    ) -> Result<usize, NetError> {
        if !self.open.load(Ordering::Acquire) {
            return Err(NetError::Closed);
        }
        if bytes.is_empty() {
            return Ok(0);
        }
        let failed = |e| {
            if e == Error::BadHandle && !self.open.load(Ordering::Acquire) {
                NetError::Closed
            } else {
                NetError::from_error(e)
            }
        };
        loop {
            match self.k.stream_write(self.h, bytes) {
                Ok(n) => return Ok(n),
                Err(Error::ShouldWait) => {
                    self.k
                        .wait_one(self.h, SIG_WRITABLE | SIG_PEER_CLOSED, deadline_ns)
                        .map_err(failed)?;
                }
                Err(Error::PeerClosed) => return Err(verdict()),
                Err(e) => return Err(failed(e)),
            }
        }
    }
}

impl<K: Kernel> Drop for SendEnd<K> {
    fn drop(&mut self) {
        self.close();
    }
}

/// A TCP connection: its control channel and the client's ends of its two one-way streams.
///
/// Dropped in this order: the ends, then the control channel, so that `netd` sends what was
/// written, then FIN.
pub struct TcpStream<K: Kernel> {
    /// The receive stream's read end.
    pub(crate) rx: Owned<K>,
    /// The send stream's write end, closed once the write side is shut down.
    pub(crate) tx: SendEnd<K>,
    pub(crate) control: Control<K>,
    /// Whether [`take_error`](Self::take_error) has told why the connection ended.
    told: AtomicBool,
}

impl<K: Kernel> TcpStream<K> {
    /// The connection of `control`, over the client's ends `rx` and `tx`.
    fn new(control: Control<K>, rx: Owned<K>, tx: SendEnd<K>) -> TcpStream<K> {
        TcpStream {
            rx,
            tx,
            control,
            told: AtomicBool::new(false),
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
        let Streams { rx, tx, far } = Streams::create(&control.k)?;
        let stream = TcpStream::new(control, rx, tx);
        // From here on dropping `stream` closes the client's ends.
        let msg = encode(SMALL, |b| Connect { addr, port }.encode(b));
        let control = &stream.control;
        control.request_ok(msg, &far, deadline_ns)?;
        control.until(deadline_ns, |_| match control.errors.error() {
            Some(kind) => Some(Err(NetError::from_kind(kind))),
            None => control.errors.is_connected().then_some(Ok(())),
        })?;
        Ok(stream)
    }

    /// The socket's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.errors
    }

    /// Reads what arrived into `buf`, waiting on the receive stream alone until
    /// `deadline_ns`. `Ok(0)` is a clean end (the peer's FIN, or reading shut down here); an
    /// `Error` event or `netd` gone is its error (spec §5.3), at every later call too.
    pub fn read(&self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, NetError> {
        if buf.is_empty() {
            return Ok(0);
        }
        receive(&self.control, &self.rx, deadline_ns, |k, h| {
            k.stream_read(h, buf)
        })
    }

    /// As [`read`](Self::read), but the bytes stay: the next `read` or `peek` gets them again.
    pub fn peek(&self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, NetError> {
        if buf.is_empty() {
            return Ok(0);
        }
        receive(&self.control, &self.rx, deadline_ns, |k, h| {
            k.stream_peek(h, buf)
        })
    }

    /// Writes some of `bytes` (how many is returned), waiting on the send stream alone until
    /// `deadline_ns` for room. A send stream `netd` no longer reads is the `Error` event's
    /// error, `Reset` if `netd` is gone, else [`NetError::Closed`], as it is once writing is
    /// shut down here.
    pub fn write(&self, bytes: &[u8], deadline_ns: u64) -> Result<usize, NetError> {
        self.tx.write(bytes, deadline_ns, || {
            match self.control.end_verdict(deadline_ns) {
                Ok(Some(e)) | Err(e) => e,
                Ok(None) => NetError::Closed,
            }
        })
    }

    /// Shuts down reading, writing or both (`net::SHUT_*`). Shutting down writing closes the
    /// send stream's write end here, so `netd` sends FIN once it has drained the stream, and a
    /// `write` that waits for room in another thread ends with [`NetError::Closed`]. That
    /// comes first, so it is done even when the request to `netd` then fails.
    pub fn shutdown(&self, how: u8, deadline_ns: u64) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| net::Shutdown { how }.encode(b));
        if msg.is_ok() && how & net::SHUT_WRITE != 0 {
            self.tx.close();
        }
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// Why the connection ended, if it ended with an error (`netd` gone is
    /// [`NetError::Reset`]), without waiting. It is told once; `read` and `write` go on
    /// saying it.
    pub fn take_error(&self) -> Option<NetError> {
        self.control.poll();
        let errors = &self.control.errors;
        let error = match errors.error() {
            Some(kind) => NetError::from_kind(kind),
            None if errors.netd_gone() => NetError::Reset,
            None => return None,
        };
        // Relaxed: the flag alone decides which caller is told.
        (!self.told.swap(true, Ordering::Relaxed)).then_some(error)
    }

    /// The connection's two directions, for a thread each (module docs). An option is set and
    /// an address asked for before the split.
    pub fn split(self) -> (TcpReceiver<K>, TcpSender<K>) {
        let TcpStream {
            rx, tx, control, ..
        } = self;
        let control = Arc::new(control);
        let sender = TcpSender {
            tx,
            control: control.clone(),
        };
        (TcpReceiver { rx, control }, sender)
    }

    /// The connection's own address and port.
    pub fn local_addr(&self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.local_addr(deadline_ns)
    }

    /// The peer's address and port.
    pub fn peer_addr(&self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.peer_addr(deadline_ns)
    }

    /// Sets one of the connection's options.
    pub fn set_option(&self, option: Opt, value: u32, deadline_ns: u64) -> Result<(), NetError> {
        self.control.set_option(option, value, deadline_ns)
    }
}

/// The receiving direction of a split connection ([`TcpStream::split`]).
pub struct TcpReceiver<K: Kernel> {
    rx: Owned<K>,
    /// The socket closes with the last half: dropped after `rx`.
    control: Arc<Control<K>>,
}

impl<K: Kernel> TcpReceiver<K> {
    /// As [`TcpStream::read`].
    pub fn read(&mut self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, NetError> {
        if buf.is_empty() {
            return Ok(0);
        }
        receive(&self.control, &self.rx, deadline_ns, |k, h| {
            k.stream_read(h, buf)
        })
    }
}

/// The sending direction of a split connection ([`TcpStream::split`]). Dropped, it ends its
/// direction as [`shutdown`](Self::shutdown) does.
pub struct TcpSender<K: Kernel> {
    tx: SendEnd<K>,
    /// Keeps the socket open while only the sender is left; dropped after `tx`.
    control: Arc<Control<K>>,
}

impl<K: Kernel> TcpSender<K> {
    /// As [`TcpStream::write`], but why `netd` no longer reads is known here only once the
    /// receiver has met the end; until then it is [`NetError::Closed`].
    pub fn write(&mut self, bytes: &[u8], deadline_ns: u64) -> Result<usize, NetError> {
        let errors = &self.control.errors;
        self.tx.write(bytes, deadline_ns, || match errors.error() {
            Some(kind) => NetError::from_kind(kind),
            None if errors.netd_gone() => NetError::Reset,
            None => NetError::Closed,
        })
    }

    /// Ends this direction: `netd` sends what was written, then FIN. The other goes on.
    pub fn shutdown(&mut self) {
        self.tx.close();
    }
}

/// The most `Accept`s a listener has outstanding: what `netd` holds for one
/// (`MAX_BACKLOG`). It refuses more.
const ACCEPTS_MAX: usize = MAX_BACKLOG as usize;

/// A TCP listener.
///
/// **An `Accept` outlives a call that ran out of time.** The listener keeps every request
/// `netd` has not answered, with the objects made for its connection, and any thread in
/// [`accept`](Self::accept) takes any answer. So a connection that comes as a deadline passes
/// is the next call's, and polling with a past deadline works. A thread sends a request only
/// while fewer are outstanding than threads wait, and never more than `netd` holds. A listener
/// nobody waits on any more may so keep a request for each thread that waited at once (a
/// channel, two streams and one of the app's sockets each) until it is dropped.
pub struct TcpListener<K: Kernel> {
    control: Control<K>,
}

impl<K: Kernel> TcpListener<K> {
    /// Opens a listener bound to `addr:port` (port 0: an ephemeral one). `grant`, if it holds
    /// one, is a listen grant for TCP and `port` (a service's start handle `net_listen`, or
    /// one `privd` handed a tool), needed for 0.0.0.0 or an interface's address: it is shown to
    /// `netd` in `Bind` and handed back, so the caller holds it again afterwards, on success
    /// and on failure alike, to listen again later. `grant` is left empty, the handle gone,
    /// only if the answer to the `Bind` was never read: the deadline passed, `netd` went away,
    /// or the program had no room for the answer (its memory or its handle table was full) in
    /// about 10 s of trying. The listener keeps what the grant allowed for its life, whatever
    /// becomes of the grant.
    pub fn bind(
        net: &Net<K>,
        addr: Ipv4,
        port: u16,
        grant: &mut Option<Handle>,
        deadline_ns: u64,
    ) -> Result<TcpListener<K>, NetError> {
        let control = open(net, Kind::TcpListener, deadline_ns)?;
        control.bind(addr, port, grant, deadline_ns)?;
        Ok(TcpListener { control })
    }

    /// Starts listening, with up to [`backlog`]`(asked)` connections waiting.
    pub fn listen(&self, asked: u32, deadline_ns: u64) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| {
            Listen {
                backlog: backlog(asked),
            }
            .encode(b)
        });
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// Accepts the next connection, waiting until `deadline_ns`: the new socket's objects are
    /// created here and handed to `netd`. If the wait runs out the request stays, for the
    /// next call or another thread's (the type's docs). A refused request's error goes to
    /// whichever call takes the answer. Once `netd` is gone (before the request or while it
    /// waits) it is [`NetError::Reset`], and stays so: a restarted `netd` knows neither this
    /// listener nor the grant that allowed it, so a service exits and is started again with
    /// fresh grants (ruling R6, [`crate::grant_gone`]).
    pub fn accept(&self, deadline_ns: u64) -> Result<(TcpStream<K>, (Ipv4, u16)), NetError> {
        let mut state = self.control.enter();
        state.accepting += 1;
        let answered = self.answered(&mut state, deadline_ns);
        state.accepting -= 1;
        drop(state);

        let (kept, (status, reply)) = answered?;
        if status != OK {
            return Err(NetError::from_status(status));
        }
        let peer = Accepted::decode(&reply).map_err(NetError::from_status)?;
        let stream = TcpStream::new(Control::new(kept.control), kept.rx, kept.tx);
        stream.control.errors.set_connected();
        Ok((stream, (peer.addr, peer.port)))
    }

    /// Waits until `deadline_ns` for an answered `Accept`, sending one when there are too few.
    fn answered(&self, state: &mut Held<'_, K>, deadline_ns: u64) -> Result<Answered<K>, NetError> {
        let mut wait = Wait::until(deadline_ns);
        loop {
            if let Some(answered) = state.take_answered() {
                return Ok(answered);
            }
            // Looked at again after every wake: when another thread has taken a connection,
            // one request fewer is outstanding.
            let few = state.accepts.len() < state.accepting.min(ACCEPTS_MAX);
            if few && !wait.spent() && !self.ask(state)? {
                state.next_or_room(&mut wait)?;
            } else {
                state.next(&mut wait)?;
            }
        }
    }

    /// Sends an `Accept` with a new socket's objects, and keeps it; `false` if the channel has
    /// no room for it now. It does not wait, so that what the caller counted still holds.
    fn ask(&self, state: &mut Held<'_, K>) -> Result<bool, NetError> {
        let k = &self.control.k;
        let mut msg = encode(SMALL, |b| Accept.encode(b)).map_err(NetError::from_status)?;
        let (client, server) = k.channel_create().map_err(NetError::from_error)?;
        let control = Owned {
            k: k.clone(),
            h: client,
        };
        let Streams { rx, tx, far } = match Streams::create(k) {
            Ok(streams) => streams,
            Err(e) => {
                k.close(server);
                return Err(e);
            }
        };
        let handles = [server, far[0], far[1]];
        match self.control.write(&mut msg, &handles) {
            Ok(Some(txid)) => {
                state.accepts.push(KeptAccept {
                    txid,
                    rx,
                    tx,
                    control,
                    answer: None,
                });
                Ok(true)
            }
            Ok(None) => {
                close_all(k, &handles);
                Ok(false)
            }
            Err(e) => {
                close_all(k, &handles);
                Err(e)
            }
        }
    }

    /// Whether `netd` is gone, as far as a call has found out: then [`accept`](Self::accept)
    /// never succeeds again.
    pub fn netd_gone(&self) -> bool {
        self.control.errors.netd_gone()
    }

    /// The listener's own address and port.
    pub fn local_addr(&self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.local_addr(deadline_ns)
    }

    /// Sets one of the listener's options. `netd` gives them to each connection as it is
    /// accepted.
    pub fn set_option(&self, option: Opt, value: u32, deadline_ns: u64) -> Result<(), NetError> {
        self.control.set_option(option, value, deadline_ns)
    }

    /// The listener's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.errors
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
    /// Whether [`take_error`](Self::take_error) has told that `netd` is gone.
    gone_told: AtomicBool,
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
        let control = open(net, Kind::Udp, deadline_ns)?;
        control.bind(addr, port, grant, deadline_ns)?;
        Ok(UdpSocket {
            control,
            gone_told: AtomicBool::new(false),
        })
    }

    /// Sends one datagram (at most `net::MAX_DATAGRAM` bytes) to `addr:port`, and waits for
    /// `netd` to say that it took it. After [`NetError::Deadline`] it is not known whether it
    /// did.
    pub fn send_to(
        &self,
        addr: Ipv4,
        port: u16,
        bytes: &[u8],
        deadline_ns: u64,
    ) -> Result<(), NetError> {
        let msg = encode_send_to(addr, port, bytes);
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// The next datagram, waiting until `deadline_ns`. An `Error` event (e.g. `Unreachable`)
    /// is returned once no datagram is waiting, to one call, and the socket goes on. Once
    /// `netd` is gone every call is [`NetError::Reset`]. With a deadline already past (0
    /// included) it never blocks: a datagram or event already queued, else
    /// [`NetError::Deadline`].
    pub fn recv_from(&self, deadline_ns: u64) -> Result<Datagram, NetError> {
        self.datagram(deadline_ns, Inbox::pop_datagram)
    }

    /// As [`recv_from`](Self::recv_from), but the datagram stays: the next call gets it again.
    pub fn peek_from(&self, deadline_ns: u64) -> Result<Datagram, NetError> {
        self.datagram(deadline_ns, |inbox| inbox.peek_datagram())
    }

    /// Waits until `deadline_ns` for what `take` finds in the inbox, or an error to tell.
    fn datagram(
        &self,
        deadline_ns: u64,
        take: fn(&mut Inbox) -> Option<Datagram>,
    ) -> Result<Datagram, NetError> {
        self.control.until(deadline_ns, |state| {
            if let Some(d) = take(&mut state.inbox) {
                return Some(Ok(d));
            }
            let kind = self.control.errors.take_error()?;
            Some(Err(NetError::from_kind(kind)))
        })
    }

    /// The error of an `Error` event no call has told yet, without waiting; or, once,
    /// [`NetError::Reset`] if `netd` is gone. Datagrams wait on.
    pub fn take_error(&self) -> Option<NetError> {
        self.control.poll();
        let errors = &self.control.errors;
        if let Some(kind) = errors.take_error() {
            return Some(NetError::from_kind(kind));
        }
        // Relaxed: the flag alone decides which caller is told.
        (errors.netd_gone() && !self.gone_told.swap(true, Ordering::Relaxed))
            .then_some(NetError::Reset)
    }

    /// The socket's control channel, for a caller's port loop to wait on (`SIG_READABLE`,
    /// `SIG_PEER_CLOSED`); never to read, close or send on: only the socket's own calls read
    /// it, so a message is never taken from under them. Any other call on the socket
    /// (`send_to`, `connect`, `take_error`, ..., by any thread) may read a datagram into the
    /// socket's inbox, leaving no new signal behind, so a port loop calls
    /// [`recv_from`](Self::recv_from) with a past deadline after every such call, as well as
    /// when the channel is readable.
    pub fn handle(&self) -> Handle {
        self.control.socket.h
    }

    /// Narrows the socket to the one peer `addr:port`.
    pub fn connect(&self, addr: Ipv4, port: u16, deadline_ns: u64) -> Result<(), NetError> {
        let msg = encode(SMALL, |b| Connect { addr, port }.encode(b));
        self.control.request_ok(msg, &[], deadline_ns)
    }

    /// The socket's two directions, for a thread each (module docs). An option is set, an
    /// address asked for and a peer connected to before the split.
    pub fn split(self) -> (UdpReceiver<K>, UdpSender<K>) {
        let control = Arc::new(self.control);
        let sender = UdpSender {
            control: control.clone(),
        };
        (UdpReceiver { control }, sender)
    }

    /// The socket's own address and port.
    pub fn local_addr(&self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.local_addr(deadline_ns)
    }

    /// The connected peer's address and port.
    pub fn peer_addr(&self, deadline_ns: u64) -> Result<(Ipv4, u16), NetError> {
        self.control.peer_addr(deadline_ns)
    }

    /// Sets one of the socket's options.
    pub fn set_option(&self, option: Opt, value: u32, deadline_ns: u64) -> Result<(), NetError> {
        self.control.set_option(option, value, deadline_ns)
    }

    /// The socket's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.errors
    }
}

/// The receiving direction of a split UDP socket ([`UdpSocket::split`]).
pub struct UdpReceiver<K: Kernel> {
    control: Arc<Control<K>>,
}

impl<K: Kernel> UdpReceiver<K> {
    /// As [`UdpSocket::recv_from`]. A datagram of the sender's that `netd` refused is an error
    /// here too, once, after which the socket goes on: e.g. [`NetError::Unreachable`] (no
    /// route) or [`NetError::Busy`] (its buffer was full, and the datagram is lost).
    pub fn recv_from(&mut self, deadline_ns: u64) -> Result<Datagram, NetError> {
        let errors = &self.control.errors;
        self.control.until(deadline_ns, |state| {
            if let Some(d) = state.inbox.pop_datagram() {
                return Some(Ok(d));
            }
            if let Some(kind) = errors.take_error() {
                return Some(Err(NetError::from_kind(kind)));
            }
            let status = state.refused.take()?;
            Some(Err(NetError::from_status(status)))
        })
    }
}

/// The sending direction of a split UDP socket ([`UdpSocket::split`]).
pub struct UdpSender<K: Kernel> {
    control: Arc<Control<K>>,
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
        let Owned { k, h } = &self.control.socket;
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
        &self,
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
    /// reply is waiting, at every later call too.
    pub fn recv(&self, deadline_ns: u64) -> Result<EchoReply, NetError> {
        self.control.until(deadline_ns, |state| {
            while let Some(inbound) = state.inbox.pop() {
                if let Inbound::Echo(r) = inbound {
                    return Some(Ok(r));
                }
            }
            let kind = self.control.errors.error()?;
            Some(Err(NetError::from_kind(kind)))
        })
    }

    /// The socket's error state.
    pub fn state(&self) -> &Arc<ErrorState> {
        &self.control.errors
    }
}
