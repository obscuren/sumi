//! The program (see the crate docs of `main.rs`): the server's handler, the query sockets over
//! `sumi-net`, the connection to `netd`, `/etc/hosts`, and the port loop. Every decision about
//! a query is the library's resolver (`dnsd::resolver`); this file carries out its
//! [`Action`]s.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::process::ExitCode;
use std::time::SystemTime;

use dnsd::Ipv4;
use dnsd::backoff::Backoff;
use dnsd::hosts::{HOSTS_MAX_BYTES, Hosts};
use dnsd::resolver::{Action, ClientRef, Dropped, Local, Resolver, TryId};
use dnsd::trouble::Trouble;
use dnsd::wire::{self, Rejected};
use sumi_net::{Net, NetError, StatusReply, UdpSocket};
use sumi_proto::dir::{self, OnOpen, Open};
use sumi_proto::dns::{self, ADDRS_MAX, Resolve, Resolved};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::{HEADER_LEN, NOT_FOUND, OK, Status, UNSUPPORTED, from_error, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, WAIT_FOREVER,
    bootstrap, channel_create, channel_read, channel_write, clock_get, deadline_after,
    debug_format, debug_write, handle_close, ns, port_create, port_wait, random_get, timer_create,
    timer_set, wait_async, wait_one,
};

/// The kernel `sumi-net` runs on.
type Kernel = sumi_net::Sys;

/// The timer: the resolver's next wake, the next reopen of `/svc/net`, a reopen given up.
const KEY_TIMER: u64 = 1;
/// The lifecycle channel (shutdown spec §6.5).
const KEY_LIFECYCLE: u64 = 2;
/// The connection to `netd` (`SIG_PEER_CLOSED` only: `netd` gone).
const KEY_NETD: u64 = 3;
/// The answer to a reopen of `/svc/net` (`Dnsd::reopen`).
const KEY_NETD_OPEN: u64 = 4;
/// The query sockets: this plus the try's id, below the server's keys (`serve::KEY_BASE`).
const KEY_SOCKET_BASE: u64 = 1 << 32;

const HOSTS_PATH: &str = "/etc/hosts";
const MS: u64 = 1_000_000;
/// How long the first open of `/svc/net` waits (`netd` published it before `dnsd` started).
const OPEN_FIRST_NS: u64 = 2_000 * MS;
/// How long a reopen may wait for its answer (on the port: nothing waits).
const OPEN_NS: u64 = 1_000 * MS;
/// How long a status call to `netd` may take.
const STATUS_NS: u64 = 500 * MS;
/// How long each request on a query socket (open, bind, connect, send) may take.
const SOCKET_NS: u64 = 500 * MS;
/// The most packets handled in one turn beyond the first.
const DRAIN: usize = 64;
/// The most datagrams taken from one query socket per wake while its control channel still
/// has a message waiting: past it the socket is watched again (still readable, it wakes the
/// loop at once), so one socket cannot hold the loop. It caps only what the channel brings:
/// datagrams already in the socket's inbox (read off the channel while a request on it
/// waited, which leaves no signal behind) are all taken while the channel has nothing more.
const SOCKET_BATCH: usize = 32;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The DNS servers `netd` reports: every interface's, interfaces in order (the resolver keeps
/// the first three).
fn servers(status: &StatusReply) -> Vec<Ipv4> {
    status
        .interfaces
        .iter()
        .flat_map(|i| i.dns.iter().copied())
        .collect()
}

/// The reply to the `Resolve` a query answers: `Resolved` on `OK`, else the bare status.
fn answer(client: ClientRef, result: Result<Resolved, Status>) -> Reply {
    let header = Header {
        txid: client.txid,
        ordinal: dns::RESOLVE,
        status: OK,
        flags: 0,
    };
    let resolved = match result {
        Ok(resolved) => resolved,
        Err(status) => return Reply::status(&header, status),
    };
    let mut bytes = vec![0u8; HEADER_LEN + 5 + 4 * ADDRS_MAX];
    match resolved.encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, client.txid);
            Reply {
                bytes,
                handles: Vec::new(),
            }
        }
        Err(status) => Reply::status(&header, status),
    }
}

