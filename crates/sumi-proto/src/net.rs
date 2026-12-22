//! The socket protocol (phase 11 networking spec §5.2–§5.4), served by `netd` on `/svc/net`
//! (the node [`NODE`]) and, for administration, on `admin:/admin/net` ([`ADMIN_NODE`]).
//!
//! A socket is a handle, not a number (spec §5.3). The client creates a channel and sends
//! [`Socket`] on a plain connection with the channel's server end: `netd` serves that end as
//! the socket's **control channel**, for the opener's app, and closing it closes the socket.
//! Requests on the control channel set the socket up ([`Connect`], [`Bind`], [`Listen`],
//! [`Accept`], [`SetOption`], ...). A TCP socket's bytes never travel on it: they travel in
//! **two one-way streams the client creates and pays for** (the kernel charges a stream to the
//! job that created it), one that `netd` writes what arrived into and one that `netd` reads
//! what to send from; [`Connect`] and [`Accept`] hand `netd` their far ends. UDP datagrams and
//! ICMP echoes travel as messages on the control channel ([`SendTo`], [`Received`], [`Echo`],
//! [`EchoReply`]).
//!
//! Events on a control channel carry `txid` 0: [`Received`], [`EchoReply`], [`Error`] and
//! [`Connected`]. `netd` queues an [`Error`] before it closes a socket's stream ends, so a
//! client that reads end of input finds it there (spec §5.3).
//!
//! On `/admin/net` there are [`Grant`], [`Configure`], [`Save`], [`Renew`] and [`Sockets`]. A
//! **grant** (spec §5.4) is a channel `netd` serves, made by [`Grant`] for one app. A **listen
//! grant** is shown, not spoken on: its holder passes its client end in [`Bind`] on a socket of
//! that app, `netd` recognises it (the kernel's `handle_info`: the end's peer is a grant end
//! `netd` serves), lets the socket bind the grant's protocol and port outside loopback, and
//! hands the end back in the reply, so the holder keeps it for the next socket. On a listen
//! grant itself only [`GetStatus`] is taken. A **configure grant** takes [`Configure`] and
//! [`Renew`] for its interface, and [`Save`], which writes every interface's settings. A
//! refused `Configure` or `Save` may say why ([`Failed`]); a refused `Renew` is a bare status.
//! Who may send what is `netd`'s to decide by the connection a request arrives on and the grant
//! a `Bind` shows, never by the stamp's uid; the codec checks only the form.
//!
//! Addresses are IPv4 ([`Ipv4`], network order); ports are host numbers, little-endian on the
//! wire like every other field. An `Option` is a bool byte and, when present, the value. Byte
//! payloads are a four-byte length and the bytes.

use alloc::string::String;
use alloc::vec::Vec;

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, HEADER_LEN, Status};

/// An IPv4 address, in network order (`[10, 0, 2, 15]` is 10.0.2.15).
pub type Ipv4 = [u8; 4];

/// Whether an interface at `addr`/`prefix` can use `gateway`: another machine on its own
/// network. `netd` asks for the address of no machine outside the network, so a gateway there
/// is never found; nor is one at the interface's own address, or at the network's own address
/// or broadcast address (which a /31 has none of). An interface with a /32 has no network, so
/// no gateway. `netd` refuses any other gateway in a [`Configure`] with `INVALID`, and in
/// `/etc/net.conf`; here so that a client can say so before it asks for a grant.
#[must_use]
pub fn gateway_on_network(addr: Ipv4, prefix: u8, gateway: Ipv4) -> bool {
    let hosts = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
    let (a, g) = (u32::from_be_bytes(addr), u32::from_be_bytes(gateway));
    let no_host = prefix < 31 && (g & hosts == 0 || g & hosts == hosts);
    a & !hosts == g & !hosts && a != g && !no_host
}

/// The node `netd` publishes for everyone (`/svc/net`).
pub const NODE: &str = "net";
/// The node `netd` publishes for administration (`admin:/admin/net`, kept only by `privd`'s
/// view).
pub const ADMIN_NODE: &str = "admin";

/// Whether `name` is that of a start handle a service's listen grant comes under
/// (`sumi_supervise::net_listen`): `net_listen`, or `net_listen:` and a number. `std::net`
/// shows `netd` the handles of these names, and never another.
#[must_use]
pub fn is_listen_grant_name(name: &[u8]) -> bool {
    match name.strip_prefix(b"net_listen") {
        Some([]) => true,
        Some([b':', number @ ..]) => !number.is_empty() && number.iter().all(u8::is_ascii_digit),
        _ => false,
    }
}

