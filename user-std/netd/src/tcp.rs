//! TCP in `netd` (phase 11 spec §5.3; invariants NET4, NET6): a connection's pump between its
//! smoltcp socket and the client's two one-way streams, and a listener's smoltcp sockets.
//!
//! **A connection** ([`Conn`]) holds the write end of the client's receive stream (`rx`) and
//! the read end of its send stream (`tx`), both checked by [`crate::ends`] before they were
//! kept. Each turn [`Conn::pump`]:
//! - moves what smoltcp received into `rx` while the stream takes bytes. On `ShouldWait` it
//!   stops reading the socket and asks for `rx`'s `WRITABLE`: smoltcp's receive buffer fills
//!   and the window it advertises closes, so a client that never reads holds only its own
//!   connection back, never the loop (NET6). Once the peer's FIN came and every byte is in the
//!   ring, `rx` is closed: the client reads end of input;
//! - keeps what the client has not read yet when the connection ends cleanly: a socket CLOSED
//!   by LAST-ACK still holds its received bytes and the peer's FIN, read on as before; one in
//!   TIME-WAIT has them moved out of smoltcp into the connection's `tail`, because smoltcp's
//!   reset at TIME-WAIT's end empties its buffer. The client reads every byte, then end of
//!   input, and no `Error`. The tail **replaces** smoltcp's buffers, never adds to them
//!   (NET6): it is allocated to exactly the bytes moved (at most the receive buffer), and the
//!   smoltcp socket is removed from its set at once, freeing its buffers; the connection's
//!   charge stays, unchanged, until the tail is delivered and `rx` closed, or the client
//!   stops reading ([`Conn::detached`], [`Conn::pump_tail`]). Removing the socket gives up
//!   TIME-WAIT's duties: a FIN the peer sends again (its last ACK lost) finds no socket and
//!   gets an RST, which is accepted;
//! - moves what the client wrote from `tx` into smoltcp while it has room. On `ShouldWait` it
//!   asks for `tx`'s `READABLE`; when smoltcp is full it waits for the peer's ACKs instead
//!   (frames bring the next turn). Once the client closed its write end and the ring is
//!   drained, smoltcp sends FIN;
//! - reports how the connection ended ([`Outcome`]): a reset, a refusal or a timeout is for
//!   `crate::sockets` to queue as an `Error` event before the ends close.
//!
//! **Telling the endings apart.** smoltcp closes a socket the same way for a peer's RST and
//! for its own timeout. A connection that ends while its SYN is unanswered is `TimedOut` once
//! [`CONNECT_TIMEOUT_NS`] has passed since the connect, `Refused` before (the peer answered
//! RST); one that ends later is `Reset` unless the peer's FIN came (smoltcp still holds it, or
//! it was seen: [`Conn::fin_seen`]) and `netd` sent its own: a reset empties smoltcp's buffer
//! and forgets the FIN, so a CLOSED socket with neither was reset or timed out. An RST that
//! comes after both FINs (in LAST-ACK, CLOSING or TIME-WAIT) leaves smoltcp's FIN in place,
//! so that connection counts as ended cleanly (`Finished`), the bytes before the FIN still
//! delivered: accepted, as both sides had already said they were done. A LAST-ACK that times
//! out (the peer never ACKs `netd`'s FIN) is smoltcp's reset: the bytes the client had not
//! read are lost and the connection ends `Reset` (or `TimedOut`).
//!
//! **A listener** ([`Listener`]) keeps [`LISTEN_SPARES`] smoltcp sockets listening in each
//! interface it serves (`lo` for 127.0.0.0/8; both for 0.0.0.0 and for `net0`'s address, R7):
//! smoltcp has no accept queue, so a
//! listening socket that takes a SYN becomes that connection, and a spare takes the next SYN
//! meanwhile. Connections that reach `ESTABLISHED` wait in the listener's queue, at most its
//! backlog, for an `Accept`; with the queue full no spare is made and a further SYN finds no
//! listener (RST). A listening socket is made with the options its listener has then; the
//! accept gives the connection those the listener has by that time (buffer sizes are fixed
//! once it listens).
//!
//! Buffers ([`TCP_BUFFER`] each way by default, [`TCP_BUFFER_MIN`]–[`TCP_BUFFER_MAX`] by
//! `SetOption`) live in `netd`'s heap and are charged to the socket's app (`crate::limits`).

use std::collections::VecDeque;

use smoltcp::iface::{SocketHandle, SocketSet};
use smoltcp::socket::tcp::{self, RecvError, State};
use smoltcp::time::Duration;
use sumi_abi::{Error, Handle};