/// What a dropped reply's trouble line says.
fn dropped(why: Dropped) -> &'static str {
    match why {
        Dropped::Late => "a reply for a query that has ended",
        Dropped::WrongPeer => "a reply from another address or port",
        Dropped::Reply(Rejected::WrongId) => "a reply with another id",
        Dropped::Reply(Rejected::NotReply) => "a message that is no reply",
        Dropped::Reply(Rejected::WrongQuestion) => "a reply to another question",
        Dropped::Reply(Rejected::Malformed) => "a malformed reply",
    }
}

/// What `/etc/hosts` looked like when it was last read.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Stamp {
    Missing,
    File {
        len: u64,
        modified: Option<SystemTime>,
    },
}

/// `/etc/hosts`, read again when its size or modification time changes.
#[derive(Default)]
struct HostsFile {
    /// `None` until it is first read.
    stamp: Option<Stamp>,
    hosts: Hosts,
}

impl HostsFile {
    /// Reads the file again if it changed since the last lookup. A trouble line if it could
    /// not be looked at or read: the last copy stands, and the next lookup tries again.
    fn refresh(&mut self) -> Option<String> {
        let stamp = match std::fs::metadata(HOSTS_PATH) {
            Ok(m) => Stamp::File {
                len: m.len(),
                modified: m.modified().ok(),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Stamp::Missing,
            Err(e) => return Some(format!("dnsd: {HOSTS_PATH}: {e}; the last copy stands")),
        };
        if self.stamp.as_ref() == Some(&stamp) {
            return None;
        }
        if stamp == Stamp::Missing {
            self.hosts = Hosts::default();
        } else {
            let mut bytes = Vec::new();
            // One byte past the limit, so that a line it cuts shows (`Hosts::parse_bytes`).
            let read = std::fs::File::open(HOSTS_PATH)
                .and_then(|f| f.take(HOSTS_MAX_BYTES as u64 + 1).read_to_end(&mut bytes));
            match read {
                Ok(_) => self.hosts = Hosts::parse_bytes(&bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.hosts = Hosts::default();
                }
                Err(e) => {
                    return Some(format!("dnsd: {HOSTS_PATH}: {e}; the last copy stands"));
                }
            }
        }
        self.stamp = Some(stamp);
        None
    }
}

/// The connection to `netd`.
struct Link {
    /// `None` while `netd` is gone.
    net: Option<Net<Kernel>>,
    /// `net`'s connection, watched for `SIG_PEER_CLOSED` (meaningful while `net` is `Some`).
    conn: Handle,
    /// When `/svc/net` is opened again.
    reopen_at: Option<u64>,
    /// The wait before the next reopen ([`Dnsd::schedule_reopen`]): 1 s first, after `netd`
    /// went or a reopen succeeded, doubled after each reopen that fails, up to 32 s.
    backoff: Backoff,
    /// A reopen sent and waiting for its answer on the port: the client end and when it is
    /// given up.
    opening: Option<(Handle, u64)>,
}

struct Dnsd {
    resolver: Resolver,
    hosts: HostsFile,
    /// The resolver's actions not carried out yet.
    queue: VecDeque<Action>,
    sockets: BTreeMap<TryId, UdpSocket<Kernel>>,
    link: Link,
    trouble: Trouble,
    log: Handle,
    port: Handle,
    view: Handle,
    timer: Handle,
    /// The deadline the timer is set to, and whether a packet for it is watched.
    armed: Option<u64>,
    watched: bool,
}

impl Handler for Dnsd {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        // Anyone whose view keeps `/svc/dns` may ask; nothing opens below it, or on a
        // connection.
        match (open.from, open.path, open.flags & dir::NODE != 0) {
            (None, "", false) => Ok(kind::SERVICE),
            (None, _, _) => Err(NOT_FOUND),
            (Some(_), _, _) => Err(UNSUPPORTED),
        }
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        // No request carries a handle.
        close(handles);
        let header = Header::decode(msg).ok()?;
        // Only a request is answered (a reply handed back would loop).
        if header.txid == 0 || header.status != OK {
            return None;
        }
        if header.ordinal != dns::RESOLVE {
            return Some(Reply::status(&header, UNSUPPORTED));
        }
        let ask = match Resolve::decode(msg) {
            Ok(ask) => ask,
            Err(status) => return Some(Reply::status(&header, status)),
        };
        if let Some(line) = self.hosts.refresh() {
            self.say_trouble(line);
        }
        let client = ClientRef {
            conn,
            txid: header.txid,
        };
        let acts = match self
            .resolver
            .local(client, &ask.name, &self.hosts.hosts, clock_get())
        {
            // The name rules, `localhost`, a dotted quad, `/etc/hosts` or the cache: answered
            // without waiting on `netd`.
            Local::Answered(acts) => acts,
            Local::Miss(miss) => {
                // A list unknown, empty for 1 s (as `netd` starts, before its lease) or older
                // than 5 s is asked again first, so this request is answered from a fresh one
                // (at most once per that time; the request then asks nothing more).
                if self.resolver.take_servers_needed(clock_get()) {
                    self.ask_servers();
                }
                // Counted by the stamp's app (never by uid).
                self.resolver
                    .query(info.stamp.app, miss, ask.timeout_ms, clock_get())
            }
        };
        self.queue.extend(acts);
        None
    }