/// [`Socket`] (answered by a bare status header).
pub const SOCKET: u32 = 0x1700;
/// [`GetStatus`] and its reply [`StatusReply`].
pub const STATUS: u32 = 0x1701;
/// [`Grants`] and its reply [`GrantList`]: asked on a plain connection, like [`STATUS`].
pub const GRANTS: u32 = 0x1702;
/// [`Connect`] (answered by a bare status header).
pub const CONNECT: u32 = 0x1710;
/// [`Bind`] (answered by a bare status header).
pub const BIND: u32 = 0x1711;
/// [`Listen`] (answered by a bare status header).
pub const LISTEN: u32 = 0x1712;
/// [`Accept`] and its reply [`Accepted`].
pub const ACCEPT: u32 = 0x1713;
/// [`SendTo`] (answered by a bare status header).
pub const SEND_TO: u32 = 0x1714;
/// [`Echo`] (answered by a bare status header).
pub const ECHO: u32 = 0x1715;
/// [`LocalAddr`] and its reply [`LocalAddrReply`].
pub const LOCAL_ADDR: u32 = 0x1716;
/// [`PeerAddr`] and its reply [`PeerAddrReply`].
pub const PEER_ADDR: u32 = 0x1717;
/// [`SetOption`] (answered by a bare status header).
pub const SET_OPTION: u32 = 0x1718;
/// [`Shutdown`] (answered by a bare status header).
pub const SHUTDOWN: u32 = 0x1719;
/// [`Received`] (an event).
pub const RECEIVED: u32 = 0x1740;
/// [`EchoReply`] (an event).
pub const ECHO_REPLY: u32 = 0x1741;
/// [`Error`] (an event).
pub const ERROR: u32 = 0x1742;
/// [`Connected`] (an event).
pub const CONNECTED: u32 = 0x1743;
/// [`Grant`] (answered by a status header, with one handle on `OK`).
pub const GRANT: u32 = 0x1780;
/// [`Configure`] (answered by a bare status header).
pub const CONFIGURE: u32 = 0x1781;
/// [`Sockets`] and its reply [`SocketList`].
pub const SOCKETS: u32 = 0x1782;
/// [`Save`] (answered by a bare status header; a refusal may carry [`Failed`]).
pub const SAVE: u32 = 0x1783;
/// [`Renew`] (answered by a bare status header).
pub const RENEW: u32 = 0x1784;

/// The most interfaces in a [`StatusReply`]: `lo` and one per frame device.
pub const MAX_IFACES: usize = 4;
/// The longest interface name, in bytes (`net0`; at least one byte).
pub const IFACE_NAME_MAX: usize = 15;
/// The most DNS servers of an interface.
pub const MAX_DNS: usize = 3;
/// The longest network prefix, in bits.
pub const MAX_PREFIX: u8 = 32;
/// The largest [`Listen`] backlog (the smallest is 1).
pub const MAX_BACKLOG: u16 = 32;
/// The largest UDP payload over IPv4 (65 535 less the IP and UDP headers). A [`SendTo`] or
/// [`Received`] that large is 65 533 bytes with its header, address, port and length, within
/// one channel message (`MSG_MAX_BYTES`, 65 536).
pub const MAX_DATAGRAM: usize = 65_507;
/// The largest echo payload: one 1500-byte packet less the IP and ICMP headers.
pub const MAX_ECHO_PAYLOAD: usize = 1472;
/// The most rows in a [`SocketList`]: `netd`'s limit on open sockets in all.
pub const MAX_SOCKETS: usize = 512;
/// The most rows in a [`GrantList`].
pub const MAX_GRANTS: usize = 512;
/// The longest [`Failed`] reason, in bytes.
pub const FAILED_REASON_MAX: usize = 96;

/// [`Shutdown`]: stop reading.
pub const SHUT_READ: u8 = 1;
/// [`Shutdown`]: stop writing (TCP sends FIN once the send stream is drained).
pub const SHUT_WRITE: u8 = 2;
/// [`Shutdown`]: both.
pub const SHUT_BOTH: u8 = 3;

// The largest datagram message fits in one channel message.
const _: () = assert!(HEADER_LEN + 4 + 2 + 4 + MAX_DATAGRAM <= sumi_abi::MSG_MAX_BYTES);

/// What a socket is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// A TCP connection.
    TcpStream = 1,
    /// A TCP listener.
    TcpListener = 2,
    /// A UDP socket.
    Udp = 3,
    /// ICMP echo (`ping`).
    Echo = 4,
}

impl Kind {
    fn from_u8(v: u8) -> Result<Kind, Status> {
        match v {
            1 => Ok(Kind::TcpStream),
            2 => Ok(Kind::TcpListener),
            3 => Ok(Kind::Udp),
            4 => Ok(Kind::Echo),
            _ => Err(BAD_MESSAGE),
        }
    }
}

/// A [`SetOption`]'s option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Opt {
    /// TCP: 1 turns Nagle's algorithm off, 0 on.
    NoDelay = 1,
    /// TCP: seconds between keep-alives, 0 for none.
    KeepAliveS = 2,
    /// The IP time to live.
    Ttl = 3,
    /// The receive buffer, in bytes, within the app's limit.
    RecvBuffer = 4,
    /// The send buffer, in bytes, within the app's limit.
    SendBuffer = 5,
}