use crate::Ipv4;
use crate::iface::{Stack, Which};
use crate::sys::Sys;

/// A TCP buffer's size by default, each way.
pub const TCP_BUFFER: usize = 32 << 10;
/// The smallest and largest a `SetOption` may ask for, each way.
pub const TCP_BUFFER_MIN: usize = 4 << 10;
pub const TCP_BUFFER_MAX: usize = 256 << 10;
/// How long a connect waits for its handshake (smoltcp's timeout, taken off once the
/// connection is established: an idle or unacknowledged connection is then never aborted by
/// `netd`, and keep-alives are the client's choice).
pub const CONNECT_TIMEOUT_NS: u64 = 75_000_000_000;
/// Listening sockets kept per interface (fewer if the backlog is smaller).
pub const LISTEN_SPARES: usize = 2;
/// How long a connection whose client closed its control channel goes on sending what the
/// client wrote before it is aborted. It must stay longer than `FREED_S` in
/// `xtask/src/net_tools.rs`: those checks show that `llmd` breaks a connection itself.
pub const LINGER_NS: u64 = 30_000_000_000;

/// A stream end `netd` holds, and its stream's id (for [`crate::ends::Held`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct End {
    pub h: Handle,
    pub id: u64,
}

/// The options a TCP socket carries to its smoltcp socket (set before it exists, or after).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opts {
    pub nodelay: bool,
    pub keepalive_s: u32,
    pub ttl: Option<u8>,
    pub recv_buffer: usize,
    pub send_buffer: usize,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            nodelay: false,
            keepalive_s: 0,
            ttl: None,
            recv_buffer: TCP_BUFFER,
            send_buffer: TCP_BUFFER,
        }
    }
}

impl Opts {
    /// The bytes a socket with these options holds in `netd`'s heap.
    pub fn buffers(&self) -> usize {
        self.recv_buffer + self.send_buffer
    }

    /// Applies the options smoltcp keeps per socket.
    pub fn apply(&self, s: &mut tcp::Socket<'static>) {
        s.set_nagle_enabled(!self.nodelay);
        s.set_keep_alive(
            (self.keepalive_s > 0).then(|| Duration::from_secs(u64::from(self.keepalive_s))),
        );
        s.set_hop_limit(self.ttl);
    }

    /// A fresh smoltcp socket for `which`, with these options' buffers.
    ///
    /// On `lo` it acknowledges at once. A full segment there is about 64 KiB, more than a buffer
    /// holds by default, so none is ever full: Nagle's algorithm keeps what follows one back until
    /// its ACK, and a delayed ACK then costs 10 ms each time, for bulk data once per buffer. An
    /// ACK on `lo` costs only `netd`'s own time. On `net0`, where every second segment is
    /// acknowledged at once anyway, ACKs stay delayed.
    pub fn socket(&self, which: Which) -> tcp::Socket<'static> {
        let mut s = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0u8; self.recv_buffer]),
            tcp::SocketBuffer::new(vec![0u8; self.send_buffer]),
        );
        self.apply(&mut s);
        if which == Which::Lo {
            s.set_ack_delay(None);
        }
        s
    }
}

/// How a connection's turn went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing ended.
    Going,
    /// The handshake completed this turn.
    Connected,
    /// It ended badly: the error to report.
    Failed(sumi_proto::net::ErrKind),
    /// Both directions ended cleanly (or the socket went quiet after them).
    Finished,
}

/// A TCP connection (module docs).
#[derive(Debug)]
pub struct Conn {
    pub which: Which,
    /// The smoltcp socket; `None` once it is gone (or never made: no route).
    pub smol: Option<SocketHandle>,
    pub rx: Option<End>,
    pub tx: Option<End>,
    /// When the connect started, while the handshake is not done.
    pub connecting_since: Option<u64>,
    /// The state seen at the end of the last turn.
    pub last_state: State,
    /// Waiting for `rx` to take bytes, or `tx` to hold some.
    pub rx_wait: bool,
    pub tx_wait: bool,
    /// smoltcp was told to send FIN.
    pub fin_queued: bool,
    /// The peer's FIN came and every byte before it was delivered (or dropped).
    pub peer_fin: bool,
    /// smoltcp reported the peer's FIN (every byte before it is out of smoltcp: delivered,
    /// dropped, or in `tail`).
    pub fin_seen: bool,
    /// Bytes moved out of smoltcp in TIME-WAIT, before its reset empties its buffer, still to
    /// be written into `rx` (module docs). Allocated to exactly the bytes moved (at most the
    /// receive buffer), in place of smoltcp's buffers, whose charge it keeps. The bytes from
    /// `tail_at` on are still to be written (an offset, so a slow reader costs no copying).
    pub tail: Vec<u8>,
    pub tail_at: usize,
    /// Its smoltcp socket was removed in TIME-WAIT (module docs): `smol` is `None`, and
    /// [`Conn::pump_tail`] delivers `tail` and ends the connection; `buffers` stays charged
    /// until it does.
    pub detached: bool,
    /// What its smoltcp socket holds in `netd`'s heap (charged to the app).
    pub buffers: usize,
    /// The local port it took from the ephemeral range (`None` for an accepted connection,
    /// which shares its listener's).
    pub own_port: Option<u16>,
    /// When a connection whose client is gone is aborted (module docs of `crate::sockets`).
    pub linger_until: Option<u64>,
    /// The peer, kept for `PeerAddr` after smoltcp forgets it.
    pub peer: Option<(Ipv4, u16)>,
    pub local: Option<(Ipv4, u16)>,
}