    fn closed(&mut self, conn: u64) {
        let acts = self.resolver.client_gone(conn, clock_get());
        self.queue.extend(acts);
    }
}

impl Dnsd {
    fn say(&self, line: &str) {
        let _ = debug_write(self.log, line);
    }

    /// Logs a trouble line within the limit (`dnsd::trouble`).
    fn say_trouble(&mut self, line: String) {
        for line in self.trouble.line(line, clock_get()) {
            self.say(&line);
        }
    }

    /// Opens a try's socket: bound to port 0 (a random ephemeral port in `netd`), connected
    /// to `server:53` so that `netd` admits only that peer, and the query sent; then polled,
    /// since a request may have read a datagram into the socket's inbox. A socket that cannot
    /// be opened is a trouble line; its try runs out and the resolver moves on. A socket
    /// refused because `netd`'s connection is gone (`Reset`) is `netd` gone.
    fn open_socket(&mut self, try_id: TryId, server: Ipv4, bytes: &[u8]) {
        let Some(net) = &self.link.net else {
            return;
        };
        let deadline = deadline_after(SOCKET_NS);
        let opened =
            UdpSocket::bind(net, [0, 0, 0, 0], 0, &mut None, deadline).and_then(|mut s| {
                s.connect(server, wire::PORT, deadline)?;
                s.send_to(server, wire::PORT, bytes, deadline)?;
                Ok(s)
            });
        match opened {
            Ok(s) => {
                self.sockets.insert(try_id, s);
                self.drain_socket(try_id);
            }
            Err(NetError::Reset) => self.netd_gone(),
            Err(e) => {
                let [a, b, c, d] = server;
                self.say_trouble(format!("dnsd: query socket to {a}.{b}.{c}.{d}: {e:?}"));
            }
        }
    }

    /// Hands the resolver the datagrams waiting on a try's socket, then watches it again:
    /// every datagram already in its inbox, and up to [`SOCKET_BATCH`] in all while its
    /// control channel still has a message waiting (that message wakes the loop again). A
    /// socket in error (an `Error` event, or `netd` gone) is not watched again: its try runs
    /// out, or `netd`'s connection tells that it is gone.
    fn drain_socket(&mut self, try_id: TryId) {
        let mut taken = 0;
        loop {
            let Some(s) = self.sockets.get_mut(&try_id) else {
                return;
            };
            // `recv_from` takes the inbox first and reads the channel only once it is empty,
            // so past the batch, while the channel has nothing waiting, what it gives is the
            // inbox's, which no signal would bring back.
            if taken >= SOCKET_BATCH && channel_waiting(s.handle()) {
                break;
            }
            match s.recv_from(0) {
                Ok(d) => {
                    taken += 1;
                    let acts = self
                        .resolver
                        .reply(try_id, (d.addr, d.port), &d.bytes, clock_get());
                    self.queue.extend(acts);
                }
                Err(NetError::Deadline) => break,
                Err(e) => {
                    self.say_trouble(format!("dnsd: query socket: {e:?}"));
                    return;
                }
            }
        }
        let Some(s) = self.sockets.get(&try_id) else {
            return;
        };
        let key = KEY_SOCKET_BASE + try_id.0;
        if let Err(e) = wait_async(s.handle(), SIG_READABLE | SIG_PEER_CLOSED, self.port, key) {
            self.say_trouble(format!("dnsd: watching a query socket: {e:?}"));
        }
    }