impl Opt {
    fn from_u8(v: u8) -> Result<Opt, Status> {
        match v {
            1 => Ok(Opt::NoDelay),
            2 => Ok(Opt::KeepAliveS),
            3 => Ok(Opt::Ttl),
            4 => Ok(Opt::RecvBuffer),
            5 => Ok(Opt::SendBuffer),
            _ => Err(BAD_MESSAGE),
        }
    }
}

/// Why a socket ended, in an [`Error`] event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ErrKind {
    /// The peer reset the connection (or `netd` lost it).
    Reset = 1,
    /// The peer refused the connection.
    Refused = 2,
    /// The connection timed out.
    TimedOut = 3,
    /// No route to the address.
    Unreachable = 4,
}

impl ErrKind {
    fn from_u8(v: u8) -> Result<ErrKind, Status> {
        match v {
            1 => Ok(ErrKind::Reset),
            2 => Ok(ErrKind::Refused),
            3 => Ok(ErrKind::TimedOut),
            4 => Ok(ErrKind::Unreachable),
            _ => Err(BAD_MESSAGE),
        }
    }
}

/// A listen grant's protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Proto {
    /// TCP.
    Tcp = 1,
    /// UDP.
    Udp = 2,
}

impl Proto {
    fn from_u8(v: u8) -> Result<Proto, Status> {
        match v {
            1 => Ok(Proto::Tcp),
            2 => Ok(Proto::Udp),
            _ => Err(BAD_MESSAGE),
        }
    }
}

fn write_addr(w: &mut Writer<'_>, addr: &Ipv4) -> Result<(), Status> {
    w.bytes(addr)
}

fn read_addr(r: &mut Reader<'_>) -> Result<Ipv4, Status> {
    let mut addr = [0; 4];
    addr.copy_from_slice(r.take(4)?);
    Ok(addr)
}

fn write_endpoint(w: &mut Writer<'_>, (addr, port): &(Ipv4, u16)) -> Result<(), Status> {
    write_addr(w, addr)?;
    w.u16(*port)
}

fn read_endpoint(r: &mut Reader<'_>) -> Result<(Ipv4, u16), Status> {
    Ok((read_addr(r)?, r.u16()?))
}

/// An interface name: 1 to [`IFACE_NAME_MAX`] bytes.
fn write_iface_name(w: &mut Writer<'_>, name: &str) -> Result<(), Status> {
    if name.is_empty() {
        return Err(BAD_MESSAGE);
    }
    w.str8(name, IFACE_NAME_MAX)
}

fn read_iface_name(r: &mut Reader<'_>) -> Result<String, Status> {
    let name = r.str8(IFACE_NAME_MAX)?;
    if name.is_empty() {
        return Err(BAD_MESSAGE);
    }
    Ok(String::from(name))
}

fn check_prefix(prefix: u8) -> Result<(), Status> {
    if prefix > MAX_PREFIX {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}

/// At most [`MAX_DNS`] addresses, after a one-byte count.
fn write_dns(w: &mut Writer<'_>, dns: &[Ipv4]) -> Result<(), Status> {
    if dns.len() > MAX_DNS {
        return Err(BAD_MESSAGE);
    }
    // At most 3: fits.
    w.u8(dns.len() as u8)?;
    dns.iter().try_for_each(|a| write_addr(w, a))
}

fn read_dns(r: &mut Reader<'_>) -> Result<Vec<Ipv4>, Status> {
    let n = usize::from(r.u8()?);
    if n > MAX_DNS {
        return Err(BAD_MESSAGE);
    }
    (0..n).map(|_| read_addr(r)).collect()
}

fn write_opt_addr(w: &mut Writer<'_>, addr: &Option<Ipv4>) -> Result<(), Status> {
    w.bool(addr.is_some())?;
    addr.as_ref().map_or(Ok(()), |a| write_addr(w, a))
}

fn read_opt_addr(r: &mut Reader<'_>) -> Result<Option<Ipv4>, Status> {
    Ok(if r.bool()? { Some(read_addr(r)?) } else { None })
}

/// Opens a socket of `kind`. Carries one handle: the server end of the channel that becomes
/// the socket's control channel, served for the sender's app. Taken on a plain connection only
/// (on a grant it is `ACCESS_DENIED`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Socket {
    pub kind: Kind,
}

impl Socket {
    /// The handles it carries: the control channel's server end.
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for Socket {
    const ORDINAL: u32 = SOCKET;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(self.kind as u8)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Socket {
            kind: Kind::from_u8(r.u8()?)?,
        })
    }
}

codec!(Socket);

empty_message!(
    /// Asks for every interface's settings and counters. Answered by [`StatusReply`]. (Named
    /// `GetStatus`, not `Status`, beside the crate's [`Status`](crate::Status) type.)
    GetStatus = STATUS
);