fn v4(addr: smoltcp::wire::IpAddress) -> Ipv4 {
    match addr {
        smoltcp::wire::IpAddress::Ipv4(a) => a.octets(),
    }
}

/// An endpoint as the protocol carries it.
pub fn endpoint(e: smoltcp::wire::IpEndpoint) -> (Ipv4, u16) {
    (v4(e.addr), e.port)
}

impl Conn {
    /// A connection over `smol` in `which`'s set, holding `rx` and `tx`.
    pub fn new(which: Which, smol: Option<SocketHandle>, rx: End, tx: End, buffers: usize) -> Conn {
        Conn {
            which,
            smol,
            rx: Some(rx),
            tx: Some(tx),
            connecting_since: None,
            last_state: State::Closed,
            rx_wait: false,
            tx_wait: false,
            fin_queued: false,
            peer_fin: false,
            fin_seen: false,
            tail: Vec::new(),
            tail_at: 0,
            detached: false,
            buffers,
            own_port: None,
            linger_until: None,
            peer: None,
            local: None,
        }
    }

    /// Closes `rx` (end of input for the client), returning its stream id. The tail goes
    /// with it.
    pub fn close_rx(&mut self, sys: &mut impl Sys) -> Option<u64> {
        self.tail = Vec::new();
        self.tail_at = 0;
        let e = self.rx.take()?;
        sys.close(e.h);
        self.rx_wait = false;
        Some(e.id)
    }

    /// One turn of a [`Conn::detached`] connection (module docs): `tail` into `rx`, then end
    /// of input. `Finished` once `rx` is closed, by end of input or because the client closed
    /// its read end (`stream_write` failed, `Shutdown(Read)`, its control channel gone); the
    /// caller then gives back the charge. Stream ids closed are pushed onto `released`.
    pub fn pump_tail(&mut self, sys: &mut impl Sys, released: &mut Vec<u64>) -> (bool, Outcome) {
        let mut moved = false;
        while let Some(rx) = self.rx {
            if self.rx_wait {
                return (moved, Outcome::Going);
            }
            let rest = self.tail.get(self.tail_at..).unwrap_or_default();
            if rest.is_empty() {
                // Every byte before the FIN is in the ring: end of input.
                released.extend(self.close_rx(sys));
                moved = true;
                break;
            }
            match sys.stream_write(rx.h, rest) {
                Ok(0) => return (moved, Outcome::Going),
                Ok(n) => {
                    self.tail_at = self.tail_at.saturating_add(n).min(self.tail.len());
                    moved = true;
                }
                Err(Error::ShouldWait) => {
                    self.rx_wait = true;
                    return (moved, Outcome::Going);
                }
                Err(_) => {
                    released.extend(self.close_rx(sys));
                    moved = true;
                }
            }
        }
        self.peer_fin = true;
        (moved, Outcome::Finished)
    }

    /// Closes `tx`, returning its stream id.
    pub fn close_tx(&mut self, sys: &mut impl Sys) -> Option<u64> {
        let e = self.tx.take()?;
        sys.close(e.h);
        self.tx_wait = false;
        Some(e.id)
    }