    /// Asks `netd` for its status and hands the resolver the DNS servers.
    fn ask_servers(&mut self) {
        let Some(net) = &self.link.net else {
            return;
        };
        match net.status(deadline_after(STATUS_NS)) {
            Ok(status) => self.resolver.servers(servers(&status), clock_get()),
            Err(NetError::Reset) => self.netd_gone(),
            Err(e) => self.say_trouble(format!("dnsd: netd's status: {e:?}")),
        }
    }

    /// `netd` is gone: its sockets go with it, every pending query is answered
    /// `UNAVAILABLE`, and `/svc/net` is opened again after 1 s (the waits start again).
    fn netd_gone(&mut self) {
        if !self.drop_netd() {
            return;
        }
        self.say("dnsd: netd gone; opening /svc/net again");
        self.link.backoff.reset();
        self.schedule_reopen();
    }

    /// Lets go of `netd`'s connection, its sockets, and (through the resolver) the server list
    /// and every pending query, answered `UNAVAILABLE`. Whether there was a connection.
    fn drop_netd(&mut self) -> bool {
        // Dropping the `Net` closes the connection.
        if self.link.net.take().is_none() {
            return false;
        }
        self.sockets.clear();
        let acts = self.resolver.netd_gone(clock_get());
        self.queue.extend(acts);
        true
    }

    /// The connection to `netd` came: asks its status first, then watches it. A `netd` gone
    /// again at once is a reopen that failed, opened again after the next wait
    /// ([`Dnsd::schedule_reopen`]). A connection that cannot be watched (its loss would go
    /// unseen) is let go as `netd` gone lets it go (pending queries answered `UNAVAILABLE`),
    /// with a trouble line naming the error, and is a reopen that failed too: the wait is not
    /// started again, so a watch that keeps failing backs off to 32 s.
    fn connected(&mut self, conn: Handle) {
        let net = Net::from_connection(Kernel::default(), conn);
        match net.status(deadline_after(STATUS_NS)) {
            Ok(status) => self.resolver.servers(servers(&status), clock_get()),
            Err(NetError::Reset) => {
                drop(net);
                self.schedule_reopen();
                return;
            }
            // The servers are asked again before the next request (the list is unknown).
            Err(e) => self.say_trouble(format!("dnsd: netd's status: {e:?}")),
        }
        self.link.net = Some(net);
        self.link.conn = conn;
        if let Err(e) = wait_async(conn, SIG_PEER_CLOSED, self.port, KEY_NETD) {
            self.say_trouble(format!("dnsd: watching /svc/net: {e:?}; opening it again"));
            self.drop_netd();
            self.schedule_reopen();
            return;
        }
        self.link.backoff.reset();
        self.link.reopen_at = None;
    }

    /// A packet on [`KEY_NETD`]: `netd` is gone if the current connection's peer is (a
    /// packet left from an earlier connection is ignored).
    fn netd_packet(&mut self) {
        if self.link.net.is_none() {
            return;
        }
        let gone = match wait_one(self.link.conn, SIG_PEER_CLOSED, 0) {
            Ok(observed) => observed & SIG_PEER_CLOSED != 0,
            Err(Error::TimedOut) => false,
            Err(_) => true,
        };
        if gone {
            self.netd_gone();
        }
    }

    /// Opens `/svc/net` again after the next wait: 1 s, 2 s, 4 s, ... up to 32 s while
    /// reopens fail (`dnsd::backoff`).
    fn schedule_reopen(&mut self) {
        let wait = self.link.backoff.next_wait();
        self.link.reopen_at = Some(clock_get().saturating_add(wait));
    }