/// One interface, as [`StatusReply`] shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    /// `lo` or `net0`: 1 to [`IFACE_NAME_MAX`] bytes.
    pub name: String,
    /// The interface's Ethernet address: for `lo` a made-up, locally administered one
    /// (`02:00:00:00:00:01`, `netd`'s `LO_MAC`), since `lo` carries Ethernet frames too.
    pub mac: [u8; 6],
    /// Configured up (and, for a frame device, its link up).
    pub up: bool,
    /// The address and its prefix length (at most [`MAX_PREFIX`]), if it has one.
    pub addr: Option<(Ipv4, u8)>,
    pub gateway: Option<Ipv4>,
    /// At most [`MAX_DNS`].
    pub dns: Vec<Ipv4>,
    /// The address came from DHCP.
    pub dhcp: bool,
    /// Seconds left on the DHCP lease (0 without one).
    pub lease_s: u32,
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub rx_dropped: u64,
    /// How many times a connection to the interface's driver brought it up again since `netd`
    /// started, after the first: each time `netd`'s connection to `/dev/net0` reached the
    /// point of moving frames while the interface already existed (NET7). That is a new
    /// driver after the old one's connection closed, and also `netd` opening `/dev/net0`
    /// again after the driver refused it, which may be the same driver. Always 0 for `lo`.
    pub driver_restarts: u32,
}

fn write_iface(w: &mut Writer<'_>, i: &Iface) -> Result<(), Status> {
    write_iface_name(w, &i.name)?;
    w.bytes(&i.mac)?;
    w.bool(i.up)?;
    w.bool(i.addr.is_some())?;
    if let Some((addr, prefix)) = &i.addr {
        check_prefix(*prefix)?;
        write_addr(w, addr)?;
        w.u8(*prefix)?;
    }
    write_opt_addr(w, &i.gateway)?;
    write_dns(w, &i.dns)?;
    w.bool(i.dhcp)?;
    w.u32(i.lease_s)?;
    w.u64(i.rx_frames)?;
    w.u64(i.tx_frames)?;
    w.u64(i.rx_dropped)?;
    w.u32(i.driver_restarts)
}

fn read_iface(r: &mut Reader<'_>) -> Result<Iface, Status> {
    let name = read_iface_name(r)?;
    let mut mac = [0; 6];
    mac.copy_from_slice(r.take(6)?);
    let up = r.bool()?;
    let addr = if r.bool()? {
        let addr = read_addr(r)?;
        let prefix = r.u8()?;
        check_prefix(prefix)?;
        Some((addr, prefix))
    } else {
        None
    };
    Ok(Iface {
        name,
        mac,
        up,
        addr,
        gateway: read_opt_addr(r)?,
        dns: read_dns(r)?,
        dhcp: r.bool()?,
        lease_s: r.u32()?,
        rx_frames: r.u64()?,
        tx_frames: r.u64()?,
        rx_dropped: r.u64()?,
        driver_restarts: r.u32()?,
    })
}

/// How the running settings stand against `/etc/net.conf`, as [`StatusReply`] shows it. On
/// the wire: one byte (0 `Same`, 1 `Differs`, 2 `Missing`, 3 `Refused`), and for `Refused` the
/// line as a little-endian `u16`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    /// The running settings are what the file holds.
    Same,
    /// The running settings differ from the file, or, with no file, from the defaults.
    Differs,
    /// There is no file, and the running settings are the defaults. (With no file and
    /// changed settings, [`FileState::Differs`].)
    Missing,
    /// `netd` refused the file at start and runs the defaults; `line` is the line it refused
    /// (0 when the file was unreadable).
    Refused { line: u16 },
}

fn write_file_state(w: &mut Writer<'_>, f: &FileState) -> Result<(), Status> {
    match f {
        FileState::Same => w.u8(0),
        FileState::Differs => w.u8(1),
        FileState::Missing => w.u8(2),
        FileState::Refused { line } => {
            w.u8(3)?;
            w.u16(*line)
        }
    }
}

fn read_file_state(r: &mut Reader<'_>) -> Result<FileState, Status> {
    Ok(match r.u8()? {
        0 => FileState::Same,
        1 => FileState::Differs,
        2 => FileState::Missing,
        3 => FileState::Refused { line: r.u16()? },
        _ => return Err(BAD_MESSAGE),
    })
}

/// The reply to [`GetStatus`]: at most [`MAX_IFACES`] interfaces, then the settings file's
/// state and whether `netd` answers pings (`answer_ping`, one byte, 0 or 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusReply {
    pub interfaces: Vec<Iface>,
    pub file: FileState,
    pub answer_ping: bool,
}