    /// One turn (module docs): whether anything moved and how it went. A full `rx` or an
    /// empty `tx` sets `rx_wait` or `tx_wait`, for the caller to watch. Stream ids closed this
    /// turn are pushed onto `released`.
    pub fn pump(
        &mut self,
        set: &mut SocketSet<'static>,
        sys: &mut impl Sys,
        now: u64,
        released: &mut Vec<u64>,
    ) -> (bool, Outcome) {
        let mut moved = false;
        let Some(h) = self.smol else {
            return (false, Outcome::Going);
        };
        let s = set.get_mut::<tcp::Socket>(h);
        let state = s.state();
        let mut outcome = Outcome::Going;
        if let Some(e) = s.remote_endpoint() {
            self.peer = Some(endpoint(e));
        }
        if let Some(e) = s.local_endpoint() {
            self.local = Some(endpoint(e));
        }
        if self.connecting_since.is_some()
            && !matches!(state, State::SynSent | State::SynReceived | State::Closed)
        {
            self.connecting_since = None;
            outcome = Outcome::Connected;
            moved = true;
        }
        // What arrived, into `rx` (or dropped once the client stopped reading).
        loop {
            if self.rx_wait {
                break;
            }
            let Some(rx) = self.rx else {
                match s.recv(|b| (b.len(), b.len())) {
                    Ok(0) => break,
                    Ok(_) => moved = true,
                    Err(RecvError::Finished) => {
                        self.peer_fin = true;
                        self.fin_seen = true;
                        break;
                    }
                    Err(RecvError::InvalidState) => break,
                }
                continue;
            };
            // A tail exists only once the smoltcp socket is gone (`pump_tail`'s alone).
            debug_assert!(self.tail.is_empty());
            if self.fin_seen {
                // Every byte before the FIN is in the ring: end of input.
                released.extend(self.close_rx(sys));
                self.peer_fin = true;
                moved = true;
                break;
            }
            let got = s.recv(|b| {
                if b.is_empty() {
                    return (0, Ok(0));
                }
                match sys.stream_write(rx.h, b) {
                    Ok(n) => (n, Ok(n)),
                    Err(e) => (0, Err(e)),
                }
            });
            match got {
                Ok(Ok(0)) => break,
                Ok(Ok(_)) => moved = true,
                Ok(Err(Error::ShouldWait)) => {
                    self.rx_wait = true;
                    break;
                }
                // The client closed its read end (or the end is unusable): what comes is
                // dropped from now on.
                Ok(Err(_)) => {
                    released.extend(self.close_rx(sys));
                    moved = true;
                }
                Err(RecvError::Finished) => {
                    // Every byte before the FIN is in the ring: end of input.
                    released.extend(self.close_rx(sys));
                    self.peer_fin = true;
                    self.fin_seen = true;
                    moved = true;
                    break;
                }
                Err(RecvError::InvalidState) => break,
            }
        }
        // What the client wrote, into smoltcp.
        while let Some(tx) = self.tx {
            if self.tx_wait || self.fin_queued || !s.can_send() {
                break;
            }
            let put = s.send(|b| match sys.stream_read(tx.h, b) {
                Ok(n) => (n, Ok(n)),
                Err(e) => (0, Err(e)),
            });
            match put {
                Ok(Ok(0)) => break,
                Ok(Ok(_)) => moved = true,
                Ok(Err(Error::ShouldWait)) => {
                    self.tx_wait = true;
                    break;
                }
                // The client closed its write end (`shutdown(Write)` or `close`): FIN once
                // smoltcp has sent what it holds.
                Ok(Err(_)) => {
                    released.extend(self.close_tx(sys));
                    s.close();
                    self.fin_queued = true;
                    moved = true;
                }
                Err(_) => break,
            }
        }
        if self.tx.is_none() && !self.fin_queued && !matches!(state, State::SynSent) {
            s.close();
            self.fin_queued = true;
        }
        let state = s.state();
        // TIME-WAIT ends in smoltcp's reset, which empties its receive buffer: what the client
        // has not read yet moves into `tail`, allocated to exactly that, and the smoltcp socket
        // goes at once, so the tail replaces its buffers (module docs).
        if state == State::TimeWait && self.rx.is_some() && !self.fin_seen {
            let tail = &mut self.tail;
            tail.reserve_exact(s.recv_queue());
            loop {
                match s.recv(|b| {
                    let n = b.len().min(tail.capacity() - tail.len());
                    tail.extend_from_slice(&b[..n]);
                    (n, n)
                }) {
                    Ok(0) => break,
                    Ok(_) => moved = true,
                    Err(RecvError::Finished) => {
                        self.fin_seen = true;
                        break;
                    }
                    Err(RecvError::InvalidState) => break,
                }
            }
            // TIME-WAIT holds the peer's FIN behind every byte, and `tail` has room for all of
            // them: the FIN was seen, and smoltcp's socket has nothing more to give.
            set.remove(h);
            self.smol = None;
            self.detached = true;
            self.last_state = State::Closed;
            let (m, tail_outcome) = self.pump_tail(sys, released);
            if outcome == Outcome::Going {
                outcome = tail_outcome;
            }
            return (moved | m, outcome);
        }
        // Whether a CLOSED socket had the peer's FIN: seen, or still in smoltcp behind bytes the
        // client has not read, or next to read. A reset in CLOSED, ESTABLISHED or a FIN-WAIT
        // state forgets the FIN and empties the buffer; one in LAST-ACK, CLOSING or TIME-WAIT
        // (after both FINs) keeps it, and counts as a clean end (module docs).
        let fin = state == State::Closed
            && (self.fin_seen
                || s.can_recv()
                || matches!(s.recv(|_| (0, ())), Err(RecvError::Finished)));
        if outcome == Outcome::Going {
            outcome = match state {
                State::Closed if self.fin_queued && fin => {
                    // Ended cleanly: done once the client has every byte (or stopped reading).
                    if self.peer_fin {
                        Outcome::Finished
                    } else {
                        Outcome::Going
                    }
                }
                State::Closed => {
                    let kind = match (self.last_state, self.connecting_since) {
                        (State::SynSent | State::SynReceived, Some(since))
                            if now.saturating_sub(since) >= CONNECT_TIMEOUT_NS =>
                        {
                            sumi_proto::net::ErrKind::TimedOut
                        }
                        (_, Some(_)) => sumi_proto::net::ErrKind::Refused,
                        _ => sumi_proto::net::ErrKind::Reset,
                    };
                    Outcome::Failed(kind)
                }
                State::TimeWait if self.peer_fin && self.rx.is_none() && self.tx.is_none() => {
                    Outcome::Finished
                }
                _ => Outcome::Going,
            };
        }
        self.last_state = state;
        (moved, outcome)
    }
}