    /// Opens `/svc/net` again if its time has come, without waiting: the `Open` is sent and its
    /// answer comes on the port ([`KEY_NETD_OPEN`], [`Dnsd::opened`]), as `netd` reopens its
    /// device. An answer later than [`OPEN_NS`] is given up and the open tried again later.
    fn reopen(&mut self) {
        let now = clock_get();
        if let Some((client, give_up)) = self.link.opening {
            if give_up <= now {
                close(&[client]);
                self.link.opening = None;
                self.schedule_reopen();
            }
            return;
        }
        if !self.link.reopen_at.is_some_and(|at| at <= now) {
            return;
        }
        self.link.reopen_at = None;
        match self.send_open() {
            Ok(client) => self.link.opening = Some((client, now.saturating_add(OPEN_NS))),
            Err(_) => self.schedule_reopen(),
        }
    }

    /// Sends an `Open` of `/svc/net` through the view and watches its answer.
    fn send_open(&self) -> Result<Handle, Error> {
        let open = Open {
            flags: 0,
            mode: 0,
            path: sumi_net::PATH,
            on_behalf_of: None,
        };
        let mut buf = vec![0u8; open.encoded_len()];
        let len = open.encode(&mut buf).map_err(|_| Error::Invalid)?;
        let (client, server) = channel_create()?;
        if let Err(e) = channel_write(self.view, &buf[..len], &[server]) {
            close(&[client, server]);
            return Err(e);
        }
        if let Err(e) = wait_async(
            client,
            SIG_READABLE | SIG_PEER_CLOSED,
            self.port,
            KEY_NETD_OPEN,
        ) {
            close(&[client]);
            return Err(e);
        }
        Ok(client)
    }

    /// The answer to a reopen: an `OK` is the connection to `netd`; anything else tries again
    /// later.
    fn opened(&mut self) {
        let Some((client, _)) = self.link.opening else {
            return;
        };
        let mut buf = [0u8; 64];
        let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        let status = match channel_read(client, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(handles.len())]);
                let len = (info.bytes as usize).min(buf.len());
                OnOpen::decode(&buf[..len]).map_or_else(|s| s, |o| o.status)
            }
            Err(Error::ShouldWait) => {
                if wait_async(
                    client,
                    SIG_READABLE | SIG_PEER_CLOSED,
                    self.port,
                    KEY_NETD_OPEN,
                )
                .is_ok()
                {
                    return;
                }
                from_error(Error::ShouldWait)
            }
            Err(e) => from_error(e),
        };
        self.link.opening = None;
        if status == OK {
            self.connected(client);
            if self.link.net.is_some() {
                self.say("dnsd: /svc/net open again");
            }
        } else {
            close(&[client]);
            self.schedule_reopen();
        }
    }

    /// Carries out the resolver's actions, answering clients through `server`.
    fn run(&mut self, server: &mut Server) {
        while let Some(action) = self.queue.pop_front() {
            match action {
                Action::Answer { client, result } => {
                    server.send_reply(client.conn, answer(client, result), self);
                }
                Action::Open {
                    try_id,
                    server,
                    bytes,
                } => self.open_socket(try_id, server, &bytes),
                // Dropping the socket closes its control channel; `netd` closes the socket.
                Action::Close { try_id } => {
                    self.sockets.remove(&try_id);
                }
                Action::AskServers => self.ask_servers(),
                Action::Dropped { why } => {
                    self.say_trouble(format!("dnsd: dropped {}", dropped(why)));
                }
            }
        }
    }

    /// Sets the timer to the next deadline: the resolver's next wake, the next reopen, a
    /// reopen given up, or the end of a trouble window that left lines out.
    fn arm(&mut self) {
        let at = [
            self.resolver.next_wake(),
            self.link.reopen_at,
            self.link.opening.map(|(_, give_up)| give_up),
            self.trouble.due(),
        ]
        .into_iter()
        .flatten()
        .min();
        let Some(at) = at else {
            return;
        };
        if self.armed == Some(at) && self.watched {
            return;
        }
        let armed = timer_set(self.timer, at).and_then(|()| {
            if !self.watched {
                wait_async(self.timer, SIG_SIGNALED, self.port, KEY_TIMER)?;
                self.watched = true;
            }
            Ok(())
        });
        match armed {
            Ok(()) => self.armed = Some(at),
            Err(e) => self.say_trouble(format!("dnsd: timer: {e:?}")),
        }
    }

    fn packet(&mut self, server: &mut Server, packet: &Packet) {
        match packet.key {
            KEY_TIMER => {
                self.watched = false;
                self.armed = None;
            }
            KEY_LIFECYCLE => {}
            KEY_NETD => self.netd_packet(),
            KEY_NETD_OPEN => self.opened(),
            key if server.owns(key) => server.dispatch(packet, self),
            key if key >= KEY_SOCKET_BASE => self.drain_socket(TryId(key - KEY_SOCKET_BASE)),
            _ => {}
        }
    }
}