impl<'a> Body<'a> for StatusReply {
    const ORDINAL: u32 = STATUS;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.interfaces.len() > MAX_IFACES {
            return Err(BAD_MESSAGE);
        }
        // At most 4: fits.
        w.u8(self.interfaces.len() as u8)?;
        self.interfaces.iter().try_for_each(|i| write_iface(w, i))?;
        write_file_state(w, &self.file)?;
        w.bool(self.answer_ping)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let n = usize::from(r.u8()?);
        if n > MAX_IFACES {
            return Err(BAD_MESSAGE);
        }
        Ok(StatusReply {
            interfaces: (0..n).map(|_| read_iface(r)).collect::<Result<_, _>>()?,
            file: read_file_state(r)?,
            answer_ping: r.bool()?,
        })
    }
}

codec!(StatusReply);

/// Connects the socket to `addr:port`. For TCP it carries [`Connect::HANDLES_TCP`] handles,
/// both ends of one-way streams the client created: the write end of the client's receive
/// stream (`netd` writes what arrived into it), then the read end of its send stream (`netd`
/// reads what to send from it). The reply comes at once; [`Connected`] or [`Error`] follows
/// when the handshake ends. For UDP it carries none and narrows the socket to that one peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connect {
    pub addr: Ipv4,
    pub port: u16,
}

impl Connect {
    /// The handles a TCP connect carries: the receive stream's write end, the send stream's
    /// read end.
    pub const HANDLES_TCP: usize = 2;
}

impl<'a> Body<'a> for Connect {
    const ORDINAL: u32 = CONNECT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_endpoint(w, &(self.addr, self.port))
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (addr, port) = read_endpoint(r)?;
        Ok(Connect { addr, port })
    }
}

codec!(Connect);

/// Binds the socket to `addr:port` (port 0: an ephemeral one). Carries no handle, or one
/// ([`Bind::MAX_HANDLES`]): the client end of a listen grant (spec §5.4), needed for 0.0.0.0 or
/// an interface's address (127.0.0.0/8 needs none). The grant counts only if it is one `netd`
/// serves, for this protocol and port and for the socket's app; anything else counts as no
/// grant. The reply, `OK` or a refusal, hands the handle back ([`Bind::REPLY_HANDLES`]), so the
/// holder keeps its grant: a socket bound with it keeps what it allowed for its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bind {
    pub addr: Ipv4,
    pub port: u16,
}

impl Bind {
    /// The most handles it carries: a listen grant's client end.
    pub const MAX_HANDLES: usize = 1;
    /// The most handles its reply carries: the handle the `Bind` carried, handed back (on `OK`
    /// and on every refusal), exactly when it carried one.
    pub const REPLY_HANDLES: usize = 1;
}

impl<'a> Body<'a> for Bind {
    const ORDINAL: u32 = BIND;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_endpoint(w, &(self.addr, self.port))
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (addr, port) = read_endpoint(r)?;
        Ok(Bind { addr, port })
    }
}

codec!(Bind);

/// Makes a bound TCP listener listen, with up to `backlog` (1 to [`MAX_BACKLOG`]) connections
/// waiting to be accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listen {
    pub backlog: u16,
}

fn check_backlog(backlog: u16) -> Result<(), Status> {
    if !(1..=MAX_BACKLOG).contains(&backlog) {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}

impl<'a> Body<'a> for Listen {
    const ORDINAL: u32 = LISTEN;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_backlog(self.backlog)?;
        w.u16(self.backlog)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let backlog = r.u16()?;
        check_backlog(backlog)?;
        Ok(Listen { backlog })
    }
}

codec!(Listen);

empty_message!(
    /// Accepts the next connection on a listener. Carries [`Accept::HANDLES`] handles, the new
    /// socket's objects, created by the client: its control channel's server end, its receive
    /// stream's write end and its send stream's read end. Answered by [`Accepted`] once a
    /// connection is there.
    Accept = ACCEPT
);

impl Accept {
    /// The handles it carries: control server end, receive stream write end, send stream read
    /// end.
    pub const HANDLES: usize = 3;
}

/// An `Endpoint` reply body: an address and a port.
macro_rules! endpoint_message {
    ($(#[$doc:meta])* $ty:ident = $ordinal:expr) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $ty {
            pub addr: Ipv4,
            pub port: u16,
        }

        impl<'a> Body<'a> for $ty {
            const ORDINAL: u32 = $ordinal;

            fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
                write_endpoint(w, &(self.addr, self.port))
            }

            fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
                let (addr, port) = read_endpoint(r)?;
                Ok($ty { addr, port })
            }
        }

        codec!($ty);
    };
}

endpoint_message!(
    /// The reply to [`Accept`]: the new connection's peer.
    Accepted = ACCEPT
);

/// Sends one UDP datagram of at most [`MAX_DATAGRAM`] bytes to `addr:port`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendTo {
    pub addr: Ipv4,
    pub port: u16,
    pub bytes: Vec<u8>,
}