/// A connection taken by a listening socket, waiting in a listener's queue.
#[derive(Debug, Clone, Copy)]
pub struct Queued {
    pub which: Which,
    pub smol: SocketHandle,
    pub buffers: usize,
}

/// A TCP listener (module docs).
#[derive(Debug)]
pub struct Listener {
    pub addr: Ipv4,
    pub port: u16,
    pub backlog: usize,
    /// Its listening sockets (and those that took a SYN and are still in the handshake).
    pub listening: Vec<Queued>,
    /// Connections in `ESTABLISHED` (or past it), oldest first, waiting for an `Accept`.
    pub queue: VecDeque<Queued>,
}

impl Listener {
    /// The interfaces a listener bound to `addr` serves: `lo` for 127.0.0.0/8, and both for
    /// 0.0.0.0 and for `net0`'s address, which is reached through `lo` from this machine
    /// (R7, `crate::iface` module docs "Own addresses"). Its buffers are charged for each.
    /// Whether it may bind `addr` at all is [`crate::access::may_bind`]'s to say, before this.
    pub fn serves(addr: Ipv4) -> &'static [Which] {
        if addr[0] == 127 {
            &[Which::Lo]
        } else {
            &Which::ALL
        }
    }

    /// The endpoint its smoltcp sockets listen on.
    pub fn endpoint(&self) -> smoltcp::wire::IpListenEndpoint {
        let [a, b, c, d] = self.addr;
        smoltcp::wire::IpListenEndpoint {
            addr: (self.addr != [0, 0, 0, 0])
                .then(|| smoltcp::wire::Ipv4Address::new(a, b, c, d).into()),
            port: self.port,
        }
    }

    /// Sorts its listening sockets after a poll: one that reached `ESTABLISHED` (or past it)
    /// joins the queue; one that closed (its handshake failed), or whose interface is gone,
    /// is returned to be removed. Whether anything changed.
    pub fn sort(&mut self, stack: &mut Stack) -> (bool, Vec<Queued>) {
        let mut moved = false;
        let mut gone = Vec::new();
        let mut keep = Vec::new();
        for q in std::mem::take(&mut self.listening) {
            let Some(set) = stack.sockets(q.which) else {
                gone.push(q);
                continue;
            };
            match set.get::<tcp::Socket>(q.smol).state() {
                State::Listen | State::SynReceived => keep.push(q),
                State::Closed | State::TimeWait | State::LastAck | State::Closing => {
                    gone.push(q);
                    moved = true;
                }
                _ => {
                    self.queue.push_back(q);
                    moved = true;
                }
            }
        }
        self.listening = keep;
        (moved, gone)
    }
}