/// Whether a message waits on the channel `h`, without waiting.
fn channel_waiting(h: Handle) -> bool {
    matches!(wait_one(h, SIG_READABLE, 0), Ok(observed) if observed & SIG_READABLE != 0)
}

/// Whether `packet` is the lifecycle channel's and carries a `STOP` (else it is watched again).
fn stop_asked(own: Option<Handle>, port: Handle, packet: &Packet) -> bool {
    match own {
        Some(own) if packet.key == KEY_LIFECYCLE => {
            sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some()
        }
        _ => false,
    }
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let (Some(outgoing), Some(view)) = (boot.take("outgoing"), boot.take("ns")) else {
        let _ = debug_write(log, "dnsd: a bootstrap handle is missing");
        return ExitCode::from(1);
    };
    let mut seed = [0u8; 8];
    // Without the kernel's randomness the query ids' seed is the clock: still the resolver's
    // own, only easier to guess; each try's source port is `netd`'s draw either way.
    if random_get(&mut seed).is_err() {
        seed = clock_get().to_le_bytes();
    }
    let (Ok(port), Ok(timer)) = (port_create(), timer_create()) else {
        let _ = debug_write(log, "dnsd: no port or timer");
        return ExitCode::from(3);
    };
    let own = sumi_rt::lifecycle::take();
    if let Some(own) = own
        && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("dnsd: cannot watch lifecycle: {e:?}"));
    }
    let mut d = Dnsd {
        resolver: Resolver::new(u64::from_le_bytes(seed)),
        hosts: HostsFile::default(),
        queue: VecDeque::new(),
        sockets: BTreeMap::new(),
        link: Link {
            net: None,
            conn: Handle(0),
            reopen_at: None,
            backoff: Backoff::new(),
            opening: None,
        },
        trouble: Trouble::new(clock_get()),
        log,
        port,
        view,
        timer,
        armed: None,
        watched: false,
    };
    // `netd`'s servers before anyone is served, so the first queries are not refused for
    // want of a list.
    match ns::open_wait(view, sumi_net::PATH, 0, deadline_after(OPEN_FIRST_NS)) {
        Ok((conn, _)) => d.connected(conn),
        Err(status) => {
            let _ = debug_format(
                log,
                format_args!(
                    "dnsd: {}: {}; opening it again",
                    sumi_net::PATH,
                    StatusName(status)
                ),
            );
            d.schedule_reopen();
        }
    }
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "dnsd: cannot serve /svc/dns");
        return ExitCode::from(3);
    };
    server.set_log(log);
    let _ = debug_write(log, "dnsd: serving /svc/dns");
    loop {
        let acts = d.resolver.tick(clock_get());
        d.queue.extend(acts);
        d.run(&mut server);
        for line in d.trouble.flush(clock_get()) {
            d.say(&line);
        }
        d.reopen();
        d.arm();
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("dnsd: port failed: {e:?}"));
                return ExitCode::from(4);
            }
        };
        if stop_asked(own, port, &packet) {
            return ExitCode::SUCCESS;
        }
        d.packet(&mut server, &packet);
        for _ in 0..DRAIN {
            match port_wait(port, 0) {
                Ok(p) if stop_asked(own, port, &p) => return ExitCode::SUCCESS,
                Ok(p) => d.packet(&mut server, &p),
                Err(_) => break,
            }
            // Answers go out as they come, and the queue stays short.
            d.run(&mut server);
        }
    }
}