impl<'a> Body<'a> for SendTo {
    const ORDINAL: u32 = SEND_TO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_endpoint(w, &(self.addr, self.port))?;
        w.blob(&self.bytes, MAX_DATAGRAM)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (addr, port) = read_endpoint(r)?;
        Ok(SendTo {
            addr,
            port,
            bytes: r.blob(MAX_DATAGRAM)?.to_vec(),
        })
    }
}

codec!(SendTo);

/// Sends an ICMP echo request to `addr` with at most [`MAX_ECHO_PAYLOAD`] bytes of payload.
/// Replies with the same `id` come back as [`EchoReply`] events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Echo {
    pub addr: Ipv4,
    pub id: u16,
    pub seq: u16,
    pub payload: Vec<u8>,
}

impl<'a> Body<'a> for Echo {
    const ORDINAL: u32 = ECHO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_addr(w, &self.addr)?;
        w.u16(self.id)?;
        w.u16(self.seq)?;
        w.blob(&self.payload, MAX_ECHO_PAYLOAD)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Echo {
            addr: read_addr(r)?,
            id: r.u16()?,
            seq: r.u16()?,
            payload: r.blob(MAX_ECHO_PAYLOAD)?.to_vec(),
        })
    }
}

codec!(Echo);

empty_message!(
    /// Asks for the socket's own address and port. Answered by [`LocalAddrReply`].
    LocalAddr = LOCAL_ADDR
);

empty_message!(
    /// Asks for the connected peer's address and port. Answered by [`PeerAddrReply`].
    PeerAddr = PEER_ADDR
);

endpoint_message!(
    /// The reply to [`LocalAddr`]. (Each reply has its own type, as a decoder checks the
    /// ordinal; [`PeerAddrReply`] has the same fields.)
    LocalAddrReply = LOCAL_ADDR
);

endpoint_message!(
    /// The reply to [`PeerAddr`].
    PeerAddrReply = PEER_ADDR
);

/// Sets one of the socket's options. Any value decodes; `netd` refuses one out of range for
/// the option or past the app's buffer limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetOption {
    pub option: Opt,
    pub value: u32,
}

impl<'a> Body<'a> for SetOption {
    const ORDINAL: u32 = SET_OPTION;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(self.option as u8)?;
        w.u32(self.value)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SetOption {
            option: Opt::from_u8(r.u8()?)?,
            value: r.u32()?,
        })
    }
}

codec!(SetOption);

/// Shuts one or both directions of a TCP socket: `how` is [`SHUT_READ`], [`SHUT_WRITE`] or
/// [`SHUT_BOTH`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shutdown {
    pub how: u8,
}

fn check_how(how: u8) -> Result<(), Status> {
    if !(SHUT_READ..=SHUT_BOTH).contains(&how) {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}

impl<'a> Body<'a> for Shutdown {
    const ORDINAL: u32 = SHUTDOWN;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_how(self.how)?;
        w.u8(self.how)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let how = r.u8()?;
        check_how(how)?;
        Ok(Shutdown { how })
    }
}

codec!(Shutdown);

/// A UDP datagram of at most [`MAX_DATAGRAM`] bytes arrived from `addr:port` (an event).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub addr: Ipv4,
    pub port: u16,
    pub bytes: Vec<u8>,
}

impl<'a> Body<'a> for Received {
    const ORDINAL: u32 = RECEIVED;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_endpoint(w, &(self.addr, self.port))?;
        w.blob(&self.bytes, MAX_DATAGRAM)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let (addr, port) = read_endpoint(r)?;
        Ok(Received {
            addr,
            port,
            bytes: r.blob(MAX_DATAGRAM)?.to_vec(),
        })
    }
}

codec!(Received);

/// An ICMP echo reply from `addr` (an event): at most [`MAX_ECHO_PAYLOAD`] bytes of payload,
/// and the microseconds since the request with that `seq` was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EchoReply {
    pub addr: Ipv4,
    pub id: u16,
    pub seq: u16,
    pub payload: Vec<u8>,
    pub rtt_us: u32,
}

impl<'a> Body<'a> for EchoReply {
    const ORDINAL: u32 = ECHO_REPLY;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_addr(w, &self.addr)?;
        w.u16(self.id)?;
        w.u16(self.seq)?;
        w.blob(&self.payload, MAX_ECHO_PAYLOAD)?;
        w.u32(self.rtt_us)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(EchoReply {
            addr: read_addr(r)?,
            id: r.u16()?,
            seq: r.u16()?,
            payload: r.blob(MAX_ECHO_PAYLOAD)?.to_vec(),
            rtt_us: r.u32()?,
        })
    }
}

codec!(EchoReply);

/// The socket ended badly (an event): queued before `netd` closes its stream ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrKind,
}

impl<'a> Body<'a> for Error {
    const ORDINAL: u32 = ERROR;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(self.kind as u8)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Error {
            kind: ErrKind::from_u8(r.u8()?)?,
        })
    }
}

codec!(Error);

empty_message!(
    /// A TCP connect completed (an event).
    Connected = CONNECTED
);

