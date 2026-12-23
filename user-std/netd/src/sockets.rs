//! The sockets (phase 11 spec §5.3–§5.4; invariants NET4, NET5, NET6, NET8): each a control
//! channel the client made and handed `netd` in `Socket`, served here, and for TCP two
//! one-way streams.
//!
//! **The table** ([`Table`]) holds every socket by its [`SocketId`] (the [`Ledger`]'s, never
//! reused). The program watches each socket's handles on its port under keys from
//! [`KEY_BASE`] ([`Table::owns`], [`Table::packet`]): the control channel for requests (and
//! for room, while an outgoing message waits), the receive stream for room and the send
//! stream for bytes. Every turn ([`turn`]) polls the interfaces and pumps every socket, again
//! while anything moves (at most [`ROUNDS`] times; past that the next turn comes at once).
//!
//! **What goes to the client** waits in a socket's outbox, in order: replies, and the events
//! the client must see (`Connected`, `Error`). At most [`OUTBOX_MAX`] wait; past that no
//! request is read from that socket until the client drains its channel, so a client that
//! never reads holds only its own socket back. A write that finds the channel full
//! (`ShouldWait`) waits for `WRITABLE`; one the client's job cannot pay for (`NoMemory`) is
//! tried again after [`BACKOFF_NS`]; `PeerClosed` or any other failure ends the socket.
//! Datagrams and echo replies are not kept: one that does not fit now, or would overtake the
//! outbox, is dropped and counted.
//!
//! **An `Error` is queued before the ends close** (spec §5.3): a connection that is reset,
//! refused or timed out, or has no route, keeps its stream ends open until its `Error` event
//! has left the outbox, and only then closes them, so a client that reads end of input always
//! finds the event. `Error` is the end of a socket: it is sent for TCP only, never for UDP or
//! echo, where nothing that happens ends the socket (the client keeps the first `Error` for
//! good).
//!
//! **Limits** (NET6): every check of the app's share ([`Ledger`]) comes before anything is
//! created or kept, and every handle a refused request carried is closed. A socket's buffers
//! are charged when its smoltcp sockets are made and given back when they go, or, for a
//! connection whose unread bytes moved into its tail in TIME-WAIT, once the tail is delivered
//! or dropped (module docs of [`crate::tcp`]).
//!
//! **Who may bind where** (NET4, NET5) is [`crate::access::may_bind`]'s, with
//! [`Stack::frame_addrs`] and the listen grant the `Bind` showed: its one handle, if it has
//! one, which the table's [`ListenGrants`] recognise by `handle_info` (its peer is a grant end
//! `netd` serves, made for the socket's app; [`ListenGrants::shown`]); anything else is no
//! grant. The handle is **handed back** in the reply, `OK` or a refusal (channel ends cannot
//! be duplicated, so `netd` cannot keep a copy, and the holder keeps its grant to bind
//! again); it is closed only if the reply can never be written (the socket ends first). A
//! socket bound with a grant keeps what it allowed for its life, the grant closed or not. A
//! `Bind` with more than one handle is `INVALID`, its handles closed.
//!
//! **A client that closes a TCP socket's control channel** has closed the socket; what it wrote
//! into the send stream before is still sent, then FIN (as `close` does), for at most
//! [`crate::tcp::LINGER_NS`]; the socket counts toward its app's share until then.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use smoltcp::socket::{icmp, tcp, udp};
use smoltcp::time::Duration;
use smoltcp::wire::{IpAddress, IpEndpoint, IpListenEndpoint, Ipv4Address};
use sumi_abi::{Error, Handle, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::net::{
    self, Accept, Accepted, Bind, Connect, EchoReply, ErrKind, Kind, LocalAddrReply, MAX_BACKLOG,
    MAX_SOCKETS, Opt, PeerAddrReply, Proto, Received, SendTo, SetOption, Shutdown, SocketRow,
};
use sumi_proto::{BUSY, Status, UNAVAILABLE, UNSUPPORTED, from_error};

use crate::Ipv4;
use crate::access::{ListenGrant, ListenGrants, may_bind};
use crate::echo::{self, ECHO_CHARGE, EchoSock};
use crate::ends::{Held, check_tcp_ends};
use crate::frames::Flow;
use crate::iface::{Stack, Which};
use crate::limits::{Ledger, SocketId};
use crate::neigh::Share;
use crate::ports::Ephemeral;
use crate::sys::Sys;
use crate::tcp::{
    CONNECT_TIMEOUT_NS, Conn, End, LINGER_NS, LISTEN_SPARES, Listener, Opts, Outcome, Queued,
    TCP_BUFFER_MAX, TCP_BUFFER_MIN, endpoint,
};
use crate::udp::{self as udps, UDP_CHARGE, Udp, max_payload};

/// The first port key the table uses (bit 40, below `sumi_rt::serve`'s keys). A socket's keys
/// are `KEY_BASE + 4 * id + n`: `n` 0 its control channel readable, 1 writable, 2 its receive
/// stream writable, 3 its send stream readable.
pub const KEY_BASE: u64 = 1 << 40;
/// Replies and events waiting per socket before its requests wait too.
pub const OUTBOX_MAX: usize = 8;
/// Requests read from one socket per packet.
pub const READ_BATCH: usize = 16;
/// How long a write the client's job could not pay for (`NoMemory`) waits to be tried again.
pub const BACKOFF_NS: u64 = 1_000_000_000;
/// The most polls and pumps in one turn.
pub const ROUNDS: usize = 8;
/// `Accept`s waiting per listener.
pub const ACCEPTS_MAX: usize = MAX_BACKLOG as usize;

const W_READ: u8 = 1;
const W_WRITE: u8 = 2;
const W_RX: u8 = 4;
const W_TX: u8 = 8;
const TCP: u8 = 1;
const UDP: u8 = 2;

fn invalid() -> Status {
    from_error(Error::Invalid)
}

fn key(id: SocketId, n: u64) -> u64 {
    KEY_BASE + id.0 * 4 + n
}

fn ip(a: Ipv4) -> IpAddress {
    IpAddress::Ipv4(Ipv4Address::new(a[0], a[1], a[2], a[3]))
}

/// A message encoded into a buffer of `cap` bytes, trimmed; `txid` set unless 0.
fn encode(cap: usize, txid: u32, f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut buf = vec![0u8; cap];
    match f(&mut buf) {
        Ok(n) => {
            buf.truncate(n);
            if txid != 0 {
                let _ = set_txid(&mut buf, txid);
            }
            buf
        }
        // Only a message too large for `cap` fails, and every cap here fits its message.
        Err(_) => Vec::new(),
    }
}

/// A TCP state as `SocketRow::state` carries it: 0 closed, 1 listening, 2 SYN sent, 3 SYN
/// received, 4 established, 5 FIN-WAIT-1, 6 FIN-WAIT-2, 7 CLOSE-WAIT, 8 closing, 9 LAST-ACK,
/// 10 TIME-WAIT (RFC 793's order). A socket of another kind, or not connected, is 0, a
/// listener 1.
pub fn state_code(state: tcp::State) -> u8 {
    match state {
        tcp::State::Closed => 0,
        tcp::State::Listen => 1,
        tcp::State::SynSent => 2,
        tcp::State::SynReceived => 3,
        tcp::State::Established => 4,
        tcp::State::FinWait1 => 5,
        tcp::State::FinWait2 => 6,
        tcp::State::CloseWait => 7,
        tcp::State::Closing => 8,
        tcp::State::LastAck => 9,
        tcp::State::TimeWait => 10,
    }
}

fn status_reply(h: &Header, status: Status) -> Vec<u8> {
    let mut b = vec![0u8; HEADER_LEN];
    let _ = h.reply(status).encode(&mut b);
    b
}

fn error_event(kind: ErrKind) -> Vec<u8> {
    encode(64, 0, |b| net::Error { kind }.encode(b))
}

/// What a request is answered with.
enum Reply {
    /// A bare `OK`.
    Ok,
    /// A whole reply, `txid` set.
    Body(Vec<u8>),
    /// Nothing yet (an `Accept` waits for a connection).
    Later,
}

/// An `Accept` waiting for a connection: its `txid` and the new socket's objects, checked and
/// kept, and the socket's id, already counted.
#[derive(Debug)]
struct PendingAccept {
    txid: u32,
    control: Handle,
    rx: End,
    tx: End,
    id: SocketId,
}

/// What a socket is now.
#[derive(Debug)]
enum State {
    /// Opened, nothing asked yet.
    Fresh,
    /// A TCP listener bound, not listening yet.
    Bound {
        addr: Ipv4,
        port: u16,
    },
    Conn(Conn),
    Listening {
        l: Listener,
        accepts: VecDeque<PendingAccept>,
    },
    Udp(Udp),
    Echo(EchoSock),
    /// Ended (a TCP connection whose `Error` was delivered, or that finished): only the control
    /// channel stays, until the client closes it.
    Done,
}

/// A message waiting in a socket's outbox: its bytes, and the handle it hands back (a `Bind`'s
/// grant, module docs), closed if the message is dropped unwritten.
#[derive(Debug)]
struct Out {
    bytes: Vec<u8>,
    back: Option<Handle>,
}

impl From<Vec<u8>> for Out {
    fn from(bytes: Vec<u8>) -> Out {
        Out { bytes, back: None }
    }
}

/// One socket (module docs).
#[derive(Debug)]
pub struct Socket {
    id: SocketId,
    app: u64,
    kind: Kind,
    /// `None` once the client closed it (a TCP connection lingering).
    control: Option<Handle>,
    state: State,
    outbox: VecDeque<Out>,
    /// An `Error` to queue at the next pump.
    pending_error: Option<ErrKind>,
    /// The ends close once the outbox is empty.
    ending: bool,
    /// When a write that failed `NoMemory` (or a watch that failed) is tried again.
    backoff_until: Option<u64>,
    /// The watches asked for and not yet answered (`W_*`).
    watching: u8,
    opts: Opts,
    /// To be removed at the end of this pass.
    gone: bool,
}

/// An aborted smoltcp socket, whose RST the next poll sends.
#[derive(Debug)]
struct Dying {
    which: Which,
    h: smoltcp::iface::SocketHandle,
    /// Whose it was, and its connection, for [`Table::share_of`].
    app: u64,
    port: u16,
    peer: (Ipv4, u16),
}

/// Every socket and what they share (module docs).
#[derive(Debug)]
pub struct Table {
    ledger: Ledger,
    held: Held,
    ephemeral: Ephemeral,
    sockets: BTreeMap<SocketId, Socket>,
    /// Bound ports: (protocol, port) → the addresses and sockets holding it.
    ports: BTreeMap<(u8, u16), Vec<(Ipv4, SocketId)>>,
    /// Echo identifiers in use, and the next to try.
    idents: BTreeSet<u16>,
    next_ident: u16,
    /// Removed after the next poll.
    dying: Vec<Dying>,
    /// The last turn did not settle: the next comes at once.
    again: bool,
    /// The listen grants `netd` serves, which a `Bind` may show (module docs).
    listen_grants: ListenGrants,
    /// Datagrams and echo replies dropped because the client could not take them.
    pub dropped: u64,
}

impl Table {
    /// An empty table; `seed` seeds the ephemeral port draws and picks where echo identifiers
    /// start.
    pub fn new(seed: u64) -> Table {
        Table {
            ledger: Ledger::new(),
            held: Held::new(),
            ephemeral: Ephemeral::new(seed),
            sockets: BTreeMap::new(),
            ports: BTreeMap::new(),
            idents: BTreeSet::new(),
            next_ident: (seed >> 16) as u16,
            dying: Vec::new(),
            again: false,
            listen_grants: ListenGrants::new(),
            dropped: 0,
        }
    }

    /// The listen grants a `Bind` may show: [`crate::conns::Conns`] adds one as it is served
    /// and takes it away as its channel closes.
    pub fn listen_grants_mut(&mut self) -> &mut ListenGrants {
        &mut self.listen_grants
    }

    /// The listen grants served now.
    pub fn listen_grants(&self) -> &ListenGrants {
        &self.listen_grants
    }

    /// Whether the port key `key` is the table's.
    pub fn owns(key: u64) -> bool {
        (KEY_BASE..KEY_BASE << 1).contains(&key)
    }

    /// How many sockets are open (lingering ones too).
    pub fn len(&self) -> usize {
        self.sockets.len()
    }

    /// Whether no socket is open.
    pub fn is_empty(&self) -> bool {
        self.sockets.is_empty()
    }

    /// The app shares.
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The stream ids held now.
    pub fn held(&self) -> &Held {
        &self.held
    }

    /// The open sockets as `SocketList` shows them (at most `MAX_SOCKETS`, oldest first): every
    /// app's for `None`, else only `app`'s. `state` is [`state_code`]'s.
    pub fn rows(&self, app: Option<u64>) -> Vec<SocketRow> {
        self.sockets
            .values()
            .filter(|s| app.is_none_or(|a| a == s.app))
            .take(MAX_SOCKETS)
            .map(|s| {
                let (local, peer, state) = match &s.state {
                    State::Fresh | State::Done => (([0; 4], 0), None, 0),
                    State::Bound { addr, port } => ((*addr, *port), None, 0),
                    State::Listening { l, .. } => ((l.addr, l.port), None, 1),
                    State::Conn(c) => (
                        c.local.unwrap_or(([0; 4], 0)),
                        c.peer,
                        state_code(c.last_state),
                    ),
                    State::Udp(u) => ((u.addr, u.port), u.connected, 0),
                    State::Echo(_) => (([0; 4], 0), None, 0),
                };
                SocketRow {
                    app: s.app,
                    kind: s.kind,
                    local,
                    peer,
                    state,
                }
            })
            .collect()
    }

    /// Whose an outgoing packet on `net0` is while it waits for its next hop (invariant NET11):
    /// the app of the socket that sent it, also if this is the reset that ends it. A packet of
    /// no socket (any more) is `netd`'s own, or the DHCP client's.
    pub fn share_of(&self, flow: Flow) -> Share {
        let find = |of: &dyn Fn(&State) -> bool| self.sockets.values().find(|s| of(&s.state));
        // A port's holder on 127/8 sends nothing on `net0`.
        let holder = |proto, port| {
            let held = self.ports.get(&(proto, port))?;
            let (_, id) = held.iter().find(|(addr, _)| addr[0] != 127)?;
            self.sockets.get(id)
        };
        let app = |s: &Socket| s.app;
        let owner = match flow {
            // Of the connections on a listener's port, the one with this peer.
            Flow::Tcp { port, peer } => find(&|s| match s {
                State::Conn(c) => {
                    c.peer == Some(peer) && c.local.map(|l| l.1).or(c.own_port) == Some(port)
                }
                _ => false,
            })
            .map(app)
            .or_else(|| {
                let ended = |d: &&Dying| (d.port, d.peer) == (port, peer);
                self.dying.iter().find(ended).map(|d| d.app)
            })
            .or_else(|| holder(TCP, port).map(app)),
            Flow::Udp { port, .. } => holder(UDP, port).map(app),
            Flow::Echo { ident } => {
                find(&|s| matches!(s, State::Echo(e) if e.ident == ident)).map(app)
            }
            Flow::Other => None,
        };
        match (owner, flow) {
            (Some(app), _) => Share::App(app),
            (None, Flow::Udp { port: 68, .. }) => Share::Dhcp,
            (None, _) => Share::Netd,
        }
    }

    /// Opens a socket of `kind` for `app` on `control`, the server end of its control channel
    /// (`Socket` on a plain connection): `NO_MEMORY` or `BUSY` past the limits (`control` is
    /// then the caller's to close).
    pub fn open(
        &mut self,
        sys: &mut impl Sys,
        app: u64,
        kind: Kind,
        control: Handle,
    ) -> Result<(), Status> {
        let id = self.ledger.open(app)?;
        if let Err(e) = sys.watch(control, SIG_READABLE | SIG_PEER_CLOSED, key(id, 0)) {
            self.ledger.close(id);
            return Err(from_error(e));
        }
        let state = match kind {
            Kind::Echo => State::Echo(EchoSock::new(self.ident())),
            _ => State::Fresh,
        };
        self.sockets.insert(
            id,
            Socket {
                id,
                app,
                kind,
                control: Some(control),
                state,
                outbox: VecDeque::new(),
                pending_error: None,
                ending: false,
                backoff_until: None,
                watching: W_READ,
                opts: Opts::default(),
                gone: false,
            },
        );
        Ok(())
    }

    /// An echo identifier no open echo socket has (never 0).
    fn ident(&mut self) -> u16 {
        loop {
            let i = self.next_ident;
            self.next_ident = self.next_ident.wrapping_add(1);
            if i != 0 && self.idents.insert(i) {
                return i;
            }
        }
    }

    /// When the next turn must come at the latest (absolute ns), for the table's own waits.
    pub fn poll_at(&self, now: u64) -> Option<u64> {
        if self.again || !self.dying.is_empty() {
            return Some(now);
        }
        self.sockets
            .values()
            .flat_map(|s| {
                let linger = match &s.state {
                    State::Conn(c) => c.linger_until,
                    _ => None,
                };
                [s.backoff_until, linger]
            })
            .flatten()
            .min()
            .map(|at| at.max(now))
    }

    /// A packet for the key `key` ([`Table::owns`]): what it says is noted, and a readable
    /// control channel's requests are read. A packet for a socket gone is ignored.
    pub fn packet(&mut self, key: u64, stack: &mut Stack, sys: &mut impl Sys, now: u64) {
        let rel = key.wrapping_sub(KEY_BASE);
        let id = SocketId(rel / 4);
        let Some(mut s) = self.sockets.remove(&id) else {
            return;
        };
        match rel % 4 {
            0 => {
                s.watching &= !W_READ;
                self.read_requests(&mut s, stack, sys, now);
            }
            1 => s.watching &= !W_WRITE,
            2 => {
                s.watching &= !W_RX;
                if let State::Conn(c) = &mut s.state {
                    c.rx_wait = false;
                }
            }
            _ => {
                s.watching &= !W_TX;
                if let State::Conn(c) = &mut s.state {
                    c.tx_wait = false;
                }
            }
        }
        self.put_back(s, stack, sys);
    }

    /// Puts `s` back in the table, or ends it if it is gone.
    fn put_back(&mut self, s: Socket, stack: &mut Stack, sys: &mut impl Sys) {
        if s.gone {
            self.finish(s, stack, sys);
        } else {
            self.sockets.insert(s.id, s);
        }
    }

    /// Reads up to [`READ_BATCH`] requests from `s`'s control channel, while its outbox has
    /// room.
    fn read_requests(&mut self, s: &mut Socket, stack: &mut Stack, sys: &mut impl Sys, now: u64) {
        for _ in 0..READ_BATCH {
            if s.outbox.len() >= OUTBOX_MAX || s.gone {
                return;
            }
            let Some(control) = s.control else {
                return;
            };
            match sys.channel_read(control) {
                Ok((bytes, mut handles)) => {
                    self.request(s, &bytes, &mut handles, stack, sys, now);
                    // What the request did not keep is closed.
                    for h in handles {
                        sys.close(h);
                    }
                }
                Err(Error::ShouldWait) => return,
                Err(_) => {
                    self.control_gone(s, sys, now);
                    return;
                }
            }
        }
    }

    /// The client closed `s`'s control channel (or it failed): the socket is closed. A TCP
    /// connection lingers to send what the client wrote (module docs); anything else ends.
    fn control_gone(&mut self, s: &mut Socket, sys: &mut impl Sys, now: u64) {
        if let Some(c) = s.control.take() {
            sys.close(c);
        }
        s.watching &= !(W_READ | W_WRITE);
        drop_outbox(s, sys);
        match &mut s.state {
            State::Conn(c) if c.smol.is_some() && !s.ending && s.pending_error.is_none() => {
                if let Some(id) = c.close_rx(sys) {
                    self.held.release(id);
                }
                s.watching &= !W_RX;
                c.linger_until = Some(now.saturating_add(LINGER_NS));
            }
            _ => s.gone = true,
        }
    }

    /// Ends `s`: its handles closed, its smoltcp sockets aborted or removed, its ports, stream
    /// ids and share given back.
    fn finish(&mut self, mut s: Socket, stack: &mut Stack, sys: &mut impl Sys) {
        if let Some(c) = s.control.take() {
            sys.close(c);
        }
        drop_outbox(&mut s, sys);
        match std::mem::replace(&mut s.state, State::Done) {
            State::Conn(mut c) => {
                for id in [c.close_rx(sys), c.close_tx(sys)].into_iter().flatten() {
                    self.held.release(id);
                }
                if let Some(h) = c.smol {
                    self.drop_tcp(stack, s.app, c.which, h);
                }
            }
            State::Listening { l, accepts } => {
                for q in l.listening.iter().chain(l.queue.iter()) {
                    self.drop_tcp(stack, s.app, q.which, q.smol);
                }
                for a in accepts {
                    self.drop_accept(a, sys);
                }
            }
            State::Udp(u) => {
                for (w, h) in u.smol {
                    if let Some(set) = stack.sockets(w) {
                        set.remove(h);
                    }
                }
            }
            State::Echo(e) => {
                for (w, h) in e.smol {
                    if let Some(set) = stack.sockets(w) {
                        set.remove(h);
                    }
                }
                self.idents.remove(&e.ident);
            }
            State::Fresh | State::Bound { .. } | State::Done => {}
        }
        self.free_ports(s.id);
        self.ledger.close(s.id);
    }

    /// Aborts a TCP socket of `app` (one RST if it had a peer) and removes it after the next
    /// poll.
    fn drop_tcp(
        &mut self,
        stack: &mut Stack,
        app: u64,
        which: Which,
        h: smoltcp::iface::SocketHandle,
    ) {
        let Some(set) = stack.sockets(which) else {
            return;
        };
        let s = set.get_mut::<tcp::Socket>(h);
        if s.state() == tcp::State::Closed {
            set.remove(h);
        } else {
            let ends = s.local_endpoint().zip(s.remote_endpoint());
            let (port, peer) = ends.map_or((0, ([0; 4], 0)), |(l, r)| (l.port, endpoint(r)));
            s.abort();
            self.dying.push(Dying {
                which,
                h,
                app,
                port,
                peer,
            });
        }
    }

    /// Drops a pending `Accept`: its objects closed, its stream ids and socket count given
    /// back.
    fn drop_accept(&mut self, a: PendingAccept, sys: &mut impl Sys) {
        for h in [a.control, a.rx.h, a.tx.h] {
            sys.close(h);
        }
        self.held.release(a.rx.id);
        self.held.release(a.tx.id);
        self.ledger.close(a.id);
    }

    fn port_taken(&self, proto: u8, addr: Ipv4, port: u16) -> bool {
        self.ports.get(&(proto, port)).is_some_and(|v| {
            v.iter()
                .any(|&(a, _)| a == addr || a == [0, 0, 0, 0] || addr == [0, 0, 0, 0])
        })
    }

    /// An ephemeral port of `proto` nobody holds.
    fn ephemeral(&mut self, proto: u8) -> Result<u16, Status> {
        let ports = &self.ports;
        self.ephemeral
            .next(|p| ports.contains_key(&(proto, p)))
            .ok_or(BUSY)
    }

    /// `port` itself, or an ephemeral one for 0: `BUSY` if it is taken.
    fn pick_port(&mut self, proto: u8, addr: Ipv4, port: u16) -> Result<u16, Status> {
        if port == 0 {
            self.ephemeral(proto)
        } else if self.port_taken(proto, addr, port) {
            Err(BUSY)
        } else {
            Ok(port)
        }
    }

    fn take_port(&mut self, proto: u8, addr: Ipv4, port: u16, id: SocketId) {
        self.ports
            .entry((proto, port))
            .or_default()
            .push((addr, id));
    }

    fn free_ports(&mut self, id: SocketId) {
        self.ports.retain(|_, v| {
            v.retain(|&(_, i)| i != id);
            !v.is_empty()
        });
    }

    /// One request on `s`'s control channel. `handles` are the request's: what it keeps is
    /// taken out, the rest the caller closes.
    fn request(
        &mut self,
        s: &mut Socket,
        bytes: &[u8],
        handles: &mut Vec<Handle>,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
    ) {
        let Ok(h) = Header::decode(bytes) else {
            return;
        };
        // An event (`txid` 0), or a reply (a status other than `OK`), means nothing here
        // ([`crate::serve::is_request`]). A client could hand `netd` the client end of another
        // of its sockets as an `Accept`'s control end, or of a plain connection as a socket's,
        // so that `netd` reads its own replies as requests: an `OK` reply never decodes as the
        // request of its ordinal here (every reply body differs from its request's, and
        // decoding is exact), so it is answered `BAD_MESSAGE` or `UNSUPPORTED` once, and that
        // answer is dropped on the other side. The loop ends within a hop or two.
        if !crate::serve::is_request(&h) {
            return;
        }
        // A `Bind`'s one handle goes back with its reply, whatever the answer (module docs).
        let mut back = None;
        let reply = match h.ordinal {
            net::CONNECT => self.connect(s, bytes, handles, stack, sys, now),
            net::BIND if handles.len() > Bind::MAX_HANDLES => Err(invalid()),
            net::BIND => {
                back = handles.pop();
                self.bind(s, bytes, back, stack, sys)
            }
            net::LISTEN => self.listen(s, bytes, handles, stack),
            net::ACCEPT => self.accept(s, &h, bytes, handles, sys),
            net::SEND_TO => self.send_to(s, bytes, handles, stack),
            net::ECHO => self.echo(s, bytes, handles, stack, now),
            net::LOCAL_ADDR | net::PEER_ADDR => addrs(s, &h, bytes, handles),
            net::SET_OPTION => set_option(s, bytes, handles, stack),
            net::SHUTDOWN => self.shutdown(s, bytes, handles, sys),
            _ => Err(UNSUPPORTED),
        };
        let bytes = match reply {
            Ok(Reply::Ok) => status_reply(&h, sumi_proto::OK),
            Ok(Reply::Body(b)) => b,
            // Only an `Accept` answers later, and it hands nothing back; a handle `back` would
            // hold is closed rather than lost.
            Ok(Reply::Later) => {
                if let Some(b) = back {
                    sys.close(b);
                }
                return;
            }
            Err(status) => status_reply(&h, status),
        };
        s.outbox.push_back(Out { bytes, back });
    }

    fn connect(
        &mut self,
        s: &mut Socket,
        bytes: &[u8],
        handles: &mut Vec<Handle>,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
    ) -> Result<Reply, Status> {
        let c = Connect::decode(bytes)?;
        match s.kind {
            Kind::TcpStream => self.tcp_connect(s, c, handles, stack, sys, now),
            Kind::Udp => {
                if !handles.is_empty() {
                    return Err(invalid());
                }
                check_peer(c.addr, c.port)?;
                self.udp_bound(s, stack)?;
                if let State::Udp(u) = &mut s.state {
                    u.connected = Some((c.addr, c.port));
                }
                Ok(Reply::Ok)
            }
            _ => Err(UNSUPPORTED),
        }
    }

    /// A TCP `Connect` (module docs of [`crate::tcp`]): the two ends are checked, the app's
    /// buffers charged and the stream ids kept, in that order, before anything is made.
    fn tcp_connect(
        &mut self,
        s: &mut Socket,
        c: Connect,
        handles: &mut Vec<Handle>,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
    ) -> Result<Reply, Status> {
        if !matches!(s.state, State::Fresh) || handles.len() != Connect::HANDLES_TCP {
            return Err(invalid());
        }
        check_peer(c.addr, c.port)?;
        let rx_info = sys.stream_info(handles[0]).map_err(|_| invalid())?;
        let tx_info = sys.stream_info(handles[1]).map_err(|_| invalid())?;
        check_tcp_ends(&rx_info, &tx_info)?;
        let rx = End {
            h: handles[0],
            id: rx_info.id,
        };
        let tx = End {
            h: handles[1],
            id: tx_info.id,
        };
        let Some(which) = stack.route(c.addr) else {
            // No route: the ends are kept until the `Error` is queued (module docs).
            self.held.admit(&[rx_info, tx_info])?;
            handles.clear();
            let mut conn = Conn::new(Which::Net0, None, rx, tx, 0);
            conn.peer = Some((c.addr, c.port));
            s.state = State::Conn(conn);
            s.pending_error = Some(ErrKind::Unreachable);
            return Ok(Reply::Ok);
        };
        let buffers = s.opts.buffers();
        self.ledger.charge_buffers(s.id, buffers)?;
        let undo = |t: &mut Table| t.ledger.release_buffers(s.id, buffers);
        if let Err(e) = self.held.admit(&[rx_info, tx_info]) {
            undo(self);
            return Err(e);
        }
        let release = |t: &mut Table| {
            t.ledger.release_buffers(s.id, buffers);
            t.held.release(rx_info.id);
            t.held.release(tx_info.id);
        };
        let local_port = match self.ephemeral(TCP) {
            Ok(p) => p,
            Err(e) => {
                release(self);
                return Err(e);
            }
        };
        let Some((iface, set)) = stack.parts(which) else {
            release(self);
            return Err(UNAVAILABLE);
        };
        let mut sock = s.opts.socket(which);
        sock.set_timeout(Some(Duration::from_micros(CONNECT_TIMEOUT_NS / 1000)));
        if sock
            .connect(
                iface.context(),
                IpEndpoint::new(ip(c.addr), c.port),
                local_port,
            )
            .is_err()
        {
            release(self);
            return Err(invalid());
        }
        let local = sock.local_endpoint().map(endpoint);
        let smol = set.add(sock);
        self.take_port(TCP, [0, 0, 0, 0], local_port, s.id);
        handles.clear();
        let mut conn = Conn::new(which, Some(smol), rx, tx, buffers);
        conn.connecting_since = Some(now);
        conn.last_state = tcp::State::SynSent;
        conn.own_port = Some(local_port);
        conn.peer = Some((c.addr, c.port));
        conn.local = local;
        s.state = State::Conn(conn);
        Ok(Reply::Ok)
    }

    /// `Bind`, showing the handle `shown` if it carried one (module docs): a listen grant only
    /// if [`ListenGrants::shown`] says so for the socket's app. The handle stays the caller's,
    /// to hand back.
    fn bind(
        &mut self,
        s: &mut Socket,
        bytes: &[u8],
        shown: Option<Handle>,
        stack: &mut Stack,
        sys: &mut impl Sys,
    ) -> Result<Reply, Status> {
        let b = Bind::decode(bytes)?;
        if !matches!(s.state, State::Fresh) {
            return Err(invalid());
        }
        let grant = shown.and_then(|h| self.listen_grants.shown(sys.handle_info(h), s.app));
        match s.kind {
            Kind::TcpListener => {
                may_bind(
                    b.addr,
                    b.port,
                    Proto::Tcp,
                    &stack.frame_addrs(),
                    grant.as_ref(),
                )?;
                let port = self.pick_port(TCP, b.addr, b.port)?;
                self.take_port(TCP, b.addr, port, s.id);
                s.state = State::Bound { addr: b.addr, port };
            }
            Kind::Udp => self.udp_bind(s, b.addr, b.port, grant.as_ref(), stack)?,
            _ => return Err(UNSUPPORTED),
        }
        // What the grant allowed is kept in the bound state for the socket's life (NET4: the
        // port it holds, and for UDP whom it takes), whatever becomes of the grant.
        Ok(Reply::Ok)
    }

    /// Binds the UDP socket `s` (module docs of [`crate::udp`]): whom it takes is
    /// `may_bind`'s answer, its buffers are charged for every interface it serves, and its
    /// smoltcp sockets are made in those that exist.
    fn udp_bind(
        &mut self,
        s: &mut Socket,
        addr: Ipv4,
        port: u16,
        grant: Option<&ListenGrant>,
        stack: &mut Stack,
    ) -> Result<(), Status> {
        let senders = may_bind(addr, port, Proto::Udp, &stack.frame_addrs(), grant)?;
        let port = self.pick_port(UDP, addr, port)?;
        self.ledger
            .charge_buffers(s.id, UDP_CHARGE * Udp::serves(addr).len())?;
        self.take_port(UDP, addr, port, s.id);
        let mut u = Udp {
            addr,
            port,
            senders,
            smol: Vec::new(),
            peers: crate::peers::PeerSet::new(),
            connected: None,
            ttl: None,
            dropped: 0,
        };
        udp_sockets(&mut u, stack);
        s.state = State::Udp(u);
        Ok(())
    }

    /// A UDP socket never bound binds 0.0.0.0 on an ephemeral port.
    fn udp_bound(&mut self, s: &mut Socket, stack: &mut Stack) -> Result<(), Status> {
        match s.state {
            State::Fresh => self.udp_bind(s, [0, 0, 0, 0], 0, None, stack),
            State::Udp(_) => Ok(()),
            _ => Err(invalid()),
        }
    }

    fn listen(
        &mut self,
        s: &mut Socket,
        bytes: &[u8],
        handles: &[Handle],
        stack: &mut Stack,
    ) -> Result<Reply, Status> {
        let m = net::Listen::decode(bytes)?;
        // A listener with no backlog would never take a connection (the decoder refuses 0
        // already; a backlog is at least 1 here whatever it does).
        if !handles.is_empty() || s.kind != Kind::TcpListener || m.backlog == 0 {
            return Err(invalid());
        }
        let State::Bound { addr, port } = s.state else {
            return Err(invalid());
        };
        let mut l = Listener {
            addr,
            port,
            backlog: usize::from(m.backlog),
            listening: Vec::new(),
            queue: VecDeque::new(),
        };
        // At least one listening socket must be paid for now, or the listen is refused.
        let made = self.spares(s.id, s.opts, &mut l, stack);
        if let Err(e) = made
            && l.listening.is_empty()
        {
            return Err(e);
        }
        s.state = State::Listening {
            l,
            accepts: VecDeque::new(),
        };
        Ok(Reply::Ok)
    }

    /// Tops up a listener's listening sockets in every interface it serves that exists
    /// (module docs of [`crate::tcp`]). The first charge refused stops it, and is returned.
    fn spares(
        &mut self,
        id: SocketId,
        opts: Opts,
        l: &mut Listener,
        stack: &mut Stack,
    ) -> Result<bool, Status> {
        let mut made = false;
        let target = LISTEN_SPARES.min(l.backlog);
        for &w in Listener::serves(l.addr) {
            if !stack.has(w) {
                continue;
            }
            loop {
                let (mut here, mut half) = (0, 0);
                for q in &l.listening {
                    let state = stack
                        .sockets(q.which)
                        .map(|set| set.get::<tcp::Socket>(q.smol).state());
                    match state {
                        Some(tcp::State::Listen) if q.which == w => here += 1,
                        Some(tcp::State::SynReceived) => half += 1,
                        _ => {}
                    }
                }
                if here >= target || l.queue.len() + half >= l.backlog {
                    break;
                }
                self.ledger.charge_buffers(id, opts.buffers())?;
                let mut sock = opts.socket(w);
                if sock.listen(l.endpoint()).is_err() {
                    self.ledger.release_buffers(id, opts.buffers());
                    return Err(invalid());
                }
                let Some(set) = stack.sockets(w) else {
                    self.ledger.release_buffers(id, opts.buffers());
                    break;
                };
                let smol = set.add(sock);
                l.listening.push(Queued {
                    which: w,
                    smol,
                    buffers: opts.buffers(),
                });
                made = true;
            }
        }
        Ok(made)
    }

    fn accept(
        &mut self,
        s: &mut Socket,
        h: &Header,
        bytes: &[u8],
        handles: &mut Vec<Handle>,
        sys: &mut impl Sys,
    ) -> Result<Reply, Status> {
        Accept::decode(bytes)?;
        let app = s.app;
        let State::Listening { accepts, .. } = &mut s.state else {
            return Err(invalid());
        };
        if handles.len() != Accept::HANDLES {
            return Err(invalid());
        }
        // `Accept`s whose client gave up (its ends are closed) are dropped first.
        self.sweep_accepts(accepts, sys);
        if accepts.len() >= ACCEPTS_MAX {
            return Err(BUSY);
        }
        let rx_info = sys.stream_info(handles[1]).map_err(|_| invalid())?;
        let tx_info = sys.stream_info(handles[2]).map_err(|_| invalid())?;
        check_tcp_ends(&rx_info, &tx_info)?;
        let id = self.ledger.open(app)?;
        if let Err(e) = self.held.admit(&[rx_info, tx_info]) {
            self.ledger.close(id);
            return Err(e);
        }
        accepts.push_back(PendingAccept {
            txid: h.txid,
            control: handles[0],
            rx: End {
                h: handles[1],
                id: rx_info.id,
            },
            tx: End {
                h: handles[2],
                id: tx_info.id,
            },
            id,
        });
        handles.clear();
        Ok(Reply::Later)
    }

    /// Drops every waiting `Accept` one of whose objects' peers is gone: `true` if any was. A
    /// client keeps them while it has its listener, also when its accept ran out of time, and
    /// closes them with it; the listener's own channel may be seen to close only later.
    fn sweep_accepts(&mut self, accepts: &mut VecDeque<PendingAccept>, sys: &mut impl Sys) -> bool {
        let mut dropped = false;
        for a in std::mem::take(accepts) {
            if sys.peer_closed(a.control) || sys.peer_closed(a.rx.h) || sys.peer_closed(a.tx.h) {
                self.drop_accept(a, sys);
                dropped = true;
            } else {
                accepts.push_back(a);
            }
        }
        dropped
    }

    fn send_to(
        &mut self,
        s: &mut Socket,
        bytes: &[u8],
        handles: &[Handle],
        stack: &mut Stack,
    ) -> Result<Reply, Status> {
        let m = SendTo::decode(bytes)?;
        if s.kind != Kind::Udp {
            return Err(UNSUPPORTED);
        }
        if !handles.is_empty() {
            return Err(invalid());
        }
        check_peer(m.addr, m.port)?;
        self.udp_bound(s, stack)?;
        let State::Udp(u) = &mut s.state else {
            return Err(invalid());
        };
        let which = stack.route(m.addr).ok_or(UNAVAILABLE)?;
        udp_sockets(u, stack);
        // Bound to an address of the other interface.
        let h = u.on(which).ok_or_else(invalid)?;
        if m.bytes.len() > max_payload(which) {
            return Err(invalid());
        }
        let set = stack.sockets(which).ok_or(UNAVAILABLE)?;
        match set
            .get_mut::<udp::Socket>(h)
            .send_slice(&m.bytes, IpEndpoint::new(ip(m.addr), m.port))
        {
            Ok(()) => {
                u.peers.sent_to(m.addr, m.port);
                Ok(Reply::Ok)
            }
            Err(udp::SendError::BufferFull) => Err(BUSY),
            Err(_) => Err(invalid()),
        }
    }

    fn echo(
        &mut self,
        s: &mut Socket,
        bytes: &[u8],
        handles: &[Handle],
        stack: &mut Stack,
        now: u64,
    ) -> Result<Reply, Status> {
        let m = net::Echo::decode(bytes)?;
        let id = s.id;
        let State::Echo(e) = &mut s.state else {
            return Err(UNSUPPORTED);
        };
        if !handles.is_empty() || m.addr == [0, 0, 0, 0] || m.addr[0] >= 224 {
            return Err(invalid());
        }
        let which = stack.route(m.addr).ok_or(UNAVAILABLE)?;
        if e.on(which).is_none() {
            self.ledger.charge_buffers(id, ECHO_CHARGE)?;
            let mut sock = echo::socket(e.ident);
            sock.set_hop_limit(e.ttl);
            let Some(set) = stack.sockets(which) else {
                self.ledger.release_buffers(id, ECHO_CHARGE);
                return Err(UNAVAILABLE);
            };
            e.smol.push((which, set.add(sock)));
        }
        let h = e.on(which).ok_or(UNAVAILABLE)?;
        let packet = e.request(m.seq, &m.payload);
        let set = stack.sockets(which).ok_or(UNAVAILABLE)?;
        match set
            .get_mut::<icmp::Socket>(h)
            .send_slice(&packet, ip(m.addr))
        {
            Ok(()) => {
                e.sent(m.id, m.seq, now);
                Ok(Reply::Ok)
            }
            Err(icmp::SendError::BufferFull) => Err(BUSY),
            Err(_) => Err(invalid()),
        }
    }

    fn shutdown(
        &mut self,
        s: &mut Socket,
        bytes: &[u8],
        handles: &[Handle],
        sys: &mut impl Sys,
    ) -> Result<Reply, Status> {
        let m = Shutdown::decode(bytes)?;
        let State::Conn(c) = &mut s.state else {
            return Err(invalid());
        };
        if !handles.is_empty() {
            return Err(invalid());
        }
        if m.how & net::SHUT_READ != 0 {
            if let Some(id) = c.close_rx(sys) {
                self.held.release(id);
            }
            s.watching &= !W_RX;
        }
        // Writing: the client closed its write end before it asked; FIN follows once the
        // stream is drained.
        Ok(Reply::Ok)
    }

    /// Pumps every socket once: whether anything moved.
    pub fn pump(&mut self, stack: &mut Stack, sys: &mut impl Sys, now: u64) -> bool {
        let mut moved = false;
        let ids: Vec<SocketId> = self.sockets.keys().copied().collect();
        for id in ids {
            let Some(mut s) = self.sockets.remove(&id) else {
                continue;
            };
            moved |= self.pump_one(&mut s, stack, sys, now);
            if s.gone {
                moved = true;
            }
            self.put_back(s, stack, sys);
        }
        moved
    }

    /// Writes what waits in `s`'s outbox (module docs).
    fn flush(&mut self, s: &mut Socket, sys: &mut impl Sys, now: u64) -> bool {
        let Some(control) = s.control else {
            drop_outbox(s, sys);
            return false;
        };
        if s.watching & W_WRITE != 0 || s.backoff_until.is_some_and(|t| t > now) {
            return false;
        }
        s.backoff_until = None;
        let mut moved = false;
        while let Some(m) = s.outbox.front() {
            // A failed write leaves the handle handed back ours: it stays with the message.
            match sys.channel_write(control, &m.bytes, m.back.as_slice()) {
                Ok(()) => {
                    s.outbox.pop_front();
                    moved = true;
                }
                Err(Error::ShouldWait) => {
                    arm(
                        s,
                        sys,
                        now,
                        W_WRITE,
                        control,
                        SIG_WRITABLE | SIG_PEER_CLOSED,
                        1,
                    );
                    break;
                }
                Err(Error::NoMemory) => {
                    s.backoff_until = Some(now.saturating_add(BACKOFF_NS));
                    break;
                }
                Err(_) => {
                    self.control_gone(s, sys, now);
                    return true;
                }
            }
        }
        moved
    }

    /// Writes one datagram or echo reply event, if it fits now (module docs): whether it was
    /// written.
    fn try_event(&mut self, s: &mut Socket, msg: &[u8], sys: &mut impl Sys, now: u64) -> bool {
        let Some(control) = s.control else {
            return false;
        };
        if !s.outbox.is_empty() || msg.is_empty() {
            self.dropped += 1;
            return false;
        }
        match sys.channel_write(control, msg, &[]) {
            Ok(()) => true,
            Err(Error::ShouldWait | Error::NoMemory) => {
                self.dropped += 1;
                false
            }
            Err(_) => {
                self.control_gone(s, sys, now);
                false
            }
        }
    }

    fn pump_one(
        &mut self,
        s: &mut Socket,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
    ) -> bool {
        let mut moved = false;
        if let Some(kind) = s.pending_error.take() {
            if s.control.is_some() {
                s.outbox.push_back(error_event(kind).into());
                s.ending = true;
            } else {
                s.gone = true;
            }
            moved = true;
        }
        moved |= self.flush(s, sys, now);
        if s.gone {
            return moved;
        }
        let state = std::mem::replace(&mut s.state, State::Done);
        s.state = match state {
            State::Conn(c) => self.pump_conn(s, c, stack, sys, now, &mut moved),
            State::Listening { mut l, mut accepts } => {
                moved |= self.pump_listener(s, &mut l, &mut accepts, stack, sys, now);
                State::Listening { l, accepts }
            }
            State::Udp(mut u) => {
                moved |= self.pump_udp(s, &mut u, stack, sys, now);
                State::Udp(u)
            }
            State::Echo(mut e) => {
                moved |= self.pump_echo(s, &mut e, stack, sys, now);
                State::Echo(e)
            }
            other => other,
        };
        if s.gone {
            return true;
        }
        // The `Error` (or the last reply) is out: the ends close now.
        if s.ending && s.outbox.is_empty() {
            s.ending = false;
            if let State::Conn(mut c) = std::mem::replace(&mut s.state, State::Done) {
                for id in [c.close_rx(sys), c.close_tx(sys)].into_iter().flatten() {
                    self.held.release(id);
                }
                if let Some(h) = c.smol {
                    self.drop_tcp(stack, s.app, c.which, h);
                }
            }
            s.watching &= !(W_RX | W_TX);
            moved = true;
        }
        moved |= self.flush(s, sys, now);
        if let Some(control) = s.control
            && s.watching & W_READ == 0
            && s.outbox.len() < OUTBOX_MAX
            && !s.gone
        {
            arm(
                s,
                sys,
                now,
                W_READ,
                control,
                SIG_READABLE | SIG_PEER_CLOSED,
                0,
            );
        }
        moved
    }

    fn pump_conn(
        &mut self,
        s: &mut Socket,
        mut c: Conn,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
        moved: &mut bool,
    ) -> State {
        if c.detached {
            // Its smoltcp socket went in TIME-WAIT: the tail, then end of input (module docs
            // of `crate::tcp`).
            let mut released = Vec::new();
            let (m, outcome) = c.pump_tail(sys, &mut released);
            *moved |= m;
            for id in released {
                self.held.release(id);
            }
            if outcome == Outcome::Finished {
                self.end_detached(s, &mut c);
                *moved = true;
            }
            if c.rx_wait
                && let Some(rx) = c.rx
            {
                arm(s, sys, now, W_RX, rx.h, SIG_WRITABLE | SIG_PEER_CLOSED, 2);
            }
        } else if let Some(h) = c.smol {
            match stack.sockets(c.which) {
                None => {
                    c.smol = None;
                    if s.control.is_some() {
                        s.pending_error = Some(ErrKind::Reset);
                    }
                }
                Some(set) => {
                    let mut released = Vec::new();
                    let (m, outcome) = c.pump(set, sys, now, &mut released);
                    *moved |= m;
                    for id in released {
                        self.held.release(id);
                    }
                    match outcome {
                        Outcome::Going => {}
                        Outcome::Connected => {
                            // The handshake's timeout ends here: an idle connection is not
                            // aborted (keep-alives are the client's choice).
                            if let Some(h) = c.smol {
                                set.get_mut::<tcp::Socket>(h).set_timeout(None);
                            }
                            if s.control.is_some() {
                                s.outbox
                                    .push_back(encode(64, 0, |b| net::Connected.encode(b)).into());
                            }
                        }
                        Outcome::Failed(kind) => {
                            set.remove(h);
                            self.ledger.release_buffers(s.id, c.buffers);
                            c.buffers = 0;
                            c.smol = None;
                            if s.control.is_some() {
                                s.outbox.push_back(error_event(kind).into());
                                s.ending = true;
                            }
                            *moved = true;
                        }
                        // Its smoltcp socket may be gone already (TIME-WAIT, module docs of
                        // `crate::tcp`).
                        Outcome::Finished if c.detached => {
                            self.end_detached(s, &mut c);
                            *moved = true;
                        }
                        Outcome::Finished => {
                            set.remove(h);
                            self.ledger.release_buffers(s.id, c.buffers);
                            c.buffers = 0;
                            c.smol = None;
                            *moved = true;
                        }
                    }
                    if c.rx_wait
                        && let Some(rx) = c.rx
                    {
                        arm(s, sys, now, W_RX, rx.h, SIG_WRITABLE | SIG_PEER_CLOSED, 2);
                    }
                    if c.tx_wait
                        && let Some(tx) = c.tx
                    {
                        arm(s, sys, now, W_TX, tx.h, SIG_READABLE | SIG_PEER_CLOSED, 3);
                    }
                }
            }
        }
        // A connection whose client is gone ends once smoltcp is done with it, or at its
        // linger's end (module docs).
        if s.control.is_none() {
            let quiet = c.smol.is_none_or(|h| {
                stack.sockets(c.which).is_none_or(|set| {
                    matches!(
                        set.get::<tcp::Socket>(h).state(),
                        tcp::State::Closed | tcp::State::TimeWait
                    )
                })
            });
            if quiet || c.linger_until.is_some_and(|t| t <= now) {
                s.gone = true;
            }
        }
        State::Conn(c)
    }

    /// A [`Conn::detached`] connection finished: its charge, kept for the tail, goes back.
    fn end_detached(&mut self, s: &Socket, c: &mut Conn) {
        self.ledger.release_buffers(s.id, c.buffers);
        c.buffers = 0;
        c.detached = false;
    }

    fn pump_listener(
        &mut self,
        s: &mut Socket,
        l: &mut Listener,
        accepts: &mut VecDeque<PendingAccept>,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
    ) -> bool {
        let (mut moved, gone) = l.sort(stack);
        for q in gone {
            self.drop_tcp(stack, s.app, q.which, q.smol);
            self.ledger.release_buffers(s.id, q.buffers);
        }
        // Accepts whose client gave up go before a connection is handed to one (req. of the
        // Task 4 review: never accept into ends nobody reads).
        moved |= self.sweep_accepts(accepts, sys);
        // No more connections are handed out than the outbox has room for their `Accepted`
        // replies: the rest wait in the queue, their `Accept`s too, for the next pump.
        while !accepts.is_empty() && !l.queue.is_empty() && s.outbox.len() < OUTBOX_MAX {
            let (Some(a), Some(q)) = (accepts.pop_front(), l.queue.pop_front()) else {
                break;
            };
            moved = true;
            let state = stack
                .sockets(q.which)
                .map(|set| set.get::<tcp::Socket>(q.smol).state());
            if matches!(state, None | Some(tcp::State::Closed)) {
                // It ended while it waited: dropped; the accept waits for the next one.
                self.drop_tcp(stack, s.app, q.which, q.smol);
                self.ledger.release_buffers(s.id, q.buffers);
                accepts.push_front(a);
                continue;
            }
            self.ledger.release_buffers(s.id, q.buffers);
            if self.ledger.charge_buffers(a.id, q.buffers).is_err() {
                self.drop_tcp(stack, s.app, q.which, q.smol);
                self.drop_accept(a, sys);
                continue;
            }
            let mut conn = Conn::new(q.which, Some(q.smol), a.rx, a.tx, q.buffers);
            conn.last_state = state.unwrap_or(tcp::State::Established);
            if let Some(set) = stack.sockets(q.which) {
                let sock = set.get_mut::<tcp::Socket>(q.smol);
                // It was made while the listener may have had other options (`spares`).
                s.opts.apply(sock);
                conn.peer = sock.remote_endpoint().map(endpoint);
                conn.local = sock.local_endpoint().map(endpoint);
            }
            let (addr, port) = conn.peer.unwrap_or(([0, 0, 0, 0], 0));
            let mut new = Socket {
                id: a.id,
                app: s.app,
                kind: Kind::TcpStream,
                control: Some(a.control),
                state: State::Conn(conn),
                outbox: VecDeque::new(),
                pending_error: None,
                ending: false,
                backoff_until: None,
                watching: 0,
                opts: s.opts,
                gone: false,
            };
            arm(
                &mut new,
                sys,
                now,
                W_READ,
                a.control,
                SIG_READABLE | SIG_PEER_CLOSED,
                0,
            );
            self.sockets.insert(a.id, new);
            s.outbox
                .push_back(encode(64, a.txid, |b| Accepted { addr, port }.encode(b)).into());
        }
        if let Ok(true) = self.spares(s.id, s.opts, l, stack) {
            moved = true;
        }
        moved
    }

    fn pump_udp(
        &mut self,
        s: &mut Socket,
        u: &mut Udp,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
    ) -> bool {
        udp_sockets(u, stack);
        let mut moved = false;
        for (w, h) in u.smol.clone() {
            while let Some(set) = stack.sockets(w) {
                let Ok((payload, meta)) = set.get_mut::<udp::Socket>(h).recv() else {
                    break;
                };
                moved = true;
                let from = endpoint(meta.endpoint);
                if !u.admits(from) {
                    u.dropped += 1;
                    continue;
                }
                let msg = encode(HEADER_LEN + 16 + payload.len(), 0, |b| {
                    Received {
                        addr: from.0,
                        port: from.1,
                        bytes: payload.to_vec(),
                    }
                    .encode(b)
                });
                if !self.try_event(s, &msg, sys, now) {
                    u.dropped += 1;
                }
                if s.gone || s.control.is_none() {
                    return true;
                }
            }
        }
        moved
    }

    fn pump_echo(
        &mut self,
        s: &mut Socket,
        e: &mut EchoSock,
        stack: &mut Stack,
        sys: &mut impl Sys,
        now: u64,
    ) -> bool {
        let mut moved = false;
        for (w, h) in e.smol.clone() {
            while let Some(set) = stack.sockets(w) {
                let got = match set.get_mut::<icmp::Socket>(h).recv() {
                    Ok((bytes, IpAddress::Ipv4(from))) => {
                        let from = from.octets();
                        e.received(from, bytes, now)
                    }
                    Err(_) => break,
                };
                moved = true;
                let Some(r) = got else {
                    continue;
                };
                let msg = encode(HEADER_LEN + 32 + r.payload.len(), 0, |b| {
                    EchoReply {
                        addr: r.from,
                        id: r.id,
                        seq: r.seq,
                        payload: r.payload.clone(),
                        rtt_us: r.rtt_us,
                    }
                    .encode(b)
                });
                if !self.try_event(s, &msg, sys, now) {
                    e.dropped += 1;
                }
                if s.gone || s.control.is_none() {
                    return true;
                }
            }
        }
        moved
    }
}

/// Asks for the watch `bit` on `h` under `s`'s key `n`, unless it is asked already. A watch
/// that cannot be asked is tried again after [`BACKOFF_NS`].
fn arm(s: &mut Socket, sys: &mut impl Sys, now: u64, bit: u8, h: Handle, signals: u32, n: u64) {
    if s.watching & bit != 0 {
        return;
    }
    match sys.watch(h, signals, key(s.id, n)) {
        Ok(()) => s.watching |= bit,
        Err(_) => s.backoff_until = Some(now.saturating_add(BACKOFF_NS)),
    }
}

/// A peer a socket may send to or connect to: a unicast address and a port.
fn check_peer(addr: Ipv4, port: u16) -> Result<(), Status> {
    if port == 0 || addr == [0, 0, 0, 0] || addr[0] >= 224 {
        Err(invalid())
    } else {
        Ok(())
    }
}

/// Makes `u`'s smoltcp sockets in the interfaces it serves that exist now (`net0` comes after
/// `netd` starts).
fn udp_sockets(u: &mut Udp, stack: &mut Stack) {
    for &w in Udp::serves(u.addr) {
        if u.on(w).is_some() {
            continue;
        }
        let Some(set) = stack.sockets(w) else {
            continue;
        };
        let mut sock = udps::socket();
        sock.set_hop_limit(u.ttl);
        let ep = IpListenEndpoint {
            addr: (u.addr != [0, 0, 0, 0]).then(|| ip(u.addr)),
            port: u.port,
        };
        if sock.bind(ep).is_ok() {
            u.smol.push((w, set.add(sock)));
        }
    }
}

/// `LocalAddr` and `PeerAddr`.
fn addrs(s: &Socket, h: &Header, bytes: &[u8], handles: &[Handle]) -> Result<Reply, Status> {
    // Decoded exactly, so that a reply read back as a request is refused (`request`).
    if h.ordinal == net::LOCAL_ADDR {
        net::LocalAddr::decode(bytes)?;
    } else {
        net::PeerAddr::decode(bytes)?;
    }
    if !handles.is_empty() {
        return Err(invalid());
    }
    let unbound = ([0, 0, 0, 0], 0);
    let (addr, port) = if h.ordinal == net::LOCAL_ADDR {
        match &s.state {
            State::Fresh => unbound,
            State::Bound { addr, port } => (*addr, *port),
            State::Listening { l, .. } => (l.addr, l.port),
            State::Conn(c) => c.local.ok_or_else(invalid)?,
            State::Udp(u) => (u.addr, u.port),
            State::Echo(_) | State::Done => return Err(invalid()),
        }
    } else {
        match &s.state {
            State::Conn(c) => c.peer.ok_or_else(invalid)?,
            State::Udp(u) => u.connected.ok_or_else(invalid)?,
            _ => return Err(invalid()),
        }
    };
    Ok(Reply::Body(if h.ordinal == net::LOCAL_ADDR {
        encode(64, h.txid, |b| LocalAddrReply { addr, port }.encode(b))
    } else {
        encode(64, h.txid, |b| PeerAddrReply { addr, port }.encode(b))
    }))
}

/// `SetOption`: each option's range, and which sockets take it. Buffer sizes are taken only
/// before the TCP socket's smoltcp sockets exist (smoltcp's buffers are fixed once made);
/// they are charged when those are made.
fn set_option(
    s: &mut Socket,
    bytes: &[u8],
    handles: &[Handle],
    stack: &mut Stack,
) -> Result<Reply, Status> {
    let m = SetOption::decode(bytes)?;
    if !handles.is_empty() {
        return Err(invalid());
    }
    let tcp_kind = matches!(s.kind, Kind::TcpStream | Kind::TcpListener);
    let v = m.value;
    match m.option {
        Opt::NoDelay | Opt::KeepAliveS if !tcp_kind => return Err(UNSUPPORTED),
        Opt::NoDelay if v > 1 => return Err(invalid()),
        Opt::NoDelay => s.opts.nodelay = v == 1,
        Opt::KeepAliveS if v > 7200 => return Err(invalid()),
        Opt::KeepAliveS => s.opts.keepalive_s = v,
        Opt::Ttl if !(1..=255).contains(&v) => return Err(invalid()),
        // At most 255: fits.
        Opt::Ttl => s.opts.ttl = Some(v as u8),
        Opt::RecvBuffer | Opt::SendBuffer if !tcp_kind => return Err(UNSUPPORTED),
        Opt::RecvBuffer | Opt::SendBuffer => {
            let size = usize::try_from(v).map_err(|_| invalid())?;
            if !(TCP_BUFFER_MIN..=TCP_BUFFER_MAX).contains(&size)
                || !matches!(s.state, State::Fresh | State::Bound { .. })
            {
                return Err(invalid());
            }
            if m.option == Opt::RecvBuffer {
                s.opts.recv_buffer = size;
            } else {
                s.opts.send_buffer = size;
            }
        }
    }
    // What smoltcp keeps per socket applies at once, but for a listener's: that goes to its
    // connections as they are accepted (`pump_listener`), and to listening sockets made later.
    let ttl = s.opts.ttl;
    match &mut s.state {
        State::Conn(c) => {
            if let (Some(h), Some(set)) = (c.smol, stack.sockets(c.which)) {
                s.opts.apply(set.get_mut::<tcp::Socket>(h));
            }
        }
        State::Udp(u) => {
            u.ttl = ttl;
            for &(w, h) in &u.smol {
                if let Some(set) = stack.sockets(w) {
                    set.get_mut::<udp::Socket>(h).set_hop_limit(ttl);
                }
            }
        }
        State::Echo(e) => {
            e.ttl = ttl;
            for &(w, h) in &e.smol {
                if let Some(set) = stack.sockets(w) {
                    set.get_mut::<icmp::Socket>(h).set_hop_limit(ttl);
                }
            }
        }
        _ => {}
    }
    Ok(Reply::Ok)
}

/// Drops what waits in `s`'s outbox, unwritten: a handle a message would have handed back is
/// closed (the client is gone, or closed the socket).
fn drop_outbox(s: &mut Socket, sys: &mut impl Sys) {
    for m in s.outbox.drain(..) {
        if let Some(h) = m.back {
            sys.close(h);
        }
    }
}

/// One turn of the loop (module docs): polls the interfaces and pumps the sockets while
/// anything moves, at most [`ROUNDS`] times; past that the table asks for the next turn at
/// once ([`Table::poll_at`]). smoltcp sockets aborted last round are removed after the poll
/// that sends their RST.
pub fn turn(stack: &mut Stack, table: &mut Table, sys: &mut impl Sys, now: u64) {
    table.again = false;
    for _ in 0..ROUNDS {
        stack.poll_for(sys, now, &|flow| table.share_of(flow));
        for d in table.dying.drain(..) {
            if let Some(set) = stack.sockets(d.which) {
                set.remove(d.h);
            }
        }
        if !table.pump(stack, sys, now) && table.dying.is_empty() {
            return;
        }
    }
    table.again = true;
}

#[cfg(test)]
mod tests {
    //! Task 7's tests: the table over a fake kernel ([`Fake`]), with smoltcp over `lo` and,
    //! for `net0`, a peer interface joined to the fake driver by a wire. [`next_hops`] holds
    //! the tests of NET11.

    mod next_hops;

    use std::collections::VecDeque;

    use smoltcp::iface::{Config, Interface, SocketSet};
    use smoltcp::phy::{self, DeviceCapabilities, Medium};
    use smoltcp::time::Instant;
    use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr, Ipv4Cidr};
    use sumi_abi::{
        HANDLE_KIND_CHANNEL, HANDLE_KIND_PORT, HandleInfo, STREAM_ONE_WAY, STREAM_READ_END_RIGHTS,
        STREAM_WRITE_END_RIGHTS, StreamInfo,
    };
    use sumi_proto::netdev;
    use sumi_proto::{OK, header::Header};

    use super::*;
    use crate::conf::parse;
    use crate::configure::{FileRead, Outcome, Settings};
    use crate::conns::{Access, Answer, Conns, GRANTS_PER_APP};
    use crate::device::testing::{info_reply, last, received, sent, sent_on, status_reply};
    use crate::device::{HDR_LEN, SLOT_SIZE};
    use crate::limits::{BUFFERS_PER_APP, BUFFERS_TOTAL};
    use crate::sys::Fake;
    use crate::tcp::TCP_BUFFER;

    const APP: u64 = 7;
    const MS: u64 = 1_000_000;
    const CONN: u64 = 9;
    const LO: Ipv4 = [127, 0, 0, 1];
    /// Task 8: connection keys, as the server numbers them.
    const PLAIN: u64 = 1 << 50;
    const ADMIN: u64 = PLAIN + 1;
    const GRANT_L: u64 = PLAIN + 2;
    const GRANT_C: u64 = PLAIN + 3;
    /// `with_net0`'s `/etc/net.conf`.
    const NET0_STATIC: &str = "net0 = static 10.0.2.15/24 gateway 10.0.2.2\n";
    const TCP_8080: ListenGrant = ListenGrant {
        proto: Proto::Tcp,
        port: 8080,
    };

    fn enc(f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
        let mut b = vec![0u8; 70_000];
        let n = f(&mut b).unwrap();
        b.truncate(n);
        b
    }

    /// The peer's device on the wire: frames to it, frames from it.
    #[derive(Default)]
    struct PeerDev {
        rx: VecDeque<Vec<u8>>,
        tx: VecDeque<Vec<u8>>,
    }

    struct PeerRx(Vec<u8>);
    impl phy::RxToken for PeerRx {
        fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
            f(&self.0)
        }
    }
    struct PeerTx<'a>(&'a mut VecDeque<Vec<u8>>);
    impl phy::TxToken for PeerTx<'_> {
        fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
            let mut b = vec![0u8; len];
            let r = f(&mut b);
            self.0.push_back(b);
            r
        }
    }
    impl phy::Device for PeerDev {
        type RxToken<'a> = PeerRx;
        type TxToken<'a> = PeerTx<'a>;
        fn receive(&mut self, _: Instant) -> Option<(PeerRx, PeerTx<'_>)> {
            let f = self.rx.pop_front()?;
            Some((PeerRx(f), PeerTx(&mut self.tx)))
        }
        fn transmit(&mut self, _: Instant) -> Option<PeerTx<'_>> {
            Some(PeerTx(&mut self.tx))
        }
        fn capabilities(&self) -> DeviceCapabilities {
            let mut c = DeviceCapabilities::default();
            c.medium = Medium::Ethernet;
            c.max_transmission_unit = 1514;
            c
        }
    }

    /// A machine on `net0`'s wire (10.0.2.2), joined to the fake driver.
    struct Wire {
        iface: Interface,
        dev: PeerDev,
        sockets: SocketSet<'static>,
        rx_free: VecDeque<u32>,
        seen: usize,
        /// The protocol and destination of every IPv4 packet `net0` sent.
        sent: Vec<(u8, Ipv4)>,
        /// The driver's connection: another one after a driver restart.
        conn: u64,
        /// Every frame `net0` sent, and when.
        frames: Vec<(u64, Vec<u8>)>,
        /// The addresses nobody answers ARP for.
        absent: fn(Ipv4) -> bool,
    }

    /// The harness: the stack, the table and the fake kernel, with a clock.
    struct H {
        stack: Stack,
        /// The running settings and what `/etc/net.conf` held at the start, as the program
        /// keeps them beside the stack (milestone 4 Task 2).
        settings: Settings,
        table: Table,
        fake: Fake,
        now: u64,
        next: u64,
        next_stream: u64,
        next_txid: u32,
        seen: usize,
        pending: Vec<(u64, u32, u64)>,
        wire: Option<Wire>,
        /// Whether `run` may move the clock.
        clock: bool,
    }

    /// Every test over the harness checks at its end that no handle was closed twice or
    /// closed after it was sent (`Fake::double_closed`).
    impl Drop for H {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                assert!(
                    self.fake.double_closed.is_empty(),
                    "closed twice or after being sent: {:?}",
                    self.fake.double_closed
                );
            }
        }
    }

    fn inst(ns: u64) -> Instant {
        Instant::from_micros((ns / 1000) as i64)
    }

    impl H {
        fn new() -> H {
            H::started_from(FileRead::Missing)
        }

        /// `netd` as it starts from what `/etc/net.conf` held, with no device: the stack runs
        /// the settings, as in the program.
        fn started_from(file: FileRead) -> H {
            let now = 1_000 * MS;
            let settings = Settings::new(file);
            H {
                stack: Stack::new(settings.running(), 1, now),
                settings,
                table: Table::new(0x5eed_0000_0000),
                fake: Fake {
                    now,
                    next_handle: 900_000,
                    ..Fake::default()
                },
                now,
                next: 100,
                next_stream: 1,
                next_txid: 1,
                seen: 0,
                pending: Vec::new(),
                wire: None,
                clock: true,
            }
        }

        /// With `net0` up at 10.0.2.15/24 and a peer at 10.0.2.2 on its wire.
        fn with_net0() -> H {
            H::with_net0_file(NET0_STATIC)
        }

        /// As [`H::with_net0`], with `text` for `/etc/net.conf`.
        fn with_net0_file(text: &str) -> H {
            H::with_net0_from(FileRead::Read(parse(text).unwrap()))
        }

        /// As [`H::started_from`], with `net0` up and the peer on its wire.
        fn with_net0_from(file: FileRead) -> H {
            let mut h = H::started_from(file);
            h.stack.attach(&mut h.fake, Handle(CONN)).unwrap();
            let (info, _, _) = last(&h.fake, CONN, netdev::GET_INFO);
            let (attach, _, _) = last(&h.fake, CONN, netdev::ATTACH_POOL);
            h.stack
                .driver_message(&mut h.fake, &info_reply(&info, true), h.now);
            h.stack
                .driver_message(&mut h.fake, &status_reply(&attach, OK), h.now);
            let mut dev = PeerDev::default();
            let config = Config::new(HardwareAddress::Ethernet(EthernetAddress([
                0x52, 0x54, 0, 0, 0, 2,
            ])));
            let mut iface = Interface::new(config, &mut dev, inst(h.now));
            iface.update_ip_addrs(|a| {
                let _ = a.push(IpCidr::Ipv4(Ipv4Cidr::new(
                    Ipv4Address::new(10, 0, 2, 2),
                    24,
                )));
            });
            h.wire = Some(Wire {
                iface,
                dev,
                sockets: SocketSet::new(Vec::new()),
                rx_free: VecDeque::new(),
                seen: 0,
                sent: Vec::new(),
                conn: CONN,
                frames: Vec::new(),
                absent: |_| false,
            });
            h.run();
            h
        }

        fn handle(&mut self) -> Handle {
            self.next += 1;
            Handle(self.next)
        }

        fn socket(&mut self, kind: Kind) -> Handle {
            self.socket_for(APP, kind).unwrap()
        }

        fn socket_for(&mut self, app: u64, kind: Kind) -> Result<Handle, Status> {
            let c = self.handle();
            self.table.open(&mut self.fake, app, kind, c).map(|()| c)
        }

        /// A channel end the client holds whose `handle_info` says `id` and `peer`.
        fn chan_end(&mut self, id: u64, peer: u64) -> Handle {
            let h = self.handle();
            self.fake.handle_infos.insert(
                h.0,
                HandleInfo {
                    kind: HANDLE_KIND_CHANNEL,
                    rights: 0,
                    id,
                    peer,
                },
            );
            h
        }

        /// A listen grant allowing `g` for `app`, served by the table (as `Conns::grant_served`
        /// records it): its client end, as the holder shows it in a `Bind`.
        fn listen_grant(&mut self, app: u64, g: ListenGrant) -> Handle {
            self.next += 2;
            let end = 1_000_000 + self.next;
            self.table.listen_grants_mut().served(end, app, g);
            self.chan_end(end + 1, end)
        }

        /// The handles netd wrote with the reply to `txid` on `control`.
        fn reply_handles(&self, control: Handle, txid: u32) -> Vec<u64> {
            self.fake
                .sent
                .iter()
                .find(|(c, b, _)| *c == control.0 && Header::decode(b).unwrap().txid == txid)
                .map(|(_, _, hs)| hs.clone())
                .unwrap_or_else(|| panic!("no reply to {txid} on {control:?}"))
        }

        /// Two one-way streams' far ends as a client hands them: the receive stream's write
        /// end (room for `cap` bytes) and the send stream's read end.
        fn ends(&mut self, cap: usize) -> (Handle, Handle) {
            let (rx, tx) = (self.handle(), self.handle());
            let one_way = STREAM_ONE_WAY as u32;
            let info = |id, end, rights| StreamInfo {
                id,
                end,
                flags: one_way,
                rights,
                reserved: 0,
            };
            let (r, t) = (self.next_stream, self.next_stream + 1);
            self.next_stream += 2;
            self.fake
                .infos
                .insert(rx.0, info(r, 0, STREAM_WRITE_END_RIGHTS));
            self.fake
                .infos
                .insert(tx.0, info(t, 1, STREAM_READ_END_RIGHTS));
            self.fake.streams.insert(rx.0, (VecDeque::new(), cap));
            self.fake
                .streams
                .insert(tx.0, (VecDeque::new(), usize::MAX));
            (rx, tx)
        }

        /// Queues a request on `control` (its `txid` set) and runs until things settle.
        fn send(&mut self, control: Handle, mut msg: Vec<u8>, handles: &[Handle]) -> u32 {
            let txid = self.next_txid;
            self.next_txid += 1;
            set_txid(&mut msg, txid).unwrap();
            self.fake
                .inbox
                .entry(control.0)
                .or_default()
                .push_back((msg, handles.to_vec()));
            self.run();
            txid
        }

        /// The messages `netd` wrote on `control`: (header, bytes).
        fn out(&self, control: Handle) -> Vec<(Header, Vec<u8>)> {
            self.fake
                .sent
                .iter()
                .filter(|(c, _, _)| *c == control.0)
                .map(|(_, b, _)| (Header::decode(b).unwrap(), b.clone()))
                .collect()
        }

        /// The reply to `txid` on `control`.
        fn reply(&self, control: Handle, txid: u32) -> (Header, Vec<u8>) {
            self.out(control)
                .into_iter()
                .find(|(h, _)| h.txid == txid)
                .unwrap_or_else(|| panic!("no reply to {txid} on {control:?}"))
        }

        fn status(&self, control: Handle, txid: u32) -> Status {
            self.reply(control, txid).0.status
        }

        /// The events (`txid` 0) `netd` wrote on `control`, by ordinal.
        fn events(&self, control: Handle) -> Vec<(u32, Vec<u8>)> {
            self.out(control)
                .into_iter()
                .filter(|(h, _)| h.txid == 0)
                .map(|(h, b)| (h.ordinal, b))
                .collect()
        }

        fn closed(&self, h: Handle) -> bool {
            self.fake.closed.contains(&h.0)
        }

        /// Whether the condition a watch waits for holds now.
        fn ready(&self, h: u64, signals: u32) -> bool {
            if self.fake.peer_closed.contains(&h) && signals & SIG_PEER_CLOSED != 0 {
                return true;
            }
            match self.fake.streams.get(&h) {
                Some((bytes, cap)) => {
                    (signals & SIG_READABLE != 0 && !bytes.is_empty())
                        || (signals & SIG_WRITABLE != 0 && bytes.len() < *cap)
                }
                None => {
                    (signals & SIG_READABLE != 0
                        && self.fake.inbox.get(&h).is_some_and(|q| !q.is_empty()))
                        || (signals & SIG_WRITABLE != 0
                            && !self.fake.channel_refusal.contains_key(&h))
                }
            }
        }

        /// Delivers the packets of every watch whose condition holds: whether any was.
        fn deliver(&mut self) -> bool {
            self.pending
                .extend(self.fake.watches[self.seen..].iter().copied());
            self.seen = self.fake.watches.len();
            let mut any = false;
            for (h, signals, key) in std::mem::take(&mut self.pending) {
                if self.fake.closed.contains(&h) {
                    continue;
                }
                if self.ready(h, signals) {
                    self.table
                        .packet(key, &mut self.stack, &mut self.fake, self.now);
                    any = true;
                } else {
                    self.pending.push((h, signals, key));
                }
            }
            any
        }

        /// Moves frames between `net0`'s fake driver and the peer: whether any moved.
        fn wire(&mut self) -> bool {
            let Some(w) = &mut self.wire else {
                return false;
            };
            let mut moved = false;
            let pool = self.fake.pools_made.last().unwrap().0;
            let msgs = sent_on(&self.fake, w.conn, w.seen);
            w.seen = self.fake.sent.len();
            for (h, b, _) in msgs {
                match h.ordinal {
                    netdev::TRANSMIT => {
                        let frames = netdev::Transmit::decode(&b).unwrap().frames;
                        let mut slots = Vec::new();
                        for f in frames {
                            let at = (f.slot * SLOT_SIZE) as usize + HDR_LEN;
                            let bytes =
                                self.fake.pools[&pool][at..at + usize::from(f.len)].to_vec();
                            if bytes[12..14] == [0x08, 0x00] {
                                w.sent.push((bytes[23], bytes[30..34].try_into().unwrap()));
                            }
                            // Nothing smoltcp says of its next hop reaches the wire.
                            assert_ne!(bytes[..6], crate::onehop::HOP_MAC);
                            let asked = bytes[12..14] == [8, 6] && bytes[20..22] == [0, 1];
                            assert!(!asked || bytes[38..42] != bytes[28..32]);
                            w.frames.push((self.now, bytes.clone()));
                            w.dev.rx.push_back(bytes);
                            slots.push(f.slot);
                        }
                        self.stack
                            .driver_message(&mut self.fake, &status_reply(&h, OK), self.now);
                        self.stack
                            .driver_message(&mut self.fake, &sent(&slots), self.now);
                        moved = true;
                    }
                    netdev::POST_RX => {
                        w.rx_free.extend(netdev::PostRx::decode(&b).unwrap().slots);
                        self.stack
                            .driver_message(&mut self.fake, &status_reply(&h, OK), self.now);
                    }
                    _ => {}
                }
            }
            let absent = w.absent;
            w.dev
                .rx
                .retain(|f| f[12..14] != [0x08, 0x06] || !absent(f[38..42].try_into().unwrap()));
            w.iface.poll(inst(self.now), &mut w.dev, &mut w.sockets);
            while let Some(frame) = w.dev.tx.pop_front() {
                let Some(slot) = w.rx_free.pop_front() else {
                    w.dev.tx.push_front(frame);
                    break;
                };
                crate::device::testing::deliver(&mut self.fake, pool, slot, &frame);
                self.stack.driver_message(
                    &mut self.fake,
                    &received(&[(slot, frame.len() as u16)]),
                    self.now,
                );
                moved = true;
            }
            moved
        }

        /// One turn, as the program runs it after a packet.
        fn turn(&mut self) {
            turn(&mut self.stack, &mut self.table, &mut self.fake, self.now);
        }

        /// Runs until nothing moves, moving the clock to the next deadline within 2 s.
        fn run(&mut self) {
            for _ in 0..400 {
                self.turn();
                let delivered = self.deliver();
                let wired = self.wire();
                if delivered || wired {
                    continue;
                }
                let mut at = [self.stack.poll_at(self.now), self.table.poll_at(self.now)]
                    .into_iter()
                    .flatten()
                    .min();
                if let Some(w) = &mut self.wire
                    && let Some(p) = w.iface.poll_at(inst(self.now), &w.sockets)
                {
                    let p = (p.total_micros() as u64) * 1000;
                    at = Some(at.map_or(p, |a| a.min(p)));
                }
                match at {
                    Some(t) if self.clock && t > self.now && t <= self.now + 2_000 * MS => {
                        self.now = t;
                        self.fake.now = t;
                    }
                    _ => return,
                }
            }
        }

        fn advance(&mut self, ns: u64) {
            self.now += ns;
            self.fake.now = self.now;
            self.run();
        }

        /// A TCP listener on `addr:port` with `backlog`, bound showing a listen grant for
        /// `port` if `grant` (handed back).
        fn listener(&mut self, addr: Ipv4, port: u16, backlog: u16, grant: bool) -> Handle {
            let g = grant.then(|| {
                self.listen_grant(
                    APP,
                    ListenGrant {
                        proto: Proto::Tcp,
                        port,
                    },
                )
            });
            let l = self.socket(Kind::TcpListener);
            let t = self.send(l, enc(|b| Bind { addr, port }.encode(b)), g.as_slice());
            assert_eq!(self.status(l, t), OK, "bind");
            assert_eq!(
                self.reply_handles(l, t),
                g.iter().map(|h| h.0).collect::<Vec<_>>()
            );
            let t = self.send(l, enc(|b| net::Listen { backlog }.encode(b)), &[]);
            assert_eq!(self.status(l, t), OK, "listen");
            l
        }

        /// A TCP connect to `addr:port`: (control, rx, tx), its reply's status.
        fn connect(
            &mut self,
            addr: Ipv4,
            port: u16,
            cap: usize,
        ) -> (Handle, Handle, Handle, Status) {
            let c = self.socket(Kind::TcpStream);
            let (rx, tx) = self.ends(cap);
            let t = self.send(c, enc(|b| Connect { addr, port }.encode(b)), &[rx, tx]);
            let st = self.status(c, t);
            (c, rx, tx, st)
        }

        /// An `Accept` on `l`: the new socket's (control, rx, tx) and the `txid`.
        fn accept(&mut self, l: Handle, cap: usize) -> (Handle, Handle, Handle, u32) {
            let c = self.handle();
            let (rx, tx) = self.ends(cap);
            let t = self.send(l, enc(|b| Accept.encode(b)), &[c, rx, tx]);
            (c, rx, tx, t)
        }

        fn write(&mut self, tx: Handle, bytes: &[u8]) {
            self.fake.streams.get_mut(&tx.0).unwrap().0.extend(bytes);
            self.run();
        }

        fn take(&mut self, rx: Handle) -> Vec<u8> {
            let b = self
                .fake
                .streams
                .get_mut(&rx.0)
                .unwrap()
                .0
                .drain(..)
                .collect();
            self.run();
            b
        }

        fn held_in(&self, rx: Handle) -> usize {
            self.fake.streams[&rx.0].0.len()
        }

        /// The connection behind `control`.
        fn conn(&self, control: Handle) -> &Conn {
            self.table
                .sockets
                .values()
                .find_map(|s| match &s.state {
                    State::Conn(c) if s.control == Some(control) => Some(c),
                    _ => None,
                })
                .expect("a connection")
        }

        fn local(&mut self, control: Handle) -> (Ipv4, u16) {
            let t = self.send(control, enc(|b| net::LocalAddr.encode(b)), &[]);
            let r = LocalAddrReply::decode(&self.reply(control, t).1).unwrap();
            (r.addr, r.port)
        }
    }

    /// An established loopback pair: listener, the client (control, rx, tx), the accepted
    /// side (control, rx, tx).
    fn pair(h: &mut H, port: u16, cap: usize) -> (Handle, [Handle; 3], [Handle; 3]) {
        let l = h.listener(LO, port, 4, false);
        let (ac, arx, atx, st) = h.connect(LO, port, cap);
        assert_eq!(st, OK);
        let (bc, brx, btx, t) = h.accept(l, cap);
        let accepted = Accepted::decode(&h.reply(l, t).1).unwrap();
        assert_eq!(accepted.addr, LO);
        assert!(h.events(ac).iter().any(|(o, _)| *o == net::CONNECTED));
        (l, [ac, arx, atx], [bc, brx, btx])
    }

    #[test]
    fn loopback_tcp_round_trip() {
        let mut h = H::new();
        let (_l, [ac, arx, atx], [bc, brx, btx]) = pair(&mut h, 8080, 1 << 20);
        h.write(atx, b"hello");
        assert_eq!(h.take(brx), b"hello");
        h.write(btx, b"world");
        assert_eq!(h.take(arx), b"world");
        // Both ends agree on the addresses; the client's port is ephemeral.
        let (addr, port) = h.local(ac);
        assert_eq!(addr, LO);
        assert!(port >= crate::ports::EPHEMERAL_FIRST);
        let t = h.send(bc, enc(|b| net::PeerAddr.encode(b)), &[]);
        let peer = PeerAddrReply::decode(&h.reply(bc, t).1).unwrap();
        assert_eq!((peer.addr, peer.port), (LO, port));
        // An accept made before the connection works as well as one made after.
        let l2 = h.listener(LO, 8081, 4, false);
        let (cc, _, _, t) = h.accept(l2, 4096);
        let (_dc, _, _, st) = h.connect(LO, 8081, 4096);
        assert_eq!(st, OK);
        assert_eq!(h.status(l2, t), OK);
        let _ = cc;
    }

    /// Review Focus 1: a client that never reads its receive stream closes that socket's
    /// window; other sockets go on, and reading again lets the bytes through.
    #[test]
    fn full_rx_stream_closes_the_window() {
        let mut h = H::new();
        let (_l, [_ac, _arx, atx], [bc, brx, _btx]) = pair(&mut h, 8080, 4096);
        let total = 300 << 10;
        let data: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        h.write(atx, &data);
        // The client's ring is full and smoltcp's receive buffer is full: the window is shut.
        assert_eq!(h.held_in(brx), 4096);
        let c = h.conn(bc);
        assert!(c.rx_wait);
        let (which, smol) = (c.which, c.smol.unwrap());
        let recv_queue = h
            .stack
            .sockets(which)
            .unwrap()
            .get::<tcp::Socket>(smol)
            .recv_queue();
        assert_eq!(recv_queue, TCP_BUFFER);
        // The sender stopped reading its client's ring: most of it still waits there.
        let left = h.fake.streams[&atx.0].0.len();
        assert!(left >= total - 4096 - 2 * TCP_BUFFER - 4096, "{left}");
        // A watch for room on the full ring is asked for.
        assert!(
            h.pending
                .iter()
                .any(|&(x, s, _)| x == brx.0 && s & SIG_WRITABLE != 0)
        );
        // Another connection still moves.
        let (_l2, [_cc, _crx, ctx], [_dc, drx, _dtx]) = pair(&mut h, 9090, 4096);
        h.write(ctx, b"ping");
        assert_eq!(h.take(drx), b"ping");
        // Reading again lets everything through, in order.
        let mut got = Vec::new();
        for _ in 0..1000 {
            got.extend(h.take(brx));
            if got.len() == total {
                break;
            }
        }
        assert_eq!(got.len(), total);
        assert!(got == data);
    }

    /// Review Focus 1: an `Error` the control channel cannot take now is written later (after
    /// `ShouldWait` when it is writable, after `NoMemory` a second later); the stream ends stay
    /// open until it is queued.
    #[test]
    fn error_event_waits_for_room() {
        for refusal in [Error::ShouldWait, Error::NoMemory] {
            let mut h = H::new();
            let c = h.socket(Kind::TcpStream);
            let (rx, tx) = h.ends(4096);
            h.fake.channel_refusal.insert(c.0, refusal);
            h.clock = false;
            let t = h.send(
                c,
                enc(|b| Connect { addr: LO, port: 9 }.encode(b)),
                &[rx, tx],
            );
            // Refused at once (no listener), but nothing could be written.
            assert!(h.out(c).is_empty());
            assert!(!h.closed(rx) && !h.closed(tx), "{refusal:?}");
            assert!(h.table.held().holds(h.fake.infos[&rx.0].id));
            if refusal == Error::ShouldWait {
                assert!(
                    h.pending
                        .iter()
                        .any(|&(x, s, _)| x == c.0 && s & SIG_WRITABLE != 0)
                );
            } else {
                assert_eq!(h.table.poll_at(h.now), Some(h.now + BACKOFF_NS));
            }
            h.fake.channel_refusal.remove(&c.0);
            h.clock = true;
            h.advance(BACKOFF_NS);
            // The reply, then the `Error`, and only then the ends close.
            let out = h.out(c);
            assert_eq!(out[0].0.txid, t);
            assert_eq!(out[0].0.status, OK);
            assert_eq!(out[1].0.ordinal, net::ERROR);
            assert_eq!(
                net::Error::decode(&out[1].1).unwrap().kind,
                ErrKind::Refused
            );
            assert!(h.closed(rx) && h.closed(tx));
            assert!(!h.table.held().holds(h.fake.infos[&rx.0].id));
        }
    }

    /// The peer's FIN closes the client's receive stream only once every byte before it is in
    /// the ring.
    #[test]
    fn fin_after_all_bytes() {
        let mut h = H::new();
        let (_l, [_ac, _arx, atx], [_bc, brx, _btx]) = pair(&mut h, 8080, 8192);
        let total = 100 << 10;
        let data: Vec<u8> = (0..total).map(|i| (i % 253) as u8).collect();
        h.fake.streams.get_mut(&atx.0).unwrap().0.extend(&data);
        // The client closes its send stream after writing: FIN once it is drained.
        h.fake.peer_closed.push(atx.0);
        h.run();
        let mut got = Vec::new();
        for _ in 0..1000 {
            assert!(!h.closed(brx) || got.len() + h.held_in(brx) == total);
            got.extend(h.take(brx));
            if h.closed(brx) && h.held_in(brx) == 0 {
                break;
            }
        }
        assert!(h.closed(brx), "end of input after the bytes");
        assert_eq!(got.len(), total);
        assert!(got == data);
        // The sender's send stream was let go once drained.
        assert!(h.closed(atx));
    }

    /// NET4: with no listener, a connection is answered RST: the client reads `Refused`.
    #[test]
    fn no_listener_answers_rst() {
        let mut h = H::new();
        let (c, rx, tx, st) = h.connect(LO, 7, 4096);
        assert_eq!(st, OK);
        let events = h.events(c);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, net::ERROR);
        assert_eq!(
            net::Error::decode(&events[0].1).unwrap().kind,
            ErrKind::Refused
        );
        assert!(h.closed(rx) && h.closed(tx));
        // Its buffers went with it.
        assert_eq!(h.table.ledger().buffers(APP), 0);
    }

    /// NET4: a UDP socket bound without a grant (0.0.0.0, an ephemeral port) takes datagrams
    /// only from peers it sent to.
    #[test]
    fn udp_from_unknown_peer_is_dropped() {
        let mut h = H::new();
        let server = h.socket(Kind::Udp);
        let t = h.send(
            server,
            enc(|b| {
                Bind {
                    addr: LO,
                    port: 5353,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(server, t), OK);
        let client = h.socket(Kind::Udp);
        let t = h.send(
            client,
            enc(|b| {
                Bind {
                    addr: [0, 0, 0, 0],
                    port: 0,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(client, t), OK);
        let (addr, port) = h.local(client);
        assert_eq!(addr, [0, 0, 0, 0]);
        let stranger = h.socket(Kind::Udp);
        let t = h.send(
            stranger,
            enc(|b| {
                Bind {
                    addr: LO,
                    port: 6000,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(stranger, t), OK);
        let datagram = |addr, port, bytes: &[u8]| {
            enc(|b| {
                SendTo {
                    addr,
                    port,
                    bytes: bytes.to_vec(),
                }
                .encode(b)
            })
        };
        // A stranger first: dropped.
        let t = h.send(stranger, datagram(LO, port, b"knock"), &[]);
        assert_eq!(h.status(stranger, t), OK);
        assert!(h.events(client).is_empty());
        // The client asks the server; the server (on loopback, any sender) gets it and
        // answers; the answer gets in.
        let t = h.send(client, datagram(LO, 5353, b"query"), &[]);
        assert_eq!(h.status(client, t), OK);
        let got = h.events(server);
        assert_eq!(got.len(), 1);
        let r = Received::decode(&got[0].1).unwrap();
        assert_eq!((r.addr, r.port, &r.bytes[..]), (LO, port, &b"query"[..]));
        let t = h.send(server, datagram(LO, port, b"answer"), &[]);
        assert_eq!(h.status(server, t), OK);
        // The stranger again: still dropped; only the server's answer is there.
        let t = h.send(stranger, datagram(LO, port, b"knock"), &[]);
        assert_eq!(h.status(stranger, t), OK);
        let got = h.events(client);
        assert_eq!(got.len(), 1);
        let r = Received::decode(&got[0].1).unwrap();
        assert_eq!((r.addr, r.port, &r.bytes[..]), (LO, 5353, &b"answer"[..]));
        let State::Udp(u) = &h
            .table
            .sockets
            .values()
            .find(|s| s.control == Some(client))
            .unwrap()
            .state
        else {
            panic!("udp")
        };
        assert_eq!(u.dropped, 2);
        // No `Error` event ever: nothing about a datagram ends the socket.
        assert!(h.events(client).iter().all(|(o, _)| *o != net::ERROR));
    }

    /// NET8: only echo replies with the socket's own identifier, to a request still waiting,
    /// reach it, with the client's id put back.
    #[test]
    fn echo_reply_only_to_its_id() {
        let mut h = H::new();
        let e1 = h.socket(Kind::Echo);
        let e2 = h.socket(Kind::Echo);
        let ident = |h: &H, c: Handle| match &h
            .table
            .sockets
            .values()
            .find(|s| s.control == Some(c))
            .unwrap()
            .state
        {
            State::Echo(e) => e.ident,
            _ => panic!("echo"),
        };
        let (i1, i2) = (ident(&h, e1), ident(&h, e2));
        assert_ne!(i1, i2);
        // A responder on `lo` (its replies come beside netd's own automatic ones).
        let mut responder = echo::socket(i1);
        responder.set_hop_limit(None);
        let r = h.stack.sockets(Which::Lo).unwrap().add(responder);
        let echo_msg = |id, seq, payload: &[u8]| {
            enc(|b| {
                net::Echo {
                    addr: LO,
                    id,
                    seq,
                    payload: payload.to_vec(),
                }
                .encode(b)
            })
        };
        let t = h.send(e1, echo_msg(7, 1, b"one"), &[]);
        assert_eq!(h.status(e1, t), OK);
        let t = h.send(e2, echo_msg(7, 1, b"two"), &[]);
        assert_eq!(h.status(e2, t), OK);
        // The responder saw e1's request with e1's wire identifier, not the client's 7.
        let set = h.stack.sockets(Which::Lo).unwrap();
        let (req, _) = set
            .get_mut::<icmp::Socket>(r)
            .recv()
            .map(|(b, a)| (b.to_vec(), a))
            .unwrap();
        let p = smoltcp::wire::Icmpv4Packet::new_checked(&req[..]).unwrap();
        let repr = smoltcp::wire::Icmpv4Repr::parse(&p, &Default::default()).unwrap();
        assert!(
            matches!(repr, smoltcp::wire::Icmpv4Repr::EchoRequest { ident, seq_no: 1, .. } if ident == i1)
        );
        // Replies: e1's (once, then again), one to a seq never sent, one with nobody's
        // identifier, e2's, and a request carrying e1's identifier.
        let reply = |ident, seq_no, data: &[u8]| {
            let repr = smoltcp::wire::Icmpv4Repr::EchoReply {
                ident,
                seq_no,
                data,
            };
            let mut b = vec![0u8; repr.buffer_len()];
            repr.emit(
                &mut smoltcp::wire::Icmpv4Packet::new_unchecked(&mut b[..]),
                &Default::default(),
            );
            b
        };
        let mut nobody = 1u16;
        while nobody == i1 || nobody == i2 {
            nobody += 1;
        }
        let set = h.stack.sockets(Which::Lo).unwrap();
        let rs = set.get_mut::<icmp::Socket>(r);
        for b in [
            reply(i1, 1, b"one"),
            reply(i1, 1, b"one"),
            reply(i1, 99, b"stray"),
            reply(nobody, 1, b"lost"),
            reply(i2, 1, b"two"),
            EchoSock::new(i1).request(1, b"again"),
        ] {
            rs.send_slice(&b, ip(LO)).unwrap();
        }
        h.run();
        let replies = |h: &H, c| -> Vec<EchoReply> {
            h.events(c)
                .into_iter()
                .filter(|(o, _)| *o == net::ECHO_REPLY)
                .map(|(_, b)| EchoReply::decode(&b).unwrap())
                .collect()
        };
        let r1 = replies(&h, e1);
        assert_eq!(r1.len(), 1, "{r1:?}");
        assert_eq!(
            (r1[0].addr, r1[0].id, r1[0].seq, &r1[0].payload[..]),
            (LO, 7, 1, &b"one"[..])
        );
        let r2 = replies(&h, e2);
        assert_eq!(r2.len(), 1, "{r2:?}");
        assert_eq!(
            (r2[0].id, r2[0].seq, &r2[0].payload[..]),
            (7, 1, &b"two"[..])
        );
        assert!(h.events(e1).iter().all(|(o, _)| *o == net::ECHO_REPLY));
    }

    /// An echo request to `dst` on `lo`, sent by a smoltcp socket put straight into `lo`'s
    /// set, and its reply (empty if none came).
    fn lo_ping(h: &mut H, dst: Ipv4) -> Vec<u8> {
        let ident = 0x4242;
        let sock = h.stack.sockets(Which::Lo).unwrap().add(echo::socket(ident));
        let packet = EchoSock::new(ident).request(1, b"ping");
        h.stack
            .sockets(Which::Lo)
            .unwrap()
            .get_mut::<icmp::Socket>(sock)
            .send_slice(&packet, ip(dst))
            .unwrap();
        h.run();
        let s = h
            .stack
            .sockets(Which::Lo)
            .unwrap()
            .get_mut::<icmp::Socket>(sock);
        let mut out = Vec::new();
        while let Ok((b, _)) = s.recv() {
            out.push(b.to_vec());
        }
        // The socket also holds its own request, which came round `lo`: the reply is the
        // packet that is no request.
        out.into_iter()
            .find(|b| b.first() != Some(&8))
            .unwrap_or_default()
    }

    /// R3: by default a request to `lo`'s 127.0.0.1 is answered, and the reply reaches the
    /// socket that asked.
    #[test]
    fn echo_request_answered_by_default() {
        use smoltcp::wire::{Icmpv4Packet, Icmpv4Repr};
        let mut h = H::new();
        let reply = lo_ping(&mut h, LO);
        let p = Icmpv4Packet::new_checked(&reply[..]).expect("a reply came back");
        let repr = Icmpv4Repr::parse(&p, &Default::default()).unwrap();
        assert!(
            matches!(repr, Icmpv4Repr::EchoReply { ident: 0x4242, seq_no: 1, data } if data == b"ping"),
            "{repr:?}"
        );
    }

    /// R3: with `answer_ping = no` the request is dropped before smoltcp: no reply, on `lo`.
    /// The same request with answers on is answered, so it is the setting that drops it; one
    /// to 127/8's broadcast address is not answered either way.
    #[test]
    fn echo_request_dropped_when_off() {
        let off = FileRead::Read(parse("answer_ping = no\n").unwrap());
        for (file, answered) in [(off, false), (FileRead::Missing, true)] {
            let mut h = H::started_from(file);
            assert_eq!(!lo_ping(&mut h, LO).is_empty(), answered);
            assert!(lo_ping(&mut h, [127, 255, 255, 255]).is_empty());
        }
    }

    /// `answer_ping = no` is about pings to this machine: a client's own ping to another
    /// machine still goes out, and its reply still comes back to it.
    #[test]
    fn client_pings_work_with_answers_off() {
        let mut h = H::with_net0_file(&format!("{NET0_STATIC}answer_ping = no\n"));
        let e = h.socket(Kind::Echo);
        assert_eq!(echo_to(&mut h, e, [10, 0, 2, 2], 7), OK);
        assert_eq!(echo_replies(&h, e), [7]);
        assert!(wire_ping(&mut h, OWN).is_none(), "answers are off");
    }

    /// A ping from the wire (10.0.2.2) to `dst`, run, and its reply if any.
    fn wire_ping(h: &mut H, dst: Ipv4) -> Option<Vec<u8>> {
        let ident = 0x5151;
        let w = h.wire.as_mut().unwrap();
        let sock = w.sockets.add(echo::socket(ident));
        let packet = EchoSock::new(ident).request(1, b"wire");
        w.sockets
            .get_mut::<icmp::Socket>(sock)
            .send_slice(&packet, ip(dst))
            .unwrap();
        h.run();
        let w = h.wire.as_mut().unwrap();
        let s = w.sockets.get_mut::<icmp::Socket>(sock);
        let mut got = None;
        while let Ok((b, _)) = s.recv() {
            got = Some(b.to_vec());
        }
        got
    }

    /// R3 on `net0`: answered by default, dropped (and counted) with `answer_ping = no`, and
    /// a request to the subnet broadcast is dropped either way.
    #[test]
    fn net0_answers_pings_unless_off() {
        let dropped = |h: &H| {
            h.stack
                .interfaces(h.now)
                .iter()
                .find(|i| i.name == "net0")
                .map(|i| i.rx_dropped)
                .unwrap()
        };
        let mut h = H::with_net0();
        let before = dropped(&h);
        assert!(wire_ping(&mut h, [10, 0, 2, 15]).is_some());
        assert_eq!(dropped(&h), before);
        assert!(wire_ping(&mut h, [10, 0, 2, 255]).is_none());
        assert!(dropped(&h) > before, "the broadcast request is dropped");

        let mut h = H::with_net0_file(&format!("{NET0_STATIC}answer_ping = no\n"));
        let before = dropped(&h);
        assert!(wire_ping(&mut h, [10, 0, 2, 15]).is_none());
        assert!(dropped(&h) > before);
    }

    /// A 0.0.0.0 listener is a listening socket in `lo`'s set and in `net0`'s; a connection on
    /// either is handed out by the same `Accept`. A port nobody listens on answers RST on
    /// `net0` too (NET4).
    #[test]
    fn wildcard_listener_serves_lo_and_net0() {
        let mut h = H::with_net0();
        // Without a grant 0.0.0.0 is refused (NET4).
        let bare = h.socket(Kind::TcpListener);
        let t = h.send(
            bare,
            enc(|b| {
                Bind {
                    addr: [0, 0, 0, 0],
                    port: 7070,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(bare, t), from_error(Error::AccessDenied));
        let l = h.listener([0, 0, 0, 0], 7070, 4, true);
        let State::Listening { l: listener, .. } = &h
            .table
            .sockets
            .values()
            .find(|s| s.control == Some(l))
            .unwrap()
            .state
        else {
            panic!("listening")
        };
        for w in Which::ALL {
            assert!(listener.listening.iter().any(|q| q.which == w), "{w:?}");
        }
        // From `lo`.
        let (_ac, arx, atx, st) = h.connect(LO, 7070, 4096);
        assert_eq!(st, OK);
        let (_bc, brx, btx, t) = h.accept(l, 4096);
        assert_eq!(Accepted::decode(&h.reply(l, t).1).unwrap().addr, LO);
        h.write(atx, b"from lo");
        assert_eq!(h.take(brx), b"from lo");
        h.write(btx, b"to lo");
        assert_eq!(h.take(arx), b"to lo");
        // From the wire.
        let w = h.wire.as_mut().unwrap();
        let mut peer = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 8192]),
            tcp::SocketBuffer::new(vec![0; 8192]),
        );
        peer.connect(
            w.iface.context(),
            IpEndpoint::new(ip([10, 0, 2, 15]), 7070),
            40000,
        )
        .unwrap();
        let ph = w.sockets.add(peer);
        h.run();
        let (_cc, crx, ctx, t) = h.accept(l, 4096);
        let a = Accepted::decode(&h.reply(l, t).1).unwrap();
        assert_eq!((a.addr, a.port), ([10, 0, 2, 2], 40000));
        let w = h.wire.as_mut().unwrap();
        w.sockets
            .get_mut::<tcp::Socket>(ph)
            .send_slice(b"from net0")
            .unwrap();
        h.run();
        assert_eq!(h.take(crx), b"from net0");
        h.write(ctx, b"to net0");
        let w = h.wire.as_mut().unwrap();
        let mut buf = [0u8; 64];
        let n = w
            .sockets
            .get_mut::<tcp::Socket>(ph)
            .recv_slice(&mut buf)
            .unwrap();
        assert_eq!(&buf[..n], b"to net0");
        // Nobody on 7071: the wire's SYN is answered RST.
        let w = h.wire.as_mut().unwrap();
        let mut probe = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 1024]),
            tcp::SocketBuffer::new(vec![0; 1024]),
        );
        probe
            .connect(
                w.iface.context(),
                IpEndpoint::new(ip([10, 0, 2, 15]), 7071),
                40001,
            )
            .unwrap();
        let pr = w.sockets.add(probe);
        h.run();
        let w = h.wire.as_mut().unwrap();
        assert_eq!(w.sockets.get::<tcp::Socket>(pr).state(), tcp::State::Closed);
    }

    /// `net0`'s address in `with_net0`.
    const OWN: Ipv4 = [10, 0, 2, 15];

    /// The `TRANSMIT`s `netd` sent to `net0`'s fake driver so far. That it grows when
    /// something does go on the wire is `udp_to_own_address_stays_local`'s last step.
    fn net0_transmits(h: &H) -> usize {
        h.fake
            .sent
            .iter()
            .filter(|(c, b, _)| {
                *c == CONN && Header::decode(b).unwrap().ordinal == netdev::TRANSMIT
            })
            .count()
    }

    fn udp_bind(h: &mut H, addr: Ipv4, port: u16, grant: bool) -> (Handle, Status) {
        let g = grant.then(|| {
            h.listen_grant(
                APP,
                ListenGrant {
                    proto: Proto::Udp,
                    port,
                },
            )
        });
        let u = h.socket(Kind::Udp);
        let t = h.send(u, enc(|b| Bind { addr, port }.encode(b)), g.as_slice());
        (u, h.status(u, t))
    }

    fn datagram(addr: Ipv4, port: u16, bytes: &[u8]) -> Vec<u8> {
        enc(|b| {
            SendTo {
                addr,
                port,
                bytes: bytes.to_vec(),
            }
            .encode(b)
        })
    }

    fn received_by(h: &H, c: Handle) -> Vec<Received> {
        h.events(c)
            .into_iter()
            .filter(|(o, _)| *o == net::RECEIVED)
            .map(|(_, b)| Received::decode(&b).unwrap())
            .collect()
    }

    /// The bound or listening state of the socket behind `c`.
    fn state_of(h: &H, c: Handle) -> &State {
        &h.table
            .sockets
            .values()
            .find(|s| s.control == Some(c))
            .unwrap()
            .state
    }

    /// R7: a connection to `net0`'s own address goes through `lo`, as other systems do: a
    /// 0.0.0.0 listener (with a grant) and one bound to `net0`'s address each take it, the
    /// bytes go both ways, and the frame device sends nothing.
    #[test]
    fn tcp_to_own_address_stays_local() {
        let mut h = H::with_net0();
        let before = net0_transmits(&h);
        for (addr, port) in [([0, 0, 0, 0], 7070), (OWN, 7071)] {
            let l = h.listener(addr, port, 4, true);
            let (ac, arx, atx, st) = h.connect(OWN, port, 4096);
            assert_eq!(st, OK);
            assert_eq!(h.conn(ac).which, Which::Lo);
            let (bc, brx, btx, t) = h.accept(l, 4096);
            assert_eq!(h.status(l, t), OK, "{addr:?}");
            let a = Accepted::decode(&h.reply(l, t).1).unwrap();
            assert_eq!(a.addr, OWN, "the client's address is net0's");
            assert_eq!(h.local(ac).0, OWN);
            assert_eq!(h.local(bc), (OWN, port));
            h.write(atx, b"to me");
            assert_eq!(h.take(brx), b"to me");
            h.write(btx, b"from me");
            assert_eq!(h.take(arx), b"from me");
        }
        assert_eq!(net0_transmits(&h), before, "nothing went on the wire");
    }

    /// R7 for UDP: a socket bound to `net0`'s address (with a grant) and a 0.0.0.0 one take a
    /// datagram sent to `net0`'s address and answer it; the frame device sends nothing.
    #[test]
    fn udp_to_own_address_stays_local() {
        let mut h = H::with_net0();
        let before = net0_transmits(&h);
        let (own, st) = udp_bind(&mut h, OWN, 5353, true);
        assert_eq!(st, OK);
        let (any, st) = udp_bind(&mut h, [0, 0, 0, 0], 5354, true);
        assert_eq!(st, OK);
        let (client, st) = udp_bind(&mut h, [0, 0, 0, 0], 0, false);
        assert_eq!(st, OK);
        let (_, cport) = h.local(client);
        for (server, port) in [(own, 5353), (any, 5354)] {
            let t = h.send(client, datagram(OWN, port, b"query"), &[]);
            assert_eq!(h.status(client, t), OK);
            let got = received_by(&h, server);
            assert_eq!(got.len(), 1, "{port}");
            assert_eq!(
                (got[0].addr, got[0].port, &got[0].bytes[..]),
                (OWN, cport, &b"query"[..])
            );
            let t = h.send(server, datagram(OWN, cport, b"answer"), &[]);
            assert_eq!(h.status(server, t), OK);
        }
        let got = received_by(&h, client);
        assert_eq!(got.len(), 2);
        assert!(
            got.iter()
                .all(|r| r.addr == OWN && &r.bytes[..] == b"answer")
        );
        assert_eq!(net0_transmits(&h), before, "nothing went on the wire");
        // The same socket to another machine: the count is of what goes on the wire.
        let t = h.send(client, datagram([10, 0, 2, 2], 5353, b"query"), &[]);
        assert_eq!(h.status(client, t), OK);
        assert!(net0_transmits(&h) > before);
    }

    /// R7 with R3: a ping to `net0`'s own address is answered through `lo` (the frame device
    /// sends nothing); with `answer_ping = no` it is not.
    #[test]
    fn ping_own_address_answered() {
        let ping = |h: &mut H| -> Vec<EchoReply> {
            let e = h.socket(Kind::Echo);
            let t = h.send(
                e,
                enc(|b| {
                    net::Echo {
                        addr: OWN,
                        id: 3,
                        seq: 1,
                        payload: b"me".to_vec(),
                    }
                    .encode(b)
                }),
                &[],
            );
            assert_eq!(h.status(e, t), OK);
            h.events(e)
                .into_iter()
                .filter(|(o, _)| *o == net::ECHO_REPLY)
                .map(|(_, b)| EchoReply::decode(&b).unwrap())
                .collect()
        };
        let mut h = H::with_net0();
        let before = net0_transmits(&h);
        let replies = ping(&mut h);
        assert_eq!(replies.len(), 1, "{replies:?}");
        assert_eq!(
            (
                replies[0].addr,
                replies[0].id,
                replies[0].seq,
                &replies[0].payload[..]
            ),
            (OWN, 3, 1, &b"me"[..])
        );
        assert_eq!(net0_transmits(&h), before, "nothing went on the wire");

        let mut h = H::with_net0_file(&format!("{NET0_STATIC}answer_ping = no\n"));
        let before = net0_transmits(&h);
        assert!(ping(&mut h).is_empty());
        assert_eq!(net0_transmits(&h), before);
    }

    /// An `Echo` of `seq` to `addr` on `e`: its reply's status.
    fn echo_to(h: &mut H, e: Handle, addr: Ipv4, seq: u16) -> Status {
        let t = h.send(
            e,
            enc(|b| {
                net::Echo {
                    addr,
                    id: 3,
                    seq,
                    payload: b"ping".to_vec(),
                }
                .encode(b)
            }),
            &[],
        );
        h.status(e, t)
    }

    /// The sequence numbers of the echo replies `e`'s client got.
    fn echo_replies(h: &H, e: Handle) -> Vec<u16> {
        h.events(e)
            .into_iter()
            .filter(|(o, _)| *o == net::ECHO_REPLY)
            .map(|(_, b)| EchoReply::decode(&b).unwrap().seq)
            .collect()
    }

    /// An address off `net0`'s network.
    const FAR: Ipv4 = [8, 8, 8, 8];

    /// With no gateway nothing off `net0`'s network can be reached, and each kind of socket
    /// says so at once, however often it asks: an echo and a datagram are `UNAVAILABLE`, a
    /// connect gets its `Error` (`Unreachable`). The network itself is still reached, and with
    /// a gateway the rest is too. A gateway off the network (only a lease can bring one) is
    /// none: `netd` never asks for its address.
    #[test]
    fn no_route_is_said_at_once() {
        let lease = |gateway| crate::iface::Lease {
            addr: OWN,
            prefix: 24,
            gateway,
            dns: vec![],
            lease_s: 3600,
        };
        for file in [
            "net0 = static 10.0.2.15/24\n",
            // The lease below comes with a gateway that is not on its network.
            "net0 = dhcp\n",
        ] {
            let mut h = H::with_net0_file(file);
            h.clock = false;
            if h.stack.frame_addrs().is_empty() {
                h.stack.take_log();
                h.stack.take_lease(lease(Some([10, 0, 3, 1])), h.now);
                assert_eq!(
                    h.stack.take_log()[0],
                    "netd: net0 lease: gateway 10.0.3.1 not used: not on the network of \
                     10.0.2.15/24"
                );
            }
            let e = h.socket(Kind::Echo);
            for seq in 0..20 {
                assert_eq!(echo_to(&mut h, e, FAR, seq), UNAVAILABLE, "{file}{seq}");
            }
            let u = h.socket(Kind::Udp);
            for _ in 0..40 {
                let t = h.send(u, datagram(FAR, 53, b"query"), &[]);
                assert_eq!(h.status(u, t), UNAVAILABLE, "{file}");
            }
            let (c, _, _, st) = h.connect(FAR, 80, 4096);
            assert_eq!(st, OK);
            let events = h.events(c);
            assert_eq!(events.len(), 1, "{file}{events:?}");
            assert_eq!(
                net::Error::decode(&events[0].1).unwrap().kind,
                ErrKind::Unreachable
            );
            // On the network.
            assert_eq!(echo_to(&mut h, e, [10, 0, 2, 2], 50), OK);
            assert_eq!(echo_replies(&h, e), [50], "{file}");
        }
        let mut h = H::with_net0();
        h.clock = false;
        let e = h.socket(Kind::Echo);
        assert_eq!(echo_to(&mut h, e, FAR, 1), OK);
        let u = h.socket(Kind::Udp);
        let t = h.send(u, datagram(FAR, 53, b"query"), &[]);
        assert_eq!(h.status(u, t), OK);
        let (c, _, _, _) = h.connect(FAR, 80, 4096);
        assert!(h.events(c).is_empty(), "still connecting");
    }

    /// A lease's gateway off the lease's network is not applied: the status shows none and
    /// there is no route beyond the network. A renewal with the same gateway logs what the
    /// first lease did and starts nothing over; a gateway that can be used is shown.
    #[test]
    fn status_shows_no_gateway_that_cannot_be_used() {
        let lease = |gateway| crate::iface::Lease {
            addr: OWN,
            prefix: 24,
            gateway: Some(gateway),
            dns: vec![],
            lease_s: 3600,
        };
        const PEER: Ipv4 = [10, 0, 2, 2];
        let gateway = |h: &H| h.stack.interfaces(h.now)[1].gateway;
        let asks = |h: &H| {
            let frames = &h.wire.as_ref().unwrap().frames;
            let arp = frames.iter().filter(|(_, f)| f[12..14] == [8, 6]);
            arp.filter(|(_, f)| f[20..22] == [0, 1]).count()
        };
        let mut h = H::with_net0_file("net0 = dhcp\n");
        h.clock = false;
        h.stack.take_log();
        let e = h.socket(Kind::Echo);
        for (seq, held) in [(1, "leased"), (2, "renewed"), (3, "renewed again")] {
            h.stack.take_lease(lease([10, 0, 3, 1]), h.now);
            assert_eq!(gateway(&h), None, "{held}");
            assert_eq!(h.stack.route(FAR), None, "{held}");
            assert_eq!(h.stack.route(PEER), Some(Which::Net0), "{held}");
            assert_eq!(
                h.stack.take_log(),
                [
                    "netd: net0 lease: gateway 10.0.3.1 not used: not on the network of \
                     10.0.2.15/24",
                    "netd: net0 lease 10.0.2.15/24 (3600 s)",
                ],
                "{held}"
            );
            assert_eq!(echo_to(&mut h, e, PEER, seq), OK, "{held}");
            assert_eq!(asks(&h), 1, "{held}: the hop is still known");
        }
        h.stack.take_lease(lease(PEER), h.now);
        assert_eq!(gateway(&h), Some(PEER));
        assert_eq!(h.stack.route(FAR), Some(Which::Net0));
        assert_eq!(
            h.stack.take_log(),
            ["netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 (3600 s)"]
        );
        // The next lease brings one that cannot be used: the one before does not stay.
        h.stack.take_lease(lease([10, 0, 3, 1]), h.now);
        assert_eq!(gateway(&h), None);
        assert_eq!(h.stack.route(FAR), None);
    }

    /// With every transmit slot taken by the driver a full socket is `BUSY` for as long as that
    /// lasts, and what it holds goes out when slots come back.
    #[test]
    fn full_echo_socket_waits_for_the_driver() {
        let mut h = H::with_net0();
        h.clock = false;
        let e = h.socket(Kind::Echo);
        assert_eq!(echo_to(&mut h, e, [10, 0, 2, 2], 0), OK);
        assert_eq!(echo_replies(&h, e), [0]);
        // The driver takes frames and gives no slot back.
        let wire = h.wire.take();
        let slots = (crate::device::SLOTS - crate::device::RX_SLOTS) as u16;
        let holds = slots + echo::ECHO_PACKETS as u16;
        for seq in 1..=holds {
            assert_eq!(echo_to(&mut h, e, [10, 0, 2, 2], seq), OK, "{seq}");
        }
        assert_eq!(echo_to(&mut h, e, [10, 0, 2, 2], 99), BUSY);
        h.advance(10_000 * MS);
        assert_eq!(echo_to(&mut h, e, [10, 0, 2, 2], 99), BUSY);
        h.wire = wire;
        h.run();
        // The machine answers all at once, more than the socket takes: the last ones show
        // that what waited here was kept.
        let want: Vec<u16> = (slots + 1..=holds).collect();
        assert!(echo_replies(&h, e).ends_with(&want));
    }

    /// The destinations of the IPv4 packets of protocol `proto` the wire carried from `net0`,
    /// in order.
    fn on_the_wire(h: &H, proto: u8) -> Vec<Ipv4> {
        let sent = &h.wire.as_ref().unwrap().sent;
        let of = sent.iter().filter(|(p, _)| *p == proto);
        of.map(|&(_, dst)| dst).collect()
    }

    /// R7: `lo` keeps `net0`'s address only while `net0` holds it. After `Down`, or a lost
    /// lease, a connection to the old address finds no route (`Unreachable`).
    #[test]
    fn lo_drops_addresses_when_net0_loses_them() {
        let unreachable = |h: &mut H| {
            let (c, _, _, st) = h.connect(OWN, 7070, 4096);
            assert_eq!(st, OK);
            let events = h.events(c);
            assert_eq!(events.len(), 1, "{events:?}");
            assert_eq!(events[0].0, net::ERROR);
            assert_eq!(
                net::Error::decode(&events[0].1).unwrap().kind,
                ErrKind::Unreachable
            );
        };
        let lo_holds = |h: &mut H, a: Ipv4| {
            let (iface, _) = h.stack.parts(Which::Lo).unwrap();
            iface
                .ip_addrs()
                .iter()
                .any(|c| c.address() == ip(a) && c.prefix_len() == 32)
        };
        let mut h = H::with_net0();
        let _l = h.listener([0, 0, 0, 0], 7070, 4, true);
        assert!(lo_holds(&mut h, OWN));
        let (_c, _, _, st) = h.connect(OWN, 7070, 4096);
        assert_eq!(st, OK);
        assert!(h.events(_c).iter().any(|(o, _)| *o == net::CONNECTED));
        assert!(
            crate::configure::apply(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Down),
                h.now
            )
            .unwrap()
        );
        assert!(!lo_holds(&mut h, OWN));
        unreachable(&mut h);

        let mut h = H::with_net0_file("net0 = dhcp\n");
        let _l = h.listener([0, 0, 0, 0], 7070, 4, true);
        h.stack.take_lease(
            crate::iface::Lease {
                addr: OWN,
                prefix: 24,
                gateway: None,
                dns: vec![],
                lease_s: 3600,
            },
            h.now,
        );
        assert!(lo_holds(&mut h, OWN));
        let (c, _, _, st) = h.connect(OWN, 7070, 4096);
        assert_eq!(st, OK);
        assert!(h.events(c).iter().any(|(o, _)| *o == net::CONNECTED));
        h.stack.lease_lost(h.now);
        assert!(!lo_holds(&mut h, OWN));
        unreachable(&mut h);
    }

    /// NET4 is unchanged by R7: `lo` holding `net0`'s address does not make it a loopback
    /// address. Binding it (TCP, or UDP on a fixed port) still needs a grant; UDP on an
    /// ephemeral port takes only its peers; 127.0.0.1 needs none.
    #[test]
    fn own_address_bind_rule_unchanged() {
        let mut h = H::with_net0();
        let l = h.socket(Kind::TcpListener);
        let t = h.send(
            l,
            enc(|b| {
                Bind {
                    addr: OWN,
                    port: 7070,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(l, t), from_error(Error::AccessDenied));
        assert_eq!(
            udp_bind(&mut h, OWN, 5353, false).1,
            from_error(Error::AccessDenied)
        );
        let (u, st) = udp_bind(&mut h, OWN, 0, false);
        assert_eq!(st, OK);
        let State::Udp(u) = state_of(&h, u) else {
            panic!("udp")
        };
        assert_eq!(u.senders, crate::access::Senders::PeersOnly);
        let (_, st) = udp_bind(&mut h, LO, 5353, false);
        assert_eq!(st, OK);
        assert_eq!(h.stack.frame_addrs(), [OWN]);
    }

    /// R7, NET6: a socket bound to `net0`'s address sits in `lo`'s set and `net0`'s and is
    /// charged for each, as a 0.0.0.0 socket is; a 127.0.0.1 socket sits in `lo`'s alone.
    #[test]
    fn socket_in_both_sets_charged_per_set() {
        let mut h = H::with_net0();
        for (addr, sets) in [(OWN, 2), ([0, 0, 0, 0], 2), (LO, 1)] {
            let base = h.table.ledger().buffers(APP);
            let (u, st) = udp_bind(&mut h, addr, 6000 + sets as u16 + addr[0] as u16, true);
            assert_eq!(st, OK, "{addr:?}");
            let State::Udp(s) = state_of(&h, u) else {
                panic!("udp")
            };
            let mut on: Vec<Which> = s.smol.iter().map(|&(w, _)| w).collect();
            on.sort();
            let want: &[Which] = if sets == 2 { &Which::ALL } else { &[Which::Lo] };
            assert_eq!(on, want, "{addr:?}");
            assert_eq!(h.table.ledger().buffers(APP) - base, sets * UDP_CHARGE);
        }
        let base = h.table.ledger().buffers(APP);
        let l = h.listener(OWN, 7070, 4, true);
        let State::Listening { l: listener, .. } = state_of(&h, l) else {
            panic!("listening")
        };
        for w in Which::ALL {
            let n = listener.listening.iter().filter(|q| q.which == w).count();
            assert_eq!(n, LISTEN_SPARES, "{w:?}");
        }
        let charged: usize = listener.listening.iter().map(|q| q.buffers).sum();
        assert_eq!(h.table.ledger().buffers(APP) - base, charged);
        assert_eq!(charged, 2 * LISTEN_SPARES * Opts::default().buffers());
    }

    /// Review Focus 2 at the table: a stream already held by a socket is refused (and every
    /// handle of the request closed, nothing kept), through `Connect` and `Accept`; once
    /// released it is admitted again.
    #[test]
    fn stream_ends_held_twice_are_refused() {
        let mut h = H::new();
        let l = h.listener(LO, 8080, 4, false);
        let (_ac, arx, atx, st) = h.connect(LO, 8080, 4096);
        assert_eq!(st, OK);
        let (rid, tid) = (h.fake.infos[&arx.0].id, h.fake.infos[&atx.0].id);
        // A duplicate of `arx` (same stream) with a fresh send stream.
        let dup = |h: &mut H, of: Handle| {
            let d = h.handle();
            let info = h.fake.infos[&of.0];
            h.fake.infos.insert(d.0, info);
            h.fake.streams.insert(d.0, (VecDeque::new(), 4096));
            d
        };
        let b = h.socket(Kind::TcpStream);
        let rx2 = dup(&mut h, arx);
        let (_, tx2) = h.ends(4096);
        let t = h.send(
            b,
            enc(|m| {
                Connect {
                    addr: LO,
                    port: 8080,
                }
                .encode(m)
            }),
            &[rx2, tx2],
        );
        assert_eq!(h.status(b, t), invalid());
        assert!(h.closed(rx2) && h.closed(tx2));
        assert!(matches!(
            h.table
                .sockets
                .values()
                .find(|s| s.control == Some(b))
                .unwrap()
                .state,
            State::Fresh
        ));
        // Through `Accept`: a send stream held by the client already.
        let c = h.handle();
        let (rx3, _) = h.ends(4096);
        let tx3 = dup(&mut h, atx);
        let t = h.send(l, enc(|m| Accept.encode(m)), &[c, rx3, tx3]);
        assert_eq!(h.status(l, t), invalid());
        assert!(h.closed(c) && h.closed(rx3) && h.closed(tx3));
        // Two ends of one stream, and a two-way stream, are refused too (the decision's
        // own test covers the rest).
        let (rx4, _) = h.ends(4096);
        let same = dup(&mut h, rx4);
        let mut info = h.fake.infos[&same.0];
        info.end = 1;
        info.rights = STREAM_READ_END_RIGHTS;
        h.fake.infos.insert(same.0, info);
        let d = h.socket(Kind::TcpStream);
        let t = h.send(
            d,
            enc(|m| {
                Connect {
                    addr: LO,
                    port: 8080,
                }
                .encode(m)
            }),
            &[rx4, same],
        );
        assert_eq!(h.status(d, t), invalid());
        // The listener goes: the queued connection is reset, the client's `Error` delivered
        // and its ends closed; their streams are free again.
        h.fake.peer_closed.push(l.0);
        h.run();
        assert!(h.closed(arx) && h.closed(atx));
        assert!(!h.table.held().holds(rid) && !h.table.held().holds(tid));
        let e = h.socket(Kind::TcpStream);
        let rx5 = dup(&mut h, arx);
        let tx5 = dup(&mut h, atx);
        let l2 = h.listener(LO, 8081, 4, false);
        let t = h.send(
            e,
            enc(|m| {
                Connect {
                    addr: LO,
                    port: 8081,
                }
                .encode(m)
            }),
            &[rx5, tx5],
        );
        assert_eq!(h.status(e, t), OK);
        let _ = l2;
    }

    /// A waiting `Accept` whose ends the client closed is dropped, not accepted into, and the
    /// next `Accept` gets the connection.
    #[test]
    fn closed_pending_accept_is_dropped() {
        let mut h = H::new();
        let l = h.listener(LO, 8080, 4, false);
        let (c1, r1, t1, txid1) = h.accept(l, 4096);
        let (c2, r2, _t2, txid2) = h.accept(l, 4096);
        assert!(h.table.ledger().buffers(APP) > 0);
        // The first client gave up: its ends are gone.
        h.fake.peer_closed.extend([c1.0, r1.0, t1.0]);
        let (_ac, _arx, atx, st) = h.connect(LO, 8080, 4096);
        assert_eq!(st, OK);
        assert!(h.out(l).iter().all(|(x, _)| x.txid != txid1));
        assert_eq!(h.status(l, txid2), OK);
        assert!(h.closed(c1) && h.closed(r1) && h.closed(t1));
        // The connection is the second accept's: its control channel answers.
        let t = h.send(c2, enc(|b| net::PeerAddr.encode(b)), &[]);
        assert_eq!(h.status(c2, t), OK);
        h.write(atx, b"hi");
        assert_eq!(h.take(r2), b"hi");
        // Sockets counted: the listener, the client, the accepted one.
        assert_eq!(h.table.len(), 3);
    }

    /// Requirement 1: the total of every app's buffers is capped (`BUSY`), each app's own
    /// share first (`NO_MEMORY`), and charges are given back when buffers go.
    #[test]
    fn buffers_have_a_total_cap() {
        let mut l = Ledger::new();
        let apps = BUFFERS_TOTAL / BUFFERS_PER_APP;
        let mut ids = Vec::new();
        for app in 0..apps as u64 {
            let id = l.open(100 + app).unwrap();
            l.charge_buffers(id, BUFFERS_PER_APP).unwrap();
            ids.push(id);
        }
        assert_eq!(l.buffers_total(), BUFFERS_TOTAL);
        let late = l.open(999).unwrap();
        assert_eq!(l.charge_buffers(late, 1), Err(BUSY));
        assert_eq!(l.buffers(999), 0);
        // Lowering a charge makes room; closing gives the rest back.
        l.release_buffers(ids[0], 1 << 20);
        assert_eq!(l.buffers(100), BUFFERS_PER_APP - (1 << 20));
        l.charge_buffers(late, 1 << 20).unwrap();
        assert_eq!(l.charge_buffers(late, 1), Err(BUSY));
        // Releasing more than a socket holds gives back only what it holds.
        l.release_buffers(late, 10 << 20);
        assert_eq!(l.buffers(999), 0);
        for id in ids {
            l.close(id);
        }
        l.close(late);
        assert_eq!(l.buffers_total(), 0);
        // In the table: a listener's and a connection's buffers are charged and all given
        // back once they close.
        let mut h = H::new();
        let (l, [ac, _, _], [bc, _, _]) = pair(&mut h, 8080, 4096);
        assert!(h.table.ledger().buffers(APP) >= 3 * TCP_BUFFER * 2);
        for c in [l, ac, bc] {
            h.fake.peer_closed.push(c.0);
        }
        // The clients closed their control channels but not their send streams: the
        // connections linger, still counted, until the linger ends.
        h.run();
        assert_eq!(h.table.len(), 2);
        assert!(h.table.ledger().buffers(APP) > 0);
        h.advance(crate::tcp::LINGER_NS);
        assert_eq!(h.table.ledger().buffers_total(), 0);
        assert!(h.table.is_empty());
    }

    /// Requirement 5: loopback frames never wait for an unrelated wake: one turn after a
    /// `Connect`, with the clock still, the handshake is done.
    #[test]
    fn loopback_does_not_stall() {
        let mut h = H::new();
        let l = h.listener(LO, 8080, 4, false);
        let c = h.socket(Kind::TcpStream);
        let (rx, tx) = h.ends(4096);
        let mut msg = enc(|b| {
            Connect {
                addr: LO,
                port: 8080,
            }
            .encode(b)
        });
        set_txid(&mut msg, 77).unwrap();
        h.fake
            .inbox
            .entry(c.0)
            .or_default()
            .push_back((msg, vec![rx, tx]));
        h.table.packet(
            key(
                h.table
                    .sockets
                    .values()
                    .find(|s| s.control == Some(c))
                    .unwrap()
                    .id,
                0,
            ),
            &mut h.stack,
            &mut h.fake,
            h.now,
        );
        h.turn();
        assert_eq!(h.status(c, 77), OK);
        assert!(h.events(c).iter().any(|(o, _)| *o == net::CONNECTED));
        let State::Listening { l: listener, .. } = &h
            .table
            .sockets
            .values()
            .find(|s| s.control == Some(l))
            .unwrap()
            .state
        else {
            panic!("listening")
        };
        assert_eq!(listener.queue.len(), 1);
        // Nothing is left queued on `lo`, and nothing asks for a turn now.
        assert!(h.stack.poll_at(h.now).is_none_or(|t| t > h.now));
        assert!(h.table.poll_at(h.now).is_none_or(|t| t > h.now));
    }

    /// Much data over `lo` never waits for time to pass, whatever pieces it is written in: the
    /// clock stands still here. Its segments are never full ones, so with a delayed ACK Nagle's
    /// algorithm held the rest back until that came, 256 times for 8 MiB (phase 12, `https`).
    /// Without Nagle's algorithm it does not wait either. On `net0` ACKs are delayed as ever.
    #[test]
    fn loopback_bulk_never_waits_for_a_delayed_ack() {
        const TOTAL: usize = 1 << 20;
        // 16406: a full TLS record. The others left something waiting.
        for piece in [1000, 16_300, 16_406, 40_000] {
            for nodelay in [0, 1] {
                let mut h = H::new();
                let (_l, [ac, _arx, atx], [_bc, brx, _btx]) = pair(&mut h, 8080, 65_536);
                let set = |b: &mut [u8]| {
                    let option = net::Opt::NoDelay;
                    net::SetOption {
                        option,
                        value: nodelay,
                    }
                    .encode(b)
                };
                let t = h.send(ac, enc(set), &[]);
                assert_eq!(h.status(ac, t), OK);
                h.clock = false;
                let (mut wrote, mut got) = (0, 0);
                while got < TOTAL {
                    let room = 65_536 - h.held_in(atx);
                    let n = piece.min(TOTAL - wrote).min(room);
                    h.write(atx, &vec![7; n]);
                    wrote += n;
                    let came = h.take(brx).len();
                    got += came;
                    assert!(
                        n + came > 0,
                        "pieces of {piece}, nodelay {nodelay}: waits after {got} bytes"
                    );
                }
            }
        }
    }

    /// Only `lo` acknowledges at once: a listener on every address has sockets in both sets.
    #[test]
    fn only_lo_acknowledges_at_once() {
        let mut h = H::with_net0();
        h.listener([0, 0, 0, 0], 8080, 4, true);
        let (_, _, _, on_lo) = h.connect(LO, 8080, 4096);
        // Nobody has this address, so that socket stays.
        let (_, _, _, on_net0) = h.connect([10, 0, 2, 77], 80, 4096);
        assert_eq!((on_lo, on_net0), (OK, OK));
        for which in Which::ALL {
            let set = h.stack.sockets(which).unwrap();
            let delays: Vec<bool> = set
                .iter()
                .filter_map(|(_, s)| match s {
                    smoltcp::socket::Socket::Tcp(s) => Some(s.ack_delay().is_some()),
                    _ => None,
                })
                .collect();
            assert!(delays.len() >= 3, "{which:?}: {delays:?}");
            assert!(
                delays.iter().all(|&d| d == (which == Which::Net0)),
                "{which:?}: {delays:?}"
            );
        }
    }

    /// A reply read back as a request (a client handed `netd` the client end of another of
    /// its sockets) is answered at most once: an `OK` reply does not decode as its request
    /// and gets `BAD_MESSAGE`; a reply with any other status gets nothing.
    #[test]
    fn replies_read_back_never_loop() {
        let mut h = H::new();
        let s = h.socket(Kind::TcpListener);
        let t = h.send(
            s,
            enc(|b| {
                Bind {
                    addr: LO,
                    port: 8080,
                }
                .encode(b)
            }),
            &[],
        );
        let ok_reply = enc(|b| {
            LocalAddrReply {
                addr: LO,
                port: 8080,
            }
            .encode(b)
        });
        let t2 = h.send(s, ok_reply, &[]);
        assert_eq!(h.status(s, t2), sumi_proto::BAD_MESSAGE);
        let before = h.out(s).len();
        let mut bad = status_reply(&h.reply(s, t2).0, sumi_proto::BAD_MESSAGE);
        set_txid(&mut bad, 999).unwrap();
        h.fake
            .inbox
            .entry(s.0)
            .or_default()
            .push_back((bad, vec![]));
        let id = h
            .table
            .sockets
            .values()
            .find(|x| x.control == Some(s))
            .unwrap()
            .id;
        h.table.packet(key(id, 0), &mut h.stack, &mut h.fake, h.now);
        h.run();
        assert_eq!(h.out(s).len(), before);
        let _ = t;
    }

    /// A `Bind` shows at most one handle (Task 8 as reworked after the owner's 2026-12-20
    /// ruling): one with two is refused `INVALID`, both closed, and the socket stays unbound.
    /// A handle that is no listen grant of `netd`'s for the socket's app counts as no grant
    /// (0.0.0.0 refused `ACCESS_DENIED`), and comes back with the reply: a channel end whose
    /// peer is no grant, a grant's end shown on a socket of another app, a port, a handle
    /// `handle_info` refuses. A real grant binds, and comes back too. Limits come before
    /// anything is kept: the 65th socket of an app is `NO_MEMORY`.
    #[test]
    fn bind_shows_one_handle_and_hands_it_back() {
        let mut h = H::new();
        let any = |port| {
            enc(move |b| {
                Bind {
                    addr: [0, 0, 0, 0],
                    port,
                }
                .encode(b)
            })
        };
        let grant = h.listen_grant(APP, TCP_8080);
        let s = h.socket(Kind::TcpListener);
        let extra = h.chan_end(5, 6);
        let t = h.send(s, any(8080), &[grant, extra]);
        assert_eq!(h.status(s, t), invalid());
        assert!(h.reply_handles(s, t).is_empty());
        assert!(h.closed(grant) && h.closed(extra));
        // What is no grant for this socket.
        let foreign = h.chan_end(11, 12);
        let other_app = h.listen_grant(APP + 1, TCP_8080);
        let port = h.handle();
        h.fake.handle_infos.insert(
            port.0,
            HandleInfo {
                kind: HANDLE_KIND_PORT,
                ..HandleInfo::default()
            },
        );
        let unknown = h.handle();
        for shown in [foreign, other_app, port, unknown] {
            let t = h.send(s, any(8080), &[shown]);
            assert_eq!(h.status(s, t), from_error(Error::AccessDenied), "{shown:?}");
            assert_eq!(h.reply_handles(s, t), [shown.0], "handed back");
            assert!(!h.closed(shown));
        }
        // A grant of the right app but another port: refused, handed back.
        let grant = h.listen_grant(APP, TCP_8080);
        let t = h.send(s, any(8081), &[grant]);
        assert_eq!(h.status(s, t), from_error(Error::AccessDenied));
        assert_eq!(h.reply_handles(s, t), [grant.0]);
        // Still fresh: the grant binds 0.0.0.0:8080, and comes back.
        let t = h.send(s, any(8080), &[grant]);
        assert_eq!(h.status(s, t), OK);
        assert_eq!(h.reply_handles(s, t), [grant.0]);
        assert!(!h.closed(grant));
        // A second bind of a bound socket is refused; the grant still comes back.
        let t = h.send(s, any(8080), &[grant]);
        assert_eq!(h.status(s, t), invalid());
        assert_eq!(h.reply_handles(s, t), [grant.0]);
        h.fake.peer_closed.push(s.0);
        h.run();
        let s = h.socket(Kind::TcpListener);
        let t = h.send(
            s,
            enc(|b| {
                Bind {
                    addr: LO,
                    port: 8080,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(s, t), OK);
        assert!(h.reply_handles(s, t).is_empty());
        // A second bind of the same port is `BUSY`.
        let s2 = h.socket(Kind::TcpListener);
        let t = h.send(
            s2,
            enc(|b| {
                Bind {
                    addr: LO,
                    port: 8080,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(s2, t), BUSY);
        while h.table.ledger().buffers(APP) == 0 && h.table.len() < crate::limits::SOCKETS_PER_APP {
            h.socket(Kind::Udp);
        }
        assert_eq!(
            h.socket_for(APP, Kind::Udp),
            Err(from_error(Error::NoMemory))
        );
        assert!(h.socket_for(APP + 1, Kind::Udp).is_ok());
    }

    /// The handle a `Bind` showed waits in the outbox with its reply while the control channel
    /// is full, and is written with it; if the client closes the socket first, it is closed,
    /// never kept.
    #[test]
    fn handed_back_grant_waits_with_its_reply() {
        let mut h = H::new();
        let grant = h.listen_grant(APP, TCP_8080);
        let s = h.socket(Kind::TcpListener);
        h.fake.channel_refusal.insert(s.0, Error::ShouldWait);
        let t = h.send(
            s,
            enc(|b| {
                Bind {
                    addr: [0, 0, 0, 0],
                    port: 8080,
                }
                .encode(b)
            }),
            &[grant],
        );
        assert!(h.out(s).is_empty());
        assert!(!h.closed(grant), "held with its reply");
        h.fake.channel_refusal.remove(&s.0);
        h.run();
        assert_eq!(h.status(s, t), OK);
        assert_eq!(h.reply_handles(s, t), [grant.0]);
        // The client gone before the reply could be written: closed.
        let grant = h.listen_grant(APP, TCP_8080);
        let s = h.socket(Kind::TcpListener);
        h.fake.channel_refusal.insert(s.0, Error::ShouldWait);
        h.send(s, enc(|b| Bind { addr: LO, port: 9 }.encode(b)), &[grant]);
        assert!(!h.closed(grant));
        h.fake.peer_closed.push(s.0);
        h.fake.channel_refusal.remove(&s.0);
        h.run();
        assert!(h.closed(grant), "never kept");
    }

    /// A connection `conn` (of `conns`) whose client end the client handed `netd` as the
    /// control channel `c` of a socket: what the connection answers arrives on `c`, and what the
    /// table writes on `c` arrives on the connection. Starting with `first` on the connection,
    /// the number of messages written before the exchange stops (at most 100).
    fn joined_to_socket(
        h: &mut H,
        conns: &mut Conns,
        conn: u64,
        c: Handle,
        first: Vec<u8>,
    ) -> usize {
        let mut to_conn: VecDeque<Vec<u8>> = VecDeque::from([first]);
        let mut written = 0;
        let mut seen = h.fake.sent.len();
        while written < 100 {
            while let Some(m) = to_conn.pop_front() {
                let answer = conns.request(
                    conn,
                    &m,
                    APP,
                    &[],
                    &h.stack,
                    &h.settings,
                    &mut h.table,
                    &mut h.fake,
                    h.now,
                );
                if let Answer::Reply(answer) = answer {
                    written += 1;
                    h.fake
                        .inbox
                        .entry(c.0)
                        .or_default()
                        .push_back((answer, vec![]));
                }
            }
            h.run();
            let new: Vec<Vec<u8>> = h.fake.sent[seen..]
                .iter()
                .filter(|(ch, _, _)| *ch == c.0)
                .map(|(_, b, _)| b.clone())
                .collect();
            seen = h.fake.sent.len();
            if new.is_empty() {
                break;
            }
            written += new.len();
            to_conn.extend(new);
        }
        written
    }

    /// Blocker 1 of the Task 7 review: a client writes `GetStatus` into a plain connection's
    /// client end and hands that end to `netd` as a socket's control channel. The plain
    /// connection answers with a status reply (`OK`), the socket answers that `UNSUPPORTED`,
    /// and the plain connection must not answer that again: the exchange stops. Task 8: the
    /// same holds for a grant's connection, listen or configure.
    #[test]
    fn plain_connection_as_control_channel_never_loops() {
        let mut h = H::new();
        let mut conns = Conns::new();
        conns.opened(PLAIN, Access::Plain);
        conns.opened(
            GRANT_L,
            Access::Listen {
                app: APP,
                grant: TCP_8080,
                end: 0,
            },
        );
        conns.opened(
            GRANT_C,
            Access::Configure {
                app: APP,
                iface: "net0".into(),
            },
        );
        for conn in [PLAIN, GRANT_L, GRANT_C] {
            let c = h.socket(Kind::TcpStream);
            let mut get = enc(|b| net::GetStatus.encode(b));
            set_txid(&mut get, 5).unwrap();
            // The status reply and the socket's `UNSUPPORTED`; nothing after.
            assert_eq!(
                joined_to_socket(&mut h, &mut conns, conn, c, get),
                2,
                "{conn}"
            );
        }
    }

    /// Between two plain connections (one's client end handed as the server end of another
    /// open), or a plain connection and a grant: what one answers the other reads. The
    /// `OnOpen` event the server writes is not answered, and a `GetStatus` read back ends after
    /// its reply's `BAD_MESSAGE`.
    #[test]
    fn connections_joined_never_loop() {
        use sumi_proto::dir::OnOpen;
        use sumi_proto::{UNSUPPORTED, kind};
        let mut h = H::new();
        let mut conns = Conns::new();
        conns.opened(PLAIN, Access::Plain);
        conns.opened(
            GRANT_L,
            Access::Listen {
                app: APP,
                grant: TCP_8080,
                end: 0,
            },
        );
        let mut exchange = |h: &mut H, first: Vec<u8>, a: u64, b: u64| {
            let mut msg = first;
            let mut written = 0;
            let mut on = a;
            while written < 100 {
                match conns.request(
                    on,
                    &msg,
                    APP,
                    &[],
                    &h.stack,
                    &h.settings,
                    &mut h.table,
                    &mut h.fake,
                    h.now,
                ) {
                    Answer::Reply(answer) => msg = answer,
                    _ => break,
                }
                written += 1;
                on = if on == a { b } else { a };
            }
            written
        };
        for (a, b) in [(PLAIN, PLAIN), (PLAIN, GRANT_L), (GRANT_L, PLAIN)] {
            let on_open = enc(|buf| {
                OnOpen {
                    status: OK,
                    kind: kind::SERVICE,
                }
                .encode(buf)
            });
            assert_eq!(exchange(&mut h, on_open, a, b), 0);
            let refused = enc(|buf| {
                OnOpen {
                    status: UNSUPPORTED,
                    kind: 0,
                }
                .encode(buf)
            });
            assert_eq!(exchange(&mut h, refused, a, b), 0);
            let mut get = enc(|buf| net::GetStatus.encode(buf));
            set_txid(&mut get, 9).unwrap();
            // The status reply, then `BAD_MESSAGE` (a reply is no `GetStatus`), then nothing.
            assert_eq!(exchange(&mut h, get, a, b), 2);
        }
    }

    /// Blocker 2 of the Task 7 review: the peer sends more than the client's receive ring
    /// holds, then FIN; the client half-closes before it reads. smoltcp goes CLOSE-WAIT,
    /// LAST-ACK, CLOSED without a reset and still holds the bytes: every one reaches the client,
    /// then end of input, and no `Error`.
    #[test]
    fn peer_fin_then_local_close_keeps_data() {
        let mut h = H::new();
        let (_l, [_ac, _arx, atx], [bc, brx, btx]) = pair(&mut h, 8080, 4096);
        let total = 20 << 10;
        let data: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        h.write(atx, &data);
        h.fake.peer_closed.push(atx.0);
        h.run();
        // The client has not read; now it shuts its write side (closes its send stream).
        h.fake.peer_closed.push(btx.0);
        h.run();
        h.advance(10 * MS);
        let mut got = Vec::new();
        for _ in 0..100 {
            got.extend(h.take(brx));
            if h.closed(brx) && h.held_in(brx) == 0 {
                break;
            }
        }
        let events: Vec<u32> = h.events(bc).iter().map(|e| e.0).collect();
        assert_eq!(got.len(), total, "events {events:x?}");
        assert!(got == data);
        assert!(h.closed(brx), "end of input after the bytes");
        assert!(!events.contains(&net::ERROR), "{events:x?}");
        // The connection is done: its smoltcp socket is gone.
        assert!(h.conn(bc).smol.is_none());
    }

    /// The same with the client half-closing first: its connection reaches TIME-WAIT with
    /// bytes unread, and stays unread past TIME-WAIT's end (smoltcp's reset empties its
    /// buffer then): every byte still reaches the client, then end of input, and no `Error`.
    #[test]
    fn unread_bytes_outlive_time_wait() {
        let mut h = H::new();
        let (_l, [_ac, _arx, atx], [bc, brx, btx]) = pair(&mut h, 8080, 4096);
        h.fake.peer_closed.push(btx.0);
        h.run();
        let total = 20 << 10;
        let data: Vec<u8> = (0..total).map(|i| (i % 249) as u8).collect();
        h.write(atx, &data);
        h.fake.peer_closed.push(atx.0);
        h.run();
        // It reached TIME-WAIT: its smoltcp socket is gone, its bytes in the tail.
        assert!(h.conn(bc).detached);
        assert!(h.conn(bc).smol.is_none());
        // Well past TIME-WAIT (smoltcp's is 10 s).
        for _ in 0..15 {
            h.advance(1_000 * MS);
        }
        let mut got = Vec::new();
        for _ in 0..100 {
            got.extend(h.take(brx));
            if h.closed(brx) && h.held_in(brx) == 0 {
                break;
            }
        }
        let events: Vec<u32> = h.events(bc).iter().map(|e| e.0).collect();
        assert_eq!(got.len(), total, "events {events:x?}");
        assert!(got == data);
        assert!(h.closed(brx));
        assert!(!events.contains(&net::ERROR), "{events:x?}");
        assert!(h.conn(bc).smol.is_none());
    }

    /// Fills the accepted side's receive buffer (smoltcp's ring wrapped) and takes it to
    /// TIME-WAIT with every byte unread: the pair, the accepted control and receive stream,
    /// its old smoltcp handle and the bytes sent.
    fn time_wait_with_full_buffer(
        h: &mut H,
    ) -> (Handle, Handle, Which, smoltcp::iface::SocketHandle, Vec<u8>) {
        let cap = 4096;
        let (_l, [_ac, _arx, atx], [bc, brx, btx]) = pair(h, 8080, cap);
        let (which, smol) = (h.conn(bc).which, h.conn(bc).smol.unwrap());
        h.fake.peer_closed.push(btx.0);
        h.run();
        // The client's ring takes `cap`; smoltcp holds the rest, its ring wrapped past `cap`.
        let total = cap + TCP_BUFFER - 1000;
        let data: Vec<u8> = (0..total).map(|i| (i % 247) as u8).collect();
        h.write(atx, &data);
        h.fake.peer_closed.push(atx.0);
        h.run();
        (bc, brx, which, smol, data)
    }

    /// The fix of the Task 7 reviews (NET6): in TIME-WAIT the unread bytes move out of smoltcp
    /// and its socket is removed at once, so the tail replaces its buffers instead of adding
    /// to them: no bigger than the receive buffer (capacity, not just length), within the
    /// charge, which is given back once the client has read every byte and end of input.
    #[test]
    fn time_wait_tail_replaces_smoltcp_buffers() {
        let mut h = H::new();
        let (bc, brx, which, smol, data) = time_wait_with_full_buffer(&mut h);
        assert!(
            h.stack
                .sockets(which)
                .unwrap()
                .iter()
                .all(|(s, _)| s != smol),
            "smoltcp's socket is removed from its set in TIME-WAIT"
        );
        let c = h.conn(bc);
        assert!(c.smol.is_none(), "smoltcp's socket is removed in TIME-WAIT");
        assert!(!c.tail.is_empty());
        assert!(
            c.tail.capacity() <= TCP_BUFFER,
            "tail capacity {} over the receive buffer",
            c.tail.capacity()
        );
        let charged = h.table.ledger().buffers(APP);
        let mut got = Vec::new();
        for _ in 0..100 {
            got.extend(h.take(brx));
            if h.closed(brx) && h.held_in(brx) == 0 {
                break;
            }
        }
        let events: Vec<u32> = h.events(bc).iter().map(|e| e.0).collect();
        assert_eq!(got.len(), data.len(), "events {events:x?}");
        assert!(got == data);
        assert!(h.closed(brx), "end of input after the bytes");
        assert!(!events.contains(&net::ERROR), "{events:x?}");
        assert_eq!(
            charged - h.table.ledger().buffers(APP),
            Opts::default().buffers(),
            "the connection's charge is given back once"
        );
        assert!(h.conn(bc).tail.capacity() == 0);
    }

    /// A client that closes its read end while the tail still waits ends the connection: it
    /// finishes and its charge is given back (it does not stay held until its control channel
    /// closes).
    #[test]
    fn closed_read_end_after_time_wait_finishes() {
        let mut h = H::new();
        let (bc, brx, _which, _smol, _data) = time_wait_with_full_buffer(&mut h);
        for _ in 0..15 {
            h.advance(1_000 * MS);
        }
        let charged = h.table.ledger().buffers(APP);
        h.fake.peer_closed.push(brx.0);
        h.run();
        h.advance(10 * MS);
        let events: Vec<u32> = h.events(bc).iter().map(|e| e.0).collect();
        assert!(!events.contains(&net::ERROR), "{events:x?}");
        assert!(h.closed(brx));
        assert!(h.conn(bc).smol.is_none());
        assert!(h.conn(bc).tail.capacity() == 0);
        assert_eq!(
            charged - h.table.ledger().buffers(APP),
            Opts::default().buffers(),
            "the connection finished and gave its charge back"
        );
    }

    /// `Shutdown(Read)` on a connection already in its tail (TIME-WAIT, its smoltcp socket
    /// gone) closes the read end; the next pump finds no read end, finishes the connection and
    /// gives its charge back, with no `Error`.
    #[test]
    fn shutdown_read_after_time_wait_finishes() {
        let mut h = H::new();
        let (bc, brx, _which, _smol, _data) = time_wait_with_full_buffer(&mut h);
        for _ in 0..15 {
            h.advance(1_000 * MS);
        }
        assert!(h.conn(bc).detached);
        let charged = h.table.ledger().buffers(APP);
        let t = h.send(
            bc,
            enc(|b| {
                net::Shutdown {
                    how: net::SHUT_READ,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(bc, t), OK);
        h.advance(10 * MS);
        let events: Vec<u32> = h.events(bc).iter().map(|e| e.0).collect();
        assert!(!events.contains(&net::ERROR), "{events:x?}");
        assert!(h.closed(brx));
        assert!(!h.conn(bc).detached);
        assert!(h.conn(bc).tail.capacity() == 0);
        assert_eq!(
            charged - h.table.ledger().buffers(APP),
            Opts::default().buffers(),
            "the connection finished and gave its charge back"
        );
    }

    /// A connect with no route keeps its stream ends (and holds their streams) until its
    /// `Error` is out: while it waits, a second `Connect` or an `Accept` naming the same
    /// streams is refused `INVALID`, and the first socket's `Error` is still delivered.
    #[test]
    fn no_route_connect_holds_its_streams() {
        let mut h = H::new();
        let a = h.socket(Kind::TcpStream);
        let (rx, tx) = h.ends(4096);
        h.fake.channel_refusal.insert(a.0, Error::ShouldWait);
        let t = h.send(
            a,
            enc(|b| {
                Connect {
                    addr: [10, 9, 9, 9],
                    port: 80,
                }
                .encode(b)
            }),
            &[rx, tx],
        );
        assert!(h.out(a).is_empty());
        assert!(!h.closed(rx) && !h.closed(tx));
        let dup = |h: &mut H, of: Handle| {
            let d = h.handle();
            let info = h.fake.infos[&of.0];
            h.fake.infos.insert(d.0, info);
            h.fake.streams.insert(d.0, (VecDeque::new(), 4096));
            d
        };
        let l = h.listener(LO, 8080, 4, false);
        let b = h.socket(Kind::TcpStream);
        let (rx2, tx2) = (dup(&mut h, rx), dup(&mut h, tx));
        let t2 = h.send(
            b,
            enc(|m| {
                Connect {
                    addr: LO,
                    port: 8080,
                }
                .encode(m)
            }),
            &[rx2, tx2],
        );
        assert_eq!(h.status(b, t2), invalid());
        assert!(h.closed(rx2) && h.closed(tx2));
        let c = h.handle();
        let (rx3, tx3) = (dup(&mut h, rx), dup(&mut h, tx));
        let t3 = h.send(l, enc(|m| Accept.encode(m)), &[c, rx3, tx3]);
        assert_eq!(h.status(l, t3), invalid());
        // The first socket's reply and `Error` go out once its channel takes them; then its
        // ends close and their streams are free.
        h.fake.channel_refusal.remove(&a.0);
        h.advance(BACKOFF_NS);
        assert_eq!(h.status(a, t), OK);
        let events = h.events(a);
        assert_eq!(events.len(), 1);
        assert_eq!(
            net::Error::decode(&events[0].1).unwrap().kind,
            ErrKind::Unreachable
        );
        assert!(h.closed(rx) && h.closed(tx));
        assert!(!h.table.held().holds(h.fake.infos[&rx.0].id));
    }

    /// A `Listen` with backlog 0 (a raw client: `sumi-net` asks at least 1) is refused (the
    /// protocol's decoder already refuses it, `BAD_MESSAGE`; `netd` would answer `INVALID`),
    /// nothing is made, and the socket stays bound: a listen with a backlog then works.
    #[test]
    fn listen_backlog_zero_is_refused() {
        let mut h = H::new();
        let l = h.socket(Kind::TcpListener);
        let t = h.send(
            l,
            enc(|b| {
                Bind {
                    addr: LO,
                    port: 8080,
                }
                .encode(b)
            }),
            &[],
        );
        assert_eq!(h.status(l, t), OK);
        let mut raw = enc(|b| net::Listen { backlog: 1 }.encode(b));
        raw[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&0u16.to_le_bytes());
        let t = h.send(l, raw, &[]);
        assert_ne!(h.status(l, t), OK);
        assert_eq!(h.table.ledger().buffers(APP), 0);
        let t = h.send(l, enc(|b| net::Listen { backlog: 1 }.encode(b)), &[]);
        assert_eq!(h.status(l, t), OK);
    }

    /// `Accepted` replies never take a listener's outbox past [`OUTBOX_MAX`]: with the
    /// listener's channel full, connections past that wait in its queue (their `Accept`s
    /// too) and are handed out once the channel takes the replies.
    #[test]
    fn accepted_replies_respect_the_outbox() {
        let mut h = H::new();
        let l = h.listener(LO, 8080, 16, false);
        let n = OUTBOX_MAX + 2;
        let mut txids = Vec::new();
        for _ in 0..n {
            txids.push(h.accept(l, 4096).3);
        }
        h.fake.channel_refusal.insert(l.0, Error::ShouldWait);
        h.clock = false;
        for _ in 0..n {
            let (_, _, _, st) = h.connect(LO, 8080, 4096);
            assert_eq!(st, OK);
        }
        let s = h
            .table
            .sockets
            .values()
            .find(|s| s.control == Some(l))
            .unwrap();
        assert!(s.outbox.len() <= OUTBOX_MAX, "{}", s.outbox.len());
        let State::Listening {
            l: listener,
            accepts,
        } = &s.state
        else {
            panic!("listening")
        };
        assert_eq!(listener.queue.len(), n - OUTBOX_MAX);
        assert_eq!(accepts.len(), n - OUTBOX_MAX);
        h.fake.channel_refusal.remove(&l.0);
        h.clock = true;
        h.advance(BACKOFF_NS);
        for t in txids {
            assert_eq!(h.status(l, t), OK);
        }
    }

    /// A frame on `net0`'s wire from `src` to 10.0.2.15:`dst_port`, a UDP datagram carrying
    /// `payload`, put straight into a receive slot (a peer that forges its source).
    fn inject_udp(h: &mut H, src: (Ipv4, u16), dst_port: u16, payload: &[u8]) {
        use smoltcp::wire::{
            EthernetFrame, EthernetProtocol, EthernetRepr, IpProtocol, Ipv4Packet, Ipv4Repr,
            UdpPacket, UdpRepr,
        };
        let caps = smoltcp::phy::ChecksumCapabilities::default();
        let (src_ip, dst_ip) = (
            Ipv4Address::from_octets(src.0),
            Ipv4Address::new(10, 0, 2, 15),
        );
        let udp_len = 8 + payload.len();
        let mut frame = vec![0u8; 14 + 20 + udp_len];
        EthernetRepr {
            src_addr: EthernetAddress([0x52, 0x54, 0, 0, 0, 2]),
            dst_addr: EthernetAddress::BROADCAST,
            ethertype: EthernetProtocol::Ipv4,
        }
        .emit(&mut EthernetFrame::new_unchecked(&mut frame[..]));
        Ipv4Repr {
            src_addr: src_ip,
            dst_addr: dst_ip,
            next_header: IpProtocol::Udp,
            payload_len: udp_len,
            hop_limit: 64,
        }
        .emit(&mut Ipv4Packet::new_unchecked(&mut frame[14..34]), &caps);
        UdpRepr {
            src_port: src.1,
            dst_port,
        }
        .emit(
            &mut UdpPacket::new_unchecked(&mut frame[34..]),
            &src_ip.into(),
            &dst_ip.into(),
            payload.len(),
            |b| b.copy_from_slice(payload),
            &caps,
        );
        let pool = h.fake.pools_made.last().unwrap().0;
        let slot = h.wire.as_mut().unwrap().rx_free.pop_front().unwrap();
        crate::device::testing::deliver(&mut h.fake, pool, slot, &frame);
        h.stack
            .driver_message(&mut h.fake, &received(&[(slot, frame.len() as u16)]), h.now);
        h.run();
    }

    /// A datagram arriving on `net0` with a 127/8 source is a forged loopback peer: it is
    /// dropped before smoltcp, so a socket that has sent to 127.0.0.1:53 over `lo` does not
    /// take it; a datagram from a real peer it sent to on `net0` gets in.
    #[test]
    fn forged_loopback_source_on_net0_is_dropped() {
        let mut h = H::with_net0();
        let client = h.socket(Kind::Udp);
        let datagram = |addr, port, bytes: &[u8]| {
            enc(|b| {
                SendTo {
                    addr,
                    port,
                    bytes: bytes.to_vec(),
                }
                .encode(b)
            })
        };
        let t = h.send(client, datagram(LO, 53, b"query"), &[]);
        assert_eq!(h.status(client, t), OK);
        let t = h.send(client, datagram([10, 0, 2, 2], 5353, b"query"), &[]);
        assert_eq!(h.status(client, t), OK);
        let (_, port) = h.local(client);
        let dropped = |h: &H| {
            h.stack
                .interfaces(h.now)
                .iter()
                .find(|i| i.name == "net0")
                .map(|i| i.rx_dropped)
                .unwrap()
        };
        let before = dropped(&h);
        inject_udp(&mut h, (LO, 53), port, b"forged");
        assert!(h.events(client).is_empty(), "{:?}", h.events(client));
        assert_eq!(dropped(&h), before + 1, "the forged frame is counted");
        inject_udp(&mut h, ([10, 0, 2, 2], 5353), port, b"real");
        assert_eq!(dropped(&h), before + 1);
        let got = h.events(client);
        assert_eq!(got.len(), 1);
        let r = Received::decode(&got[0].1).unwrap();
        assert_eq!(
            (r.addr, r.port, &r.bytes[..]),
            ([10, 0, 2, 2], 5353, &b"real"[..])
        );
    }

    /// R7 with NET4: `net0`'s own address is reached only through `lo`, so a datagram arriving
    /// on `net0` with that source is forged. A grant-less socket that sent to OWN:5353 (so has
    /// it in its peer set) does not take it; the frame is dropped before smoltcp and counted.
    /// The real OWN:5353, a local socket answering through `lo`, still gets in.
    #[test]
    fn forged_own_source_on_net0_is_dropped() {
        let mut h = H::with_net0();
        let (server, st) = udp_bind(&mut h, OWN, 5353, true);
        assert_eq!(st, OK);
        let (client, st) = udp_bind(&mut h, [0, 0, 0, 0], 0, false);
        assert_eq!(st, OK);
        let (_, port) = h.local(client);
        let t = h.send(client, datagram(OWN, 5353, b"query"), &[]);
        assert_eq!(h.status(client, t), OK);
        assert_eq!(received_by(&h, server).len(), 1);
        let dropped = |h: &H| {
            h.stack
                .interfaces(h.now)
                .iter()
                .find(|i| i.name == "net0")
                .map(|i| i.rx_dropped)
                .unwrap()
        };
        let before = dropped(&h);
        inject_udp(&mut h, (OWN, 5353), port, b"forged");
        assert!(received_by(&h, client).is_empty(), "{:?}", h.events(client));
        assert_eq!(dropped(&h), before + 1, "the forged frame is counted");
        let t = h.send(server, datagram(OWN, port, b"real"), &[]);
        assert_eq!(h.status(server, t), OK);
        let got = received_by(&h, client);
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].addr, got[0].port, &got[0].bytes[..]),
            (OWN, 5353, &b"real"[..])
        );
        assert_eq!(dropped(&h), before + 1);
    }

    /// `net0`'s address is in every place it is put, or in none: on `net0`, on `lo`, in the
    /// routes, and in what the frame device takes for a forged source. So with a fixed address
    /// taken down and up, and with a lease, its loss and the fallback after it.
    #[test]
    fn address_goes_everywhere_together() {
        const LEASED: Ipv4 = [10, 0, 2, 30];
        const FALLBACK: Ipv4 = [10, 0, 2, 40];
        /// `net0` has `now` of the addresses any test here gives it, and no other.
        fn has(h: &mut H, now: Option<Ipv4>) {
            assert_eq!(h.stack.frame_addrs(), Vec::from_iter(now));
            let (lo, _) = h.stack.parts(Which::Lo).unwrap();
            assert_eq!(lo.ip_addrs().len(), 1 + usize::from(now.is_some()));
            for addr in [OWN, LEASED, FALLBACK] {
                let own = now == Some(addr);
                assert_eq!(h.stack.route(addr) == Some(Which::Lo), own, "{addr:?}");
                let dropped = |h: &H| h.stack.interfaces(h.now)[1].rx_dropped;
                let before = dropped(h);
                inject_udp(h, (addr, 5353), 9, b"forged");
                assert_eq!(dropped(h) - before, u64::from(own), "{addr:?} at {now:?}");
            }
        }
        let mut h = H::with_net0();
        for down in [false, true, false] {
            h.stack.set_down(down, h.now);
            has(&mut h, (!down).then_some(OWN));
        }
        let mut h = H::with_net0_file("net0 = dhcp fallback static 10.0.2.40/24\n");
        h.clock = false;
        let lease = crate::iface::Lease {
            addr: LEASED,
            prefix: 24,
            gateway: Some([10, 0, 2, 2]),
            dns: vec![],
            lease_s: 3600,
        };
        h.stack.take_lease(lease, h.now);
        has(&mut h, Some(LEASED));
        h.stack.lease_lost(h.now);
        has(&mut h, None);
        h.advance(crate::iface::FALLBACK_AFTER_NS);
        has(&mut h, Some(FALLBACK));
    }

    // Task 8: grants, through `crate::conns` as the program hands it every request (reworked
    // after the owner's 2026-12-20 ruling: a listen grant is shown in `Bind`).

    /// A request `msg` on the connection `conn` from `app`, with `handles`, then a run.
    fn ask(
        h: &mut H,
        conns: &mut Conns,
        conn: u64,
        mut msg: Vec<u8>,
        app: u64,
        handles: &[Handle],
    ) -> Answer {
        let txid = h.next_txid;
        h.next_txid += 1;
        set_txid(&mut msg, txid).unwrap();
        let a = conns.request(
            conn,
            &msg,
            app,
            handles,
            &h.stack,
            &h.settings,
            &mut h.table,
            &mut h.fake,
            h.now,
        );
        h.run();
        a
    }

    fn replied(a: &Answer) -> Status {
        match a {
            Answer::Reply(b) => Header::decode(b).unwrap().status,
            other => panic!("{other:?}"),
        }
    }

    /// `Grant { action, app }` on the admin connection, served as `key` on a server end whose
    /// id is `key + 2^52` (as the program serves it: `handle_info`, `Server::adopt`): the client
    /// end the holder gets (its peer that id), or the refusal.
    fn grant(
        h: &mut H,
        conns: &mut Conns,
        action: net::Action,
        app: u64,
        key: u64,
    ) -> Result<Handle, Status> {
        match ask(
            h,
            conns,
            ADMIN,
            enc(|b| net::Grant { action, app }.encode(b)),
            app,
            &[],
        ) {
            Answer::Grant { app: a, access, .. } => {
                assert_eq!(a, app);
                let end = key + (1 << 52);
                conns.grant_served(key, access, end, &mut h.table);
                Ok(h.chan_end(end + 1, end))
            }
            other => Err(replied(&other)),
        }
    }

    fn listen(proto: Proto, port: u16) -> net::Action {
        net::Action::Listen { proto, port }
    }

    /// `Socket` of `kind` on `conn` from `app`: its control channel, or the status.
    fn socket_via(
        h: &mut H,
        conns: &mut Conns,
        conn: u64,
        app: u64,
        kind: Kind,
    ) -> Result<Handle, Status> {
        let c = h.handle();
        let a = ask(
            h,
            conns,
            conn,
            enc(|b| net::Socket { kind }.encode(b)),
            app,
            &[c],
        );
        match replied(&a) {
            OK => Ok(c),
            s => {
                assert!(h.closed(c), "a refused socket's channel is closed");
                Err(s)
            }
        }
    }

    /// `Bind` on `s`, showing `grant` if any: its status, after checking that the reply hands
    /// the shown handle back (and that `netd` did not close it).
    fn bind(h: &mut H, s: Handle, addr: Ipv4, port: u16, grant: Option<Handle>) -> Status {
        let t = h.send(s, enc(|b| Bind { addr, port }.encode(b)), grant.as_slice());
        assert_eq!(
            h.reply_handles(s, t),
            grant.iter().map(|g| g.0).collect::<Vec<_>>(),
            "the shown handle comes back"
        );
        assert!(grant.is_none_or(|g| !h.closed(g)));
        h.status(s, t)
    }

    fn conns() -> Conns {
        let mut c = Conns::new();
        c.opened(PLAIN, Access::Plain);
        c.opened(ADMIN, Access::Admin);
        c
    }

    /// NET4, NET5: a listen grant for tcp:8080, shown in `Bind`, lets a socket of its app
    /// bind 0.0.0.0:8080 or an interface's address on 8080, and not 8081; a socket of another
    /// app showing it, or one showing none, still cannot bind 0.0.0.0:8080; it is no grant for
    /// UDP. A udp:53 grant is the same for UDP. The grant comes back every time.
    #[test]
    fn grant_is_for_one_action_and_app() {
        let mut h = H::with_net0();
        let mut c = conns();
        let g = grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L).unwrap();
        let l = socket_via(&mut h, &mut c, PLAIN, APP, Kind::TcpListener).unwrap();
        let denied = from_error(Error::AccessDenied);
        assert_eq!(bind(&mut h, l, [0; 4], 8081, Some(g)), denied);
        assert_eq!(bind(&mut h, l, [10, 0, 2, 15], 8081, Some(g)), denied);
        assert_eq!(bind(&mut h, l, [10, 0, 2, 15], 8080, Some(g)), OK);
        // Handed on to another app: no grant for its socket.
        let other = socket_via(&mut h, &mut c, PLAIN, 99, Kind::TcpListener).unwrap();
        assert_eq!(bind(&mut h, other, [0; 4], 8080, Some(g)), denied);
        // No grant shown.
        let plain = socket_via(&mut h, &mut c, PLAIN, APP, Kind::TcpListener).unwrap();
        assert_eq!(bind(&mut h, plain, [0; 4], 8080, None), denied);
        // No grant for UDP.
        let u = socket_via(&mut h, &mut c, PLAIN, APP, Kind::Udp).unwrap();
        assert_eq!(bind(&mut h, u, [0; 4], 8080, Some(g)), denied);
        assert_eq!(h.table.rows(Some(APP)).len(), 3);
        // UDP.
        let ug = grant(&mut h, &mut c, listen(Proto::Udp, 53), 8, GRANT_C).unwrap();
        let tl = socket_via(&mut h, &mut c, PLAIN, 8, Kind::TcpListener).unwrap();
        assert_eq!(bind(&mut h, tl, [0; 4], 53, Some(ug)), denied);
        let u = socket_via(&mut h, &mut c, PLAIN, 8, Kind::Udp).unwrap();
        assert_eq!(bind(&mut h, u, [0; 4], 54, Some(ug)), denied);
        assert_eq!(bind(&mut h, u, [0; 4], 53, Some(ug)), OK);
        let pu = socket_via(&mut h, &mut c, PLAIN, 8, Kind::Udp).unwrap();
        assert_eq!(bind(&mut h, pu, [0; 4], 53, None), denied);
        // A port-0 grant is no grant: refused, nothing counted.
        assert_eq!(
            grant(&mut h, &mut c, listen(Proto::Tcp, 0), APP, PLAIN + 9).err(),
            Some(from_error(Error::Invalid))
        );
        assert_eq!(c.grants(APP), 1);
        assert_eq!(h.table.listen_grants().len(), 2);
        // Sockets are made on plain connections only.
        for conn in [ADMIN, GRANT_L, GRANT_C] {
            assert_eq!(
                socket_via(&mut h, &mut c, conn, APP, Kind::TcpListener),
                Err(denied),
                "{conn}"
            );
        }
    }

    /// On a listen grant itself only `GetStatus` is taken: `Socket` is `ACCESS_DENIED` (its
    /// handle closed), and so are `Sockets` and `Configure`.
    #[test]
    fn listen_grant_takes_only_get_status() {
        let mut h = H::new();
        let mut c = conns();
        grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L).unwrap();
        for kind in [Kind::TcpListener, Kind::TcpStream, Kind::Udp, Kind::Echo] {
            assert_eq!(
                socket_via(&mut h, &mut c, GRANT_L, APP, kind),
                Err(from_error(Error::AccessDenied))
            );
        }
        assert!(h.table.is_empty());
        let a = ask(
            &mut h,
            &mut c,
            GRANT_L,
            enc(|b| net::GetStatus.encode(b)),
            APP,
            &[],
        );
        let Answer::Reply(b) = a else { panic!("{a:?}") };
        assert!(net::StatusReply::decode(&b).is_ok());
    }

    /// The grant is not used up: once its first socket closes, another socket binds the same
    /// port with it (a server restarting its listener).
    #[test]
    fn grant_is_reused_after_its_socket_closes() {
        let mut h = H::new();
        let mut c = conns();
        let g = grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L).unwrap();
        let first = socket_via(&mut h, &mut c, PLAIN, APP, Kind::TcpListener).unwrap();
        assert_eq!(bind(&mut h, first, [0; 4], 8080, Some(g)), OK);
        h.fake.peer_closed.push(first.0);
        h.run();
        assert!(h.table.is_empty());
        let again = socket_via(&mut h, &mut c, PLAIN, APP, Kind::TcpListener).unwrap();
        assert_eq!(bind(&mut h, again, [0; 4], 8080, Some(g)), OK);
    }

    /// A listener bound with a grant lives as long as its socket: closing the grant changes
    /// nothing for it (it still accepts), takes the grant's count, and its end is no grant any
    /// more (shown again, it is refused and handed back).
    #[test]
    fn listener_outlives_its_grant() {
        let mut h = H::new();
        let mut c = conns();
        let g = grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L).unwrap();
        let l = socket_via(&mut h, &mut c, PLAIN, APP, Kind::TcpListener).unwrap();
        assert_eq!(bind(&mut h, l, [0; 4], 8080, Some(g)), OK);
        let t = h.send(l, enc(|b| net::Listen { backlog: 4 }.encode(b)), &[]);
        assert_eq!(h.status(l, t), OK);
        c.closed(GRANT_L, &mut h.table);
        assert_eq!(c.grants(APP), 0);
        assert_eq!(c.access(GRANT_L), None);
        assert!(h.table.listen_grants().is_empty());
        let (_ac, arx, atx, st) = h.connect(LO, 8080, 4096);
        assert_eq!(st, OK);
        let (_bc, brx, _btx, t) = h.accept(l, 4096);
        assert_eq!(Accepted::decode(&h.reply(l, t).1).unwrap().addr, LO);
        h.write(atx, b"still here");
        assert_eq!(h.take(brx), b"still here");
        let _ = arx;
        let again = socket_via(&mut h, &mut c, PLAIN, APP, Kind::TcpListener).unwrap();
        assert_eq!(
            bind(&mut h, again, [0; 4], 8081, Some(g)),
            from_error(Error::AccessDenied)
        );
    }

    /// At most `GRANTS_PER_APP` grants are counted for one app (`BUSY` past that); another app
    /// has its own count; one closing, or one the program could not serve, frees its place.
    #[test]
    fn grants_are_capped_per_app() {
        let mut h = H::new();
        let mut c = conns();
        for i in 0..GRANTS_PER_APP as u64 {
            assert!(grant(&mut h, &mut c, listen(Proto::Tcp, 8000), APP, GRANT_L + i).is_ok());
        }
        assert_eq!(
            grant(&mut h, &mut c, listen(Proto::Tcp, 8000), APP, PLAIN + 100).err(),
            Some(BUSY)
        );
        assert_eq!(c.grants(APP), GRANTS_PER_APP);
        assert!(
            grant(
                &mut h,
                &mut c,
                listen(Proto::Tcp, 8000),
                APP + 1,
                PLAIN + 101
            )
            .is_ok()
        );
        assert_eq!(h.table.listen_grants().len(), GRANTS_PER_APP + 1);
        c.closed(GRANT_L, &mut h.table);
        assert_eq!(h.table.listen_grants().len(), GRANTS_PER_APP);
        let action = net::Action::Configure {
            iface: "net0".into(),
        };
        let a = ask(
            &mut h,
            &mut c,
            ADMIN,
            enc(|b| net::Grant { action, app: APP }.encode(b)),
            1,
            &[],
        );
        assert!(matches!(a, Answer::Grant { app: APP, .. }), "{a:?}");
        assert_eq!(c.grants(APP), GRANTS_PER_APP);
        // The program could not serve it: its place is free again.
        c.grant_failed(APP);
        assert_eq!(c.grants(APP), GRANTS_PER_APP - 1);
    }

    /// `Grant` only on the admin connection: on a plain connection, a listen grant or a
    /// configure grant it is `ACCESS_DENIED`, and nothing is counted.
    #[test]
    fn grant_is_refused_on_plain_connections_and_grants() {
        let mut h = H::new();
        let mut c = conns();
        assert!(grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L).is_ok());
        let action = net::Action::Configure {
            iface: "net0".into(),
        };
        assert!(grant(&mut h, &mut c, action.clone(), APP, GRANT_C).is_ok());
        for conn in [PLAIN, GRANT_L, GRANT_C] {
            let g = h.handle();
            let msg = enc(|b| {
                net::Grant {
                    action: listen(Proto::Tcp, 22),
                    app: APP,
                }
                .encode(b)
            });
            let a = ask(&mut h, &mut c, conn, msg, APP, &[g]);
            assert_eq!(replied(&a), from_error(Error::AccessDenied), "{conn}");
            assert!(h.closed(g));
        }
        assert_eq!(c.grants(APP), 2);
        // A configure grant for what is no frame device's interface is refused.
        for iface in ["lo", "eth0", "net"] {
            let action = net::Action::Configure {
                iface: iface.into(),
            };
            assert_eq!(
                grant(&mut h, &mut c, action, APP, PLAIN + 50).err(),
                Some(from_error(Error::Invalid)),
                "{iface}"
            );
        }
    }

    /// A configure grant takes `Configure` for its interface only (another is
    /// `ACCESS_DENIED`), and `GetStatus`; no `Socket`, `Sockets` or `Grant`. The admin
    /// connection takes `Configure` for any interface; a plain connection none.
    #[test]
    fn configure_grant_is_for_its_interface() {
        let mut h = H::new();
        let mut c = conns();
        let action = net::Action::Configure {
            iface: "net0".into(),
        };
        assert!(grant(&mut h, &mut c, action, APP, GRANT_C).is_ok());
        let configure = |iface: &str| {
            enc(|b| {
                net::Configure {
                    iface: iface.into(),
                    setting: net::Setting::Dhcp,
                }
                .encode(b)
            })
        };
        let a = ask(&mut h, &mut c, GRANT_C, configure("net1"), APP, &[]);
        assert_eq!(replied(&a), from_error(Error::AccessDenied));
        let a = ask(&mut h, &mut c, GRANT_C, configure("net0"), APP, &[]);
        assert!(
            matches!(&a, Answer::Configure { configure, .. } if configure.iface == "net0"),
            "{a:?}"
        );
        let a = ask(&mut h, &mut c, ADMIN, configure("net1"), APP, &[]);
        assert!(matches!(&a, Answer::Configure { .. }), "{a:?}");
        let a = ask(&mut h, &mut c, PLAIN, configure("net0"), APP, &[]);
        assert_eq!(replied(&a), from_error(Error::AccessDenied));
        let a = ask(&mut h, &mut c, GRANT_L, configure("net0"), APP, &[]);
        assert_eq!(replied(&a), sumi_proto::UNSUPPORTED, "no such connection");
        c.opened(
            GRANT_L,
            Access::Listen {
                app: APP,
                grant: TCP_8080,
                end: 0,
            },
        );
        let a = ask(&mut h, &mut c, GRANT_L, configure("net0"), APP, &[]);
        assert_eq!(
            replied(&a),
            from_error(Error::AccessDenied),
            "a listen grant"
        );
        assert_eq!(
            socket_via(&mut h, &mut c, GRANT_C, APP, Kind::TcpListener),
            Err(from_error(Error::AccessDenied))
        );
        let a = ask(
            &mut h,
            &mut c,
            GRANT_C,
            enc(|b| net::Sockets.encode(b)),
            APP,
            &[],
        );
        assert_eq!(replied(&a), from_error(Error::AccessDenied));
        let a = ask(
            &mut h,
            &mut c,
            GRANT_C,
            enc(|b| net::GetStatus.encode(b)),
            APP,
            &[],
        );
        let Answer::Reply(b) = a else { panic!() };
        assert_eq!(
            net::StatusReply::decode(&b).unwrap().interfaces[0].name,
            "lo"
        );
    }

    /// `Sockets` on a plain connection lists the asking app's sockets only (by the stamp); on
    /// the admin connection every app's; on a listen grant it is refused.
    #[test]
    fn plain_connection_lists_only_its_app() {
        let mut h = H::new();
        let mut c = conns();
        let l = socket_via(&mut h, &mut c, PLAIN, APP, Kind::TcpListener).unwrap();
        assert_eq!(bind(&mut h, l, LO, 8080, None), OK);
        let u = socket_via(&mut h, &mut c, PLAIN, 8, Kind::Udp).unwrap();
        assert_eq!(bind(&mut h, u, LO, 5353, None), OK);
        let list = |a: Answer| {
            let Answer::Reply(b) = a else { panic!("{a:?}") };
            net::SocketList::decode(&b).unwrap().sockets
        };
        let sockets = enc(|b| net::Sockets.encode(b));
        let own = list(ask(&mut h, &mut c, PLAIN, sockets.clone(), APP, &[]));
        assert_eq!(
            own,
            [SocketRow {
                app: APP,
                kind: Kind::TcpListener,
                local: (LO, 8080),
                peer: None,
                state: 0,
            }]
        );
        let other = list(ask(&mut h, &mut c, PLAIN, sockets.clone(), 8, &[]));
        assert_eq!(other.len(), 1);
        assert_eq!(
            (other[0].app, other[0].kind, other[0].local),
            (8, Kind::Udp, (LO, 5353))
        );
        let nobody = list(ask(&mut h, &mut c, PLAIN, sockets.clone(), 9, &[]));
        assert!(nobody.is_empty());
        let all = list(ask(&mut h, &mut c, ADMIN, sockets.clone(), 9, &[]));
        assert_eq!(all.iter().map(|r| r.app).collect::<Vec<_>>(), [APP, 8]);
        c.opened(
            GRANT_L,
            Access::Listen {
                app: APP,
                grant: TCP_8080,
                end: 0,
            },
        );
        let a = ask(&mut h, &mut c, GRANT_L, sockets, APP, &[]);
        assert_eq!(replied(&a), from_error(Error::AccessDenied));
    }

    // Milestone 4 Task 2 (R2, R5): changes last until reboot; `Save` writes them, `Renew`
    // asks DHCP again.

    fn set(setting: net::Setting) -> net::Configure {
        net::Configure {
            iface: "net0".into(),
            setting,
        }
    }

    fn fixed(last: u8) -> net::Setting {
        net::Setting::Static {
            addr: [10, 0, 2, last],
            prefix: 24,
            gateway: Some([10, 0, 2, 2]),
            dns: vec![],
        }
    }

    /// `Status`'s `file`, asked on a plain connection as `net` asks it.
    fn file_state(h: &mut H, c: &mut Conns) -> net::FileState {
        let a = ask(h, c, PLAIN, enc(|b| net::GetStatus.encode(b)), APP, &[]);
        let Answer::Reply(b) = a else { panic!("{a:?}") };
        net::StatusReply::decode(&b).unwrap().file
    }

    /// A stand-in for `/etc/net.conf` that `Save` writes through (`conf::save` in the
    /// program): its text, whether it refuses writes, and how many were tried.
    #[derive(Default)]
    struct File {
        text: Option<String>,
        read_only: bool,
        writes: usize,
    }

    impl File {
        fn write(&mut self) -> impl FnOnce(&str) -> std::io::Result<()> + '_ {
            move |text| {
                self.writes += 1;
                if self.read_only {
                    return Err(std::io::ErrorKind::PermissionDenied.into());
                }
                self.text = Some(text.to_owned());
                Ok(())
            }
        }
    }

    /// `Configure` carried out (`crate::configure`): a static address is applied at once and
    /// recorded in the running settings, whose text reads back as them; `Down` takes the
    /// address away and `Up` brings it back (`down` marks the line, spec §5.6), a repeat
    /// changing nothing; `lo` is fixed and `net1` is no interface; a bad address changes
    /// nothing; `Dhcp` while already on DHCP is nothing (the lease kept). None of it writes
    /// `/etc/net.conf` (R2): what `netd` read stays the file.
    #[test]
    fn configure_applies_to_the_running_settings() {
        use crate::configure::apply;
        let mut h = H::with_net0();
        let file = h.settings.file().clone();
        assert!(
            apply(&mut h.stack, &mut h.settings, &set(fixed(20)), h.now).unwrap(),
            "changed"
        );
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 20]]);
        let text = h.settings.running().text();
        assert_eq!(&parse(&text).unwrap(), h.settings.running());
        assert!(text.contains("net0 = static 10.0.2.20/24 gateway 10.0.2.2\n"));
        assert!(
            apply(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Down),
                h.now
            )
            .unwrap()
        );
        let text = h.settings.running().text();
        assert!(text.contains("net0 = down static 10.0.2.20/24 gateway 10.0.2.2\n"));
        assert!(h.settings.running().is_down("net0"));
        assert!(h.stack.frame_addrs().is_empty());
        assert!(!h.stack.interfaces(h.now)[1].up);
        assert_eq!(
            apply(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Down),
                h.now
            ),
            Ok(false)
        );
        assert!(apply(&mut h.stack, &mut h.settings, &set(net::Setting::Up), h.now).unwrap());
        let text = h.settings.running().text();
        assert!(text.contains("net0 = static 10.0.2.20/24 gateway 10.0.2.2\n"));
        assert!(!text.contains("down"));
        assert!(!h.settings.running().is_down("net0"));
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 20]]);
        assert_eq!(
            apply(&mut h.stack, &mut h.settings, &set(net::Setting::Up), h.now),
            Ok(false)
        );
        for bad in [[127, 0, 0, 1], [0, 0, 0, 0], [224, 0, 0, 1]] {
            let s = net::Setting::Static {
                addr: bad,
                prefix: 8,
                gateway: None,
                dns: vec![],
            };
            assert_eq!(
                apply(&mut h.stack, &mut h.settings, &set(s), h.now),
                Err(from_error(Error::Invalid))
            );
        }
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 20]]);
        let lo = net::Configure {
            iface: "lo".into(),
            setting: net::Setting::Dhcp,
        };
        assert_eq!(
            apply(&mut h.stack, &mut h.settings, &lo, h.now),
            Err(from_error(Error::Invalid))
        );
        let net1 = net::Configure {
            iface: "net1".into(),
            setting: net::Setting::Dhcp,
        };
        assert_eq!(
            apply(&mut h.stack, &mut h.settings, &net1, h.now),
            Err(sumi_proto::NOT_FOUND)
        );
        // DHCP: the address goes until a lease comes; the running settings say so.
        assert!(
            apply(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Dhcp),
                h.now
            )
            .unwrap()
        );
        assert!(h.stack.frame_addrs().is_empty());
        assert!(h.settings.running().text().contains("net0 = dhcp\n"));
        // DHCP again while on DHCP: nothing, the lease kept.
        h.stack.take_lease(
            crate::iface::Lease {
                addr: [10, 0, 2, 15],
                prefix: 24,
                gateway: Some([10, 0, 2, 2]),
                dns: vec![],
                lease_s: 3600,
            },
            h.now,
        );
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 15]]);
        let before = h.settings.running().clone();
        assert_eq!(
            apply(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Dhcp),
                h.now
            ),
            Ok(false)
        );
        assert_eq!(h.settings.running(), &before);
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 15]]);
        assert_eq!(h.settings.file(), &file, "nothing was written");
    }

    /// `Configure { Dhcp }` on `net0 = dhcp dns D …` (milestone 3 Task 5) sets plain `dhcp`:
    /// the line's DNS servers are dropped from the running settings, the fallback kept, DHCP
    /// asked again; a second `Dhcp` is then nothing.
    #[test]
    fn configure_dhcp_drops_the_lines_servers() {
        use crate::configure::apply;
        let mut h = H::with_net0_file("net0 = dhcp dns 127.0.0.1 fallback static 192.168.1.9/16\n");
        assert_eq!(h.stack.interfaces(h.now)[1].dns, [[127, 0, 0, 1]]);
        let dhcp = set(net::Setting::Dhcp);
        assert!(apply(&mut h.stack, &mut h.settings, &dhcp, h.now).unwrap());
        let text = h.settings.running().text();
        assert!(
            text.contains("net0 = dhcp fallback static 192.168.1.9/16\n"),
            "{text}"
        );
        assert_eq!(
            h.stack.net0_conf(),
            &crate::conf::IfaceConf::Dhcp {
                dns: vec![],
                fallback: Some(crate::conf::Static {
                    addr: [192, 168, 1, 9],
                    prefix: 16,
                    gateway: None,
                    dns: vec![],
                }),
            }
        );
        assert!(h.stack.interfaces(h.now)[1].dns.is_empty());
        assert_eq!(
            apply(&mut h.stack, &mut h.settings, &dhcp, h.now),
            Ok(false)
        );
    }

    /// R2: a `Configure` never writes `/etc/net.conf`. After a change `Status` says the
    /// running settings differ from the file; the same setting back says they are the same
    /// again; `Down` differs and `Up` is the same again. The comparison is of the settings,
    /// not the text: a file of comments alone against a running `net0 = dhcp` line is the
    /// same.
    #[test]
    fn configure_does_not_write_the_file() {
        use crate::configure::configure;
        let mut h = H::with_net0();
        let mut c = conns();
        let read = h.settings.file().clone();
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Same);
        assert_eq!(
            configure(&mut h.stack, &mut h.settings, &set(fixed(20)), false, h.now),
            Outcome::Status(OK)
        );
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 20]]);
        assert_eq!(h.settings.file(), &read, "the file is unchanged");
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        assert_eq!(
            configure(&mut h.stack, &mut h.settings, &set(fixed(15)), false, h.now),
            Outcome::Status(OK)
        );
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Same);
        assert_eq!(
            configure(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Down),
                false,
                h.now
            ),
            Outcome::Status(OK)
        );
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        assert_eq!(
            configure(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Up),
                false,
                h.now
            ),
            Outcome::Status(OK)
        );
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Same);
        assert_eq!(h.settings.file(), &read);
        // Comments only, against an explicit `net0 = dhcp` line (`Down` then `Up` writes one
        // into the running settings): the same settings.
        let mut h = H::started_from(FileRead::Read(parse("# by hand\n\n# no lines\n").unwrap()));
        assert_eq!(
            configure(
                &mut h.stack,
                &mut h.settings,
                &set(net::Setting::Down),
                false,
                h.now
            ),
            Outcome::Status(OK)
        );
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        configure(
            &mut h.stack,
            &mut h.settings,
            &set(net::Setting::Up),
            false,
            h.now,
        );
        assert!(h.settings.running().text().contains("net0 = dhcp\n"));
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Same);
    }

    /// `Save` writes the running settings (`NetConf::text`, under a heading naming `net
    /// save`); `Status` then says the same. With no file at the start, `Status` says
    /// `Missing` until a `Save` writes one.
    #[test]
    fn save_writes_the_running_settings() {
        use crate::configure::{configure, save};
        let mut h = H::with_net0();
        let mut c = conns();
        configure(&mut h.stack, &mut h.settings, &set(fixed(20)), false, h.now);
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        let mut file = File::default();
        assert_eq!(save(&mut h.settings, file.write()), Outcome::Status(OK));
        let text = file.text.clone().unwrap();
        assert_eq!(&parse(&text).unwrap(), h.settings.running());
        assert!(text.contains("net0 = static 10.0.2.20/24 gateway 10.0.2.2\n"));
        assert!(text.starts_with("# Written by netd on net save"), "{text}");
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Same);
        // No file at the start.
        let mut h = H::new();
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Missing);
        configure(&mut h.stack, &mut h.settings, &set(fixed(30)), false, h.now);
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        let mut file = File::default();
        assert_eq!(save(&mut h.settings, file.write()), Outcome::Status(OK));
        assert!(file.text.unwrap().contains("net0 = static 10.0.2.30/24"));
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Same);
    }

    /// Coordinator ruling: with no file, `Status` does not hide unsaved changes. `Missing`
    /// while the running settings are the defaults `netd` started with, `Differs` once they
    /// differ (a static address, or `net0` down), `Missing` again back on the defaults. After
    /// a refused file it stays `Refused` whatever runs.
    #[test]
    fn missing_file_then_change_is_differs() {
        use crate::configure::configure;
        let mut h = H::new();
        let mut c = conns();
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Missing);
        configure(&mut h.stack, &mut h.settings, &set(fixed(30)), false, h.now);
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        configure(
            &mut h.stack,
            &mut h.settings,
            &set(net::Setting::Dhcp),
            false,
            h.now,
        );
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Missing);
        configure(
            &mut h.stack,
            &mut h.settings,
            &set(net::Setting::Down),
            false,
            h.now,
        );
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        // Back up: an explicit `net0 = dhcp` line is still the defaults.
        configure(
            &mut h.stack,
            &mut h.settings,
            &set(net::Setting::Up),
            false,
            h.now,
        );
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Missing);
        let mut h = H::started_from(FileRead::Refused { line: 2 });
        configure(&mut h.stack, &mut h.settings, &set(fixed(30)), false, h.now);
        assert_eq!(
            file_state(&mut h, &mut c),
            net::FileState::Refused { line: 2 }
        );
    }

    /// Owner's answer: while the file read at the start was refused, `Save` is refused with
    /// the line (`UNAVAILABLE`, `Failed { reason }`), so a hand-written file is never
    /// overwritten by the defaults; the file is not touched. Changes still work.
    #[test]
    fn save_refused_after_a_refused_file() {
        use crate::configure::{configure, save};
        let mut h = H::with_net0_from(FileRead::Refused { line: 3 });
        let mut c = conns();
        assert_eq!(
            file_state(&mut h, &mut c),
            net::FileState::Refused { line: 3 }
        );
        assert_eq!(
            configure(&mut h.stack, &mut h.settings, &set(fixed(20)), false, h.now),
            Outcome::Status(OK)
        );
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 20]]);
        let mut file = File {
            text: Some("net0 = static 10.0.2.15/24 # mine\nbad line\n".into()),
            ..File::default()
        };
        assert_eq!(
            save(&mut h.settings, file.write()),
            Outcome::Failed("refused at boot (line 3)".into())
        );
        assert_eq!(file.writes, 0);
        assert_eq!(
            file.text.as_deref(),
            Some("net0 = static 10.0.2.15/24 # mine\nbad line\n")
        );
        assert_eq!(
            file_state(&mut h, &mut c),
            net::FileState::Refused { line: 3 }
        );
        // The refusal's reply: `UNAVAILABLE` and the reason, on `Save`'s ordinal.
        let header = Header {
            txid: 77,
            ..Header::new(net::SAVE)
        };
        let reply = crate::serve::outcome_reply(
            &header,
            &Outcome::Failed("refused at boot (line 3)".into()),
        );
        let got = Header::decode(&reply).unwrap();
        assert_eq!(
            (got.ordinal, got.status, got.txid),
            (net::SAVE, sumi_proto::UNAVAILABLE, 77)
        );
        assert_eq!(
            net::Failed::decode(&reply).unwrap().reason,
            "refused at boot (line 3)"
        );
    }

    /// Decision 12 under R2: `net up` on a `netd` that started without a device never writes
    /// the file. With the file not marking `net0` down it answers `OK` and `netd` starts again
    /// (exit 7). With the file marking it down a restart would start it down again, so it
    /// answers `UNAVAILABLE` with the reason and stays, the running mark cleared: the next
    /// `Save` writes `net0` up, and the next `net up` restarts.
    #[test]
    fn up_without_device_under_r2() {
        use crate::configure::{configure, save};
        let up = set(net::Setting::Up);
        for read in [
            FileRead::Read(parse("net0 = dhcp\n").unwrap()),
            FileRead::Missing,
            FileRead::Refused { line: 1 },
        ] {
            let mut h = H::started_from(read.clone());
            assert_eq!(
                configure(&mut h.stack, &mut h.settings, &up, true, h.now),
                Outcome::Restart,
                "{read:?}"
            );
            assert_eq!(h.settings.file(), &read, "nothing written");
        }
        let file = parse("net0 = down dhcp\n").unwrap();
        let mut h = H::started_from(FileRead::Read(file.clone()));
        let mut c = conns();
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Same);
        let reason = "net0 is down in /etc/net.conf; net save, then net up again";
        assert_eq!(
            configure(&mut h.stack, &mut h.settings, &up, true, h.now),
            Outcome::Failed(reason.into())
        );
        assert_eq!(h.settings.file(), &FileRead::Read(file));
        assert!(!h.settings.running().is_down("net0"));
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        // The reply is `Configure`'s refusal with the reason.
        let header = Header {
            txid: 5,
            ..Header::new(net::CONFIGURE)
        };
        let reply = crate::serve::outcome_reply(&header, &Outcome::Failed(reason.into()));
        let got = Header::decode(&reply).unwrap();
        assert_eq!(
            (got.ordinal, got.status, got.txid),
            (net::CONFIGURE, sumi_proto::UNAVAILABLE, 5)
        );
        assert_eq!(net::Failed::decode(&reply).unwrap().reason, reason);
        let mut f = File::default();
        assert_eq!(save(&mut h.settings, f.write()), Outcome::Status(OK));
        let text = f.text.unwrap();
        assert!(
            text.contains("net0 = dhcp\n") && !text.contains("down"),
            "{text}"
        );
        assert_eq!(
            configure(&mut h.stack, &mut h.settings, &up, true, h.now),
            Outcome::Restart
        );
    }

    /// Decision 13: `Grants` on a plain connection lists the asking app's own live listen
    /// grants (each protocol and port once), never another app's; a closed grant goes. Any
    /// other connection is `ACCESS_DENIED`. At most `MAX_GRANTS` rows.
    #[test]
    fn grants_lists_own_app_only() {
        let mut h = H::new();
        let mut c = conns();
        grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L).unwrap();
        grant(&mut h, &mut c, listen(Proto::Udp, 53), APP, GRANT_L + 10).unwrap();
        grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L + 11).unwrap();
        grant(&mut h, &mut c, listen(Proto::Tcp, 22), 8, GRANT_L + 12).unwrap();
        let grants = enc(|b| net::Grants.encode(b));
        let list = |h: &mut H, c: &mut Conns, app: u64| {
            let a = ask(h, c, PLAIN, grants.clone(), app, &[]);
            let Answer::Reply(b) = a else { panic!("{a:?}") };
            net::GrantList::decode(&b).unwrap().grants
        };
        assert_eq!(
            list(&mut h, &mut c, APP),
            [(Proto::Tcp, 8080), (Proto::Udp, 53)]
        );
        assert_eq!(list(&mut h, &mut c, 8), [(Proto::Tcp, 22)]);
        assert!(list(&mut h, &mut c, 9).is_empty());
        c.closed(GRANT_L + 10, &mut h.table);
        assert_eq!(list(&mut h, &mut c, APP), [(Proto::Tcp, 8080)]);
        let action = net::Action::Configure {
            iface: "net0".into(),
        };
        grant(&mut h, &mut c, action, APP, GRANT_C).unwrap();
        for conn in [ADMIN, GRANT_L, GRANT_C] {
            let a = ask(&mut h, &mut c, conn, grants.clone(), APP, &[]);
            assert_eq!(replied(&a), from_error(Error::AccessDenied), "{conn}");
        }
        // More than `MAX_GRANTS` distinct ones (the table, not the per-app count): capped.
        for port in 1..=600 {
            h.table
                .listen_grants_mut()
                .served(5_000_000 + u64::from(port), 9, tcp(port));
        }
        assert_eq!(list(&mut h, &mut c, 9).len(), net::MAX_GRANTS);
    }

    fn tcp(port: u16) -> ListenGrant {
        ListenGrant {
            proto: Proto::Tcp,
            port,
        }
    }

    /// Decision 1 and the owner's answer: `Save` and `Renew` need a configure grant or
    /// `/admin/net`; on a plain connection or a listen grant they are `ACCESS_DENIED`.
    #[test]
    fn save_and_renew_need_a_grant() {
        let mut h = H::new();
        let mut c = conns();
        let action = net::Action::Configure {
            iface: "net0".into(),
        };
        grant(&mut h, &mut c, action, APP, GRANT_C).unwrap();
        grant(&mut h, &mut c, listen(Proto::Tcp, 8080), APP, GRANT_L).unwrap();
        let save = enc(|b| net::Save.encode(b));
        let renew = enc(|b| {
            net::Renew {
                iface: "net0".into(),
            }
            .encode(b)
        });
        for conn in [PLAIN, GRANT_L] {
            for msg in [&save, &renew] {
                let a = ask(&mut h, &mut c, conn, msg.clone(), APP, &[]);
                assert_eq!(replied(&a), from_error(Error::AccessDenied), "{conn}");
            }
        }
        for conn in [GRANT_C, ADMIN] {
            let a = ask(&mut h, &mut c, conn, save.clone(), APP, &[]);
            assert!(matches!(a, Answer::Save { .. }), "{a:?}");
            let a = ask(&mut h, &mut c, conn, renew.clone(), APP, &[]);
            assert!(
                matches!(&a, Answer::Renew { iface, .. } if iface == "net0"),
                "{a:?}"
            );
        }
    }

    /// Decision 14: a configure grant for `net1` cannot renew `net0` (`ACCESS_DENIED`); it
    /// renews `net1` (which is then no interface, `NOT_FOUND`, `crate::configure::renew`), and
    /// it may `Save`, which writes every interface. `/admin/net` renews any.
    #[test]
    fn renew_on_another_interfaces_grant_is_denied() {
        let mut h = H::new();
        let mut c = conns();
        let action = net::Action::Configure {
            iface: "net1".into(),
        };
        grant(&mut h, &mut c, action, APP, GRANT_C).unwrap();
        let renew = |iface: &str| {
            enc(|b| {
                net::Renew {
                    iface: iface.into(),
                }
                .encode(b)
            })
        };
        let a = ask(&mut h, &mut c, GRANT_C, renew("net0"), APP, &[]);
        assert_eq!(replied(&a), from_error(Error::AccessDenied));
        let a = ask(&mut h, &mut c, GRANT_C, renew("net1"), APP, &[]);
        assert!(
            matches!(&a, Answer::Renew { iface, .. } if iface == "net1"),
            "{a:?}"
        );
        assert_eq!(
            crate::configure::renew(&mut h.stack, "net1", false, h.now),
            Err(sumi_proto::NOT_FOUND)
        );
        let a = ask(
            &mut h,
            &mut c,
            GRANT_C,
            enc(|b| net::Save.encode(b)),
            APP,
            &[],
        );
        assert!(matches!(a, Answer::Save { .. }), "{a:?}");
        let a = ask(&mut h, &mut c, ADMIN, renew("net0"), APP, &[]);
        assert!(matches!(a, Answer::Renew { .. }), "{a:?}");
    }

    /// A `Save` that fails changes nothing running (R2): the changes made stay, with their
    /// addresses and the `down` mark, and `Status` still says they differ from the file.
    #[test]
    fn failed_save_changes_nothing() {
        use crate::configure::{configure, save};
        let mut h = H::with_net0();
        let mut c = conns();
        let mut file = File {
            read_only: true,
            ..File::default()
        };
        for setting in [fixed(20), net::Setting::Dhcp, net::Setting::Down] {
            configure(&mut h.stack, &mut h.settings, &set(setting), false, h.now);
            let running = h.settings.running().clone();
            let addrs = h.stack.frame_addrs();
            let down = h.stack.is_down();
            assert!(matches!(
                save(&mut h.settings, file.write()),
                Outcome::Failed(_)
            ));
            assert_eq!(h.settings.running(), &running);
            assert_eq!(h.stack.frame_addrs(), addrs);
            assert_eq!(h.stack.is_down(), down);
            assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        }
        assert_eq!(file.writes, 3);
        assert!(file.text.is_none());
    }

    /// The read-only system (owner's answer: a host test, no guest boot): `Save` answers
    /// `UNAVAILABLE` with `Failed { reason: "read-only" }`, leaves no `net.conf.new`, and the
    /// running setting and `Differs` stay. Checked against the fake and, where the host lets
    /// a directory refuse writes, against `conf::save` in a read-only directory; a write that
    /// fails otherwise (a directory in the way of the rename) is answered with its error.
    #[test]
    fn save_failure_leaves_running_settings() {
        use crate::configure::{configure, save};
        let mut h = H::with_net0();
        let mut c = conns();
        configure(&mut h.stack, &mut h.settings, &set(fixed(20)), false, h.now);
        let mut file = File {
            read_only: true,
            ..File::default()
        };
        assert_eq!(
            save(&mut h.settings, file.write()),
            Outcome::Failed("read-only".into())
        );
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 20]]);
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);

        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode;
        /// The directory, made writable again and removed even when an assertion fails.
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let writable = std::fs::Permissions::from_mode(0o755);
                let _ = std::fs::set_permissions(&self.0, writable);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let name = format!("netd-ro-{}", std::process::id());
        let guard = Dir(std::env::temp_dir().join(name));
        let dir = &guard.0;
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("net.conf");
        std::fs::write(&path, NET0_STATIC).unwrap();
        // A directory in the way of the rename: the error's text is the reason.
        let blocked = dir.join("blocked.conf");
        std::fs::create_dir_all(blocked.join("inside")).unwrap();
        let failed = save(&mut h.settings, |t| crate::conf::save(&blocked, t));
        assert!(
            matches!(&failed, Outcome::Failed(r) if !r.is_empty() && r != "read-only"),
            "{failed:?}"
        );
        assert!(!dir.join("blocked.conf.new").exists());
        assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        // The directory made read-only.
        std::fs::set_permissions(dir, mode(0o555)).unwrap();
        let refuses = std::fs::write(dir.join("probe"), "").is_err();
        if refuses {
            assert_eq!(
                save(&mut h.settings, |t| crate::conf::save(&path, t)),
                Outcome::Failed("read-only".into())
            );
            assert!(!dir.join("net.conf.new").exists());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), NET0_STATIC);
            assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 20]]);
            assert_eq!(file_state(&mut h, &mut c), net::FileState::Differs);
        }
        if !refuses {
            eprintln!("the host let a read-only directory be written (root?): part skipped");
        }
    }

    /// `Renew` of `net0` on a `netd` that started without a device: there is no `net0`, so it
    /// is `NOT_FOUND` whatever the settings say, and not an `OK` that no lease would follow.
    #[test]
    fn renew_without_a_device_is_not_found() {
        use crate::configure::renew;
        for text in ["", "net0 = down dhcp\n", NET0_STATIC] {
            let mut h = H::started_from(FileRead::Read(parse(text).unwrap()));
            assert_eq!(
                renew(&mut h.stack, "net0", true, h.now),
                Err(sumi_proto::NOT_FOUND),
                "{text}"
            );
            assert!(h.stack.take_log().is_empty(), "nothing was renewed");
            assert_eq!(
                renew(&mut h.stack, "lo", true, h.now),
                Err(from_error(Error::Invalid))
            );
        }
        // The card is there but its driver has not answered yet: it asks once it does.
        let mut h = H::new();
        assert_eq!(renew(&mut h.stack, "net0", false, h.now), Ok(()));
    }

    /// R5: `Renew` on a static interface is `INVALID` (no DHCP client runs), as on a `net0`
    /// taken down; `lo` is `INVALID` and a name that is no interface `NOT_FOUND`. Nothing
    /// changes.
    #[test]
    fn renew_on_static_is_invalid() {
        use crate::configure::renew;
        let mut h = H::with_net0();
        let invalid = from_error(Error::Invalid);
        assert_eq!(renew(&mut h.stack, "net0", false, h.now), Err(invalid));
        assert_eq!(h.stack.frame_addrs(), [[10, 0, 2, 15]]);
        assert_eq!(renew(&mut h.stack, "lo", false, h.now), Err(invalid));
        assert_eq!(
            renew(&mut h.stack, "net7", false, h.now),
            Err(sumi_proto::NOT_FOUND)
        );
        h.stack.reconfigure(
            crate::conf::IfaceConf::Dhcp {
                dns: vec![],
                fallback: None,
            },
            h.now,
        );
        h.stack.set_down(true, h.now);
        assert_eq!(renew(&mut h.stack, "net0", false, h.now), Err(invalid));
        assert!(h.stack.is_down());
    }

    /// An accepted connection has the options its listener has at the accept, though its
    /// smoltcp socket was made before they were set: one still listening then, and one whose
    /// connection already waited in the queue. Buffer sizes are fixed once listening, and a
    /// later change of the listener's leaves the connection as it is.
    #[test]
    fn accepted_connections_have_the_listeners_options() {
        let mut h = H::new();
        let set = |h: &mut H, s: Handle, option: Opt, value: u32| {
            let t = h.send(s, enc(|b| SetOption { option, value }.encode(b)), &[]);
            h.status(s, t)
        };
        // The connection's hop limit, whether Nagle's algorithm is on, and its keep-alive.
        let options = |h: &mut H, control: Handle| {
            let conn = h.conn(control);
            let (which, smol) = (conn.which, conn.smol.unwrap());
            let sock = h.stack.sockets(which).unwrap().get::<tcp::Socket>(smol);
            (sock.hop_limit(), sock.nagle_enabled(), sock.keep_alive())
        };
        let l = h.listener(LO, 8080, 4, false);
        // One connection is established, and waits, before the options are set.
        let (_c1, _rx1, _tx1, st) = h.connect(LO, 8080, 4096);
        assert_eq!(st, OK);
        assert_eq!(set(&mut h, l, Opt::Ttl, 7), OK);
        assert_eq!(set(&mut h, l, Opt::NoDelay, 1), OK);
        assert_eq!(set(&mut h, l, Opt::KeepAliveS, 60), OK);
        assert_eq!(set(&mut h, l, Opt::RecvBuffer, 1 << 14), invalid());
        let (_c2, _rx2, _tx2, st) = h.connect(LO, 8080, 4096);
        assert_eq!(st, OK);
        let want = (Some(7), false, Some(Duration::from_secs(60)));
        let mut accepted = Vec::new();
        for _ in 0..2 {
            let (a, _, _, t) = h.accept(l, 4096);
            assert_eq!(h.status(l, t), OK);
            assert_eq!(options(&mut h, a), want);
            accepted.push(a);
        }
        assert_eq!(set(&mut h, l, Opt::Ttl, 9), OK);
        assert_eq!(options(&mut h, accepted[0]), want);
        // One connection's own option is its own.
        assert_eq!(set(&mut h, accepted[0], Opt::Ttl, 3), OK);
        assert_eq!(options(&mut h, accepted[0]).0, Some(3));
        assert_eq!(options(&mut h, accepted[1]), want);
    }

    /// `SetOption`: each option's range is enforced (`INVALID` outside it), an option of
    /// another kind of socket is `UNSUPPORTED`, and buffer sizes only before the connection.
    #[test]
    fn set_option_ranges_are_enforced() {
        let mut h = H::new();
        let ask = |h: &mut H, s: Handle, option: Opt, value: u32| {
            let t = h.send(s, enc(|b| SetOption { option, value }.encode(b)), &[]);
            h.status(s, t)
        };
        let tcp = h.socket(Kind::TcpStream);
        let min = TCP_BUFFER_MIN as u32;
        let max = TCP_BUFFER_MAX as u32;
        for (option, bad, good) in [
            (Opt::NoDelay, 2, 1),
            (Opt::KeepAliveS, 7201, 7200),
            (Opt::Ttl, 0, 1),
            (Opt::Ttl, 256, 255),
            (Opt::RecvBuffer, min - 1, min),
            (Opt::RecvBuffer, max + 1, max),
            (Opt::SendBuffer, min - 1, min),
            (Opt::SendBuffer, max + 1, max),
        ] {
            assert_eq!(ask(&mut h, tcp, option, bad), invalid(), "{option:?} {bad}");
            assert_eq!(ask(&mut h, tcp, option, good), OK, "{option:?} {good}");
        }
        let udp = h.socket(Kind::Udp);
        let echo = h.socket(Kind::Echo);
        for option in [
            Opt::NoDelay,
            Opt::KeepAliveS,
            Opt::RecvBuffer,
            Opt::SendBuffer,
        ] {
            assert_eq!(ask(&mut h, udp, option, 1 << 12), UNSUPPORTED, "{option:?}");
            assert_eq!(
                ask(&mut h, echo, option, 1 << 12),
                UNSUPPORTED,
                "{option:?}"
            );
        }
        assert_eq!(ask(&mut h, udp, Opt::Ttl, 64), OK);
        assert_eq!(ask(&mut h, echo, Opt::Ttl, 0), invalid());
        // Once connected, a buffer size is refused (smoltcp's buffers are made).
        let _l = h.listener(LO, 8080, 4, false);
        let (c, _rx, _tx, st) = h.connect(LO, 8080, 4096);
        assert_eq!(st, OK);
        assert_eq!(ask(&mut h, c, Opt::RecvBuffer, min), invalid());
        assert_eq!(ask(&mut h, c, Opt::NoDelay, 1), OK);
    }
}