/// What a [`Grant`] allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Listen on (or bind) `port` of `proto` on 0.0.0.0 or an interface's address.
    Listen { proto: Proto, port: u16 },
    /// Change the settings of the interface `iface` (1 to [`IFACE_NAME_MAX`] bytes).
    Configure { iface: String },
}

/// Asks for a new grant channel that allows `action` for `app` (spec §5.4), counted for that
/// app and gone when closed. Accepted on `/admin/net` only. Answered by a status header that
/// carries, on `OK`, the grant channel's client end ([`Grant::REPLY_HANDLES`]) and nothing
/// else. A listen grant's end is shown in [`Bind`] on a socket of `app` (the socket may then
/// bind the grant's protocol and port anywhere) and handed back; a configure grant takes
/// [`Configure`] for its interface. Both take [`GetStatus`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub action: Action,
    /// The app that will hold the grant: named by the `/admin/net` holder (`privd` or the
    /// supervisor), trusted only because only that node may ask.
    pub app: u64,
}

impl Grant {
    /// The handles an `OK` reply carries: the grant channel.
    pub const REPLY_HANDLES: usize = 1;
}

impl<'a> Body<'a> for Grant {
    const ORDINAL: u32 = GRANT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        match &self.action {
            Action::Listen { proto, port } => {
                w.u8(1)?;
                w.u8(*proto as u8)?;
                w.u16(*port)?;
            }
            Action::Configure { iface } => {
                w.u8(2)?;
                write_iface_name(w, iface)?;
            }
        }
        w.u64(self.app)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let action = match r.u8()? {
            1 => Action::Listen {
                proto: Proto::from_u8(r.u8()?)?,
                port: r.u16()?,
            },
            2 => Action::Configure {
                iface: read_iface_name(r)?,
            },
            _ => return Err(BAD_MESSAGE),
        };
        Ok(Grant {
            action,
            app: r.u64()?,
        })
    }
}

codec!(Grant);

/// A [`Configure`]'s new setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    /// Take the address, gateway and DNS servers from DHCP.
    Dhcp,
    /// A fixed address with a prefix of at most [`MAX_PREFIX`], and at most [`MAX_DNS`] DNS
    /// servers.
    Static {
        addr: Ipv4,
        prefix: u8,
        gateway: Option<Ipv4>,
        dns: Vec<Ipv4>,
    },
    /// Bring the interface up.
    Up,
    /// Take the interface down.
    Down,
}

/// Changes the settings of the interface `iface` (1 to [`IFACE_NAME_MAX`] bytes). Accepted on
/// `/admin/net` and on a configure grant for that interface. Answered by a bare status header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Configure {
    pub iface: String,
    pub setting: Setting,
}

impl<'a> Body<'a> for Configure {
    const ORDINAL: u32 = CONFIGURE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_iface_name(w, &self.iface)?;
        match &self.setting {
            Setting::Dhcp => w.u8(1),
            Setting::Static {
                addr,
                prefix,
                gateway,
                dns,
            } => {
                check_prefix(*prefix)?;
                w.u8(2)?;
                write_addr(w, addr)?;
                w.u8(*prefix)?;
                write_opt_addr(w, gateway)?;
                write_dns(w, dns)
            }
            Setting::Up => w.u8(3),
            Setting::Down => w.u8(4),
        }
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let iface = read_iface_name(r)?;
        let setting = match r.u8()? {
            1 => Setting::Dhcp,
            2 => {
                let addr = read_addr(r)?;
                let prefix = r.u8()?;
                check_prefix(prefix)?;
                Setting::Static {
                    addr,
                    prefix,
                    gateway: read_opt_addr(r)?,
                    dns: read_dns(r)?,
                }
            }
            3 => Setting::Up,
            4 => Setting::Down,
            _ => return Err(BAD_MESSAGE),
        };
        Ok(Configure { iface, setting })
    }
}

codec!(Configure);

empty_message!(
    /// Asks for the open sockets. Answered by [`SocketList`]: every app's on `/admin/net`, the
    /// asking app's own on a plain connection; refused on a grant (`netd`'s rule, not the
    /// codec's).
    Sockets = SOCKETS
);

/// One socket, as [`SocketList`] shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketRow {
    /// The app that opened it.
    pub app: u64,
    pub kind: Kind,
    /// Its own address and port.
    pub local: (Ipv4, u16),
    /// The connected peer, if any.
    pub peer: Option<(Ipv4, u16)>,
    /// `netd`'s state code (for TCP, smoltcp's state); any value decodes.
    pub state: u8,
}

/// The reply to [`Sockets`]: at most [`MAX_SOCKETS`] rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocketList {
    pub sockets: Vec<SocketRow>,
}

impl<'a> Body<'a> for SocketList {
    const ORDINAL: u32 = SOCKETS;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.sockets.len() > MAX_SOCKETS {
            return Err(BAD_MESSAGE);
        }
        // At most 512: fits.
        w.u16(self.sockets.len() as u16)?;
        for s in &self.sockets {
            w.u64(s.app)?;
            w.u8(s.kind as u8)?;
            write_endpoint(w, &s.local)?;
            w.bool(s.peer.is_some())?;
            if let Some(peer) = &s.peer {
                write_endpoint(w, peer)?;
            }
            w.u8(s.state)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let n = usize::from(r.u16()?);
        if n > MAX_SOCKETS {
            return Err(BAD_MESSAGE);
        }
        let mut sockets = Vec::new();
        // At most 512 steps, each consuming at least 17 bytes or failing.
        for _ in 0..n {
            sockets.push(SocketRow {
                app: r.u64()?,
                kind: Kind::from_u8(r.u8()?)?,
                local: read_endpoint(r)?,
                peer: if r.bool()? {
                    Some(read_endpoint(r)?)
                } else {
                    None
                },
                state: r.u8()?,
            });
        }
        Ok(SocketList { sockets })
    }
}

codec!(SocketList);

empty_message!(
    /// Writes the running settings to `/etc/net.conf`. Accepted on a configure grant and on
    /// `/admin/net`; a plain connection is `ACCESS_DENIED`. Answered by a bare status header;
    /// a refusal (always `UNAVAILABLE`) may carry the reason as [`Failed`].
    Save = SAVE
);

/// Asks the interface `iface` (1 to [`IFACE_NAME_MAX`] bytes) to renew its DHCP lease.
/// Accepted on a configure grant for that interface and on `/admin/net`; a plain connection is
/// `ACCESS_DENIED`. Answered by a bare status header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Renew {
    pub iface: String,
}

impl<'a> Body<'a> for Renew {
    const ORDINAL: u32 = RENEW;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        write_iface_name(w, &self.iface)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Renew {
            iface: read_iface_name(r)?,
        })
    }
}

codec!(Renew);

empty_message!(
    /// Asks for the asking app's own live listen grants. Answered by [`GrantList`]. Needs no
    /// authority beyond the plain connection: an app sees only its own.
    Grants = GRANTS
);

/// The reply to [`Grants`]: at most [`MAX_GRANTS`] listen grants, each a protocol and a port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantList {
    pub grants: Vec<(Proto, u16)>,
}

impl<'a> Body<'a> for GrantList {
    const ORDINAL: u32 = GRANTS;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.grants.len() > MAX_GRANTS {
            return Err(BAD_MESSAGE);
        }
        // At most 512: fits.
        w.u16(self.grants.len() as u16)?;
        for (proto, port) in &self.grants {
            w.u8(*proto as u8)?;
            w.u16(*port)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let n = usize::from(r.u16()?);
        if n > MAX_GRANTS {
            return Err(BAD_MESSAGE);
        }
        let mut grants = Vec::new();
        // At most 512 steps, each consuming 3 bytes or failing.
        for _ in 0..n {
            grants.push((Proto::from_u8(r.u8()?)?, r.u16()?));
        }
        Ok(GrantList { grants })
    }
}

codec!(GrantList);

/// Why a [`Save`] or a [`Configure`] was refused: at most [`FAILED_REASON_MAX`] bytes of text.
/// It is the body of the refusal's reply: one message, a reply header of the request's
/// ordinal ([`SAVE`] or [`CONFIGURE`]) with a status that is not `OK`, then a one-byte length
/// and the reason. A refusal that is the bare header stays the ordinary status error. (Not a
/// `Body`: its header carries the request's ordinal, so it has its own `encode` and `decode`.)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub reason: String,
}

impl Failed {
    /// Writes the refusal of the request `ordinal` ([`SAVE`] or [`CONFIGURE`]) with `status`
    /// (not `OK`), header `txid` 0, to the start of `buf`; returns its length.
    pub fn encode(&self, ordinal: u32, status: Status, buf: &mut [u8]) -> Result<usize, Status> {
        if status == crate::OK || !matches!(ordinal, SAVE | CONFIGURE) {
            return Err(BAD_MESSAGE);
        }
        let mut w = Writer::new(buf);
        w.header(&Header {
            status,
            ..Header::new(ordinal)
        })?;
        w.str8(&self.reason, FAILED_REASON_MAX)?;
        Ok(w.len())
    }

    /// The reason in a refusal message: its header must be of [`SAVE`] or [`CONFIGURE`], with
    /// a status that is not `OK` and no flags, and the reason must fill the rest of `buf`.
    pub fn decode(buf: &[u8]) -> Result<Failed, Status> {
        let mut r = Reader::new(buf);
        let header = r.header()?;
        if header.status == crate::OK
            || !matches!(header.ordinal, SAVE | CONFIGURE)
            || header.flags != 0
        {
            return Err(BAD_MESSAGE);
        }
        let reason = String::from(r.str8(FAILED_REASON_MAX)?);
        r.end()?;
        Ok(Failed { reason })
    }
}
