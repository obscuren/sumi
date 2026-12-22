//! UDP in `netd` (phase 11 spec §5.3; invariant NET4): a socket's smoltcp sockets, one per
//! interface it is bound on, and whom it takes datagrams from.
//!
//! - **Who reaches it** is decided once, at the bind, by [`crate::access::may_bind`]'s
//!   [`Senders`], never by whether a grant came: [`Senders::Any`] (a loopback address, or a
//!   fixed port with a listen grant for exactly that port) takes any sender;
//!   [`Senders::PeersOnly`] (an ephemeral port on 0.0.0.0 or an interface address, as a client
//!   binds) takes datagrams only from the peers it has sent to ([`PeerSet`]). `Connect`
//!   narrows either to its one peer.
//! - **A socket never bound** binds 0.0.0.0 on an ephemeral port at its first `SendTo` or
//!   `Connect`, as the BSD socket calls do: [`Senders::PeersOnly`].
//! - **Datagrams in** go to the client as `Received` events. One that the client's control
//!   channel cannot take now is dropped and counted (UDP is lossy); a datagram never waits
//!   in `netd` for the client.
//! - **Datagrams out** are refused `BUSY` while smoltcp's send buffer is full, and `INVALID`
//!   past what the route carries in one packet (no IP fragmentation: [`max_payload`]). One
//!   whose next hop answers no ARP waits there until it is answered or the socket closes, and
//!   so does everything sent after it, whatever its destination. (It also holds up the new
//!   neighbours of other sockets: invariant NET6.)
//!
//! Buffers: [`UDP_BUFFER`] bytes each way per smoltcp socket, charged at the bind for every
//! interface the socket serves.

use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;

use crate::Ipv4;
use crate::access::Senders;
use crate::iface::Which;
use crate::peers::PeerSet;

/// A UDP socket's buffer, each way, in payload bytes.
pub const UDP_BUFFER: usize = 16 << 10;
/// The datagrams a UDP buffer holds at most.
pub const UDP_PACKETS: usize = 32;
/// What one smoltcp UDP socket costs: both buffers and their packet records.
pub const UDP_CHARGE: usize = 2 * (UDP_BUFFER + UDP_PACKETS * 64);
/// `net0`'s MTU less the IP and UDP headers.
const NET0_PAYLOAD: usize = 1500 - 28;

/// The largest datagram a socket sends by `which`: one packet, and no more than its buffer.
pub fn max_payload(which: Which) -> usize {
    match which {
        Which::Lo => UDP_BUFFER,
        Which::Net0 => NET0_PAYLOAD,
    }
}

/// A fresh smoltcp UDP socket.
pub fn socket() -> udp::Socket<'static> {
    let buffer = || {
        udp::PacketBuffer::new(
            vec![udp::PacketMetadata::EMPTY; UDP_PACKETS],
            vec![0u8; UDP_BUFFER],
        )
    };
    udp::Socket::new(buffer(), buffer())
}

/// A bound UDP socket (module docs).
#[derive(Debug)]
pub struct Udp {
    pub addr: Ipv4,
    pub port: u16,
    pub senders: Senders,
    /// Its smoltcp sockets, one per interface it serves that exists.
    pub smol: Vec<(Which, SocketHandle)>,
    pub peers: PeerSet,
    /// The one peer of a connected socket.
    pub connected: Option<(Ipv4, u16)>,
    pub ttl: Option<u8>,
    /// Datagrams dropped: from senders it does not take, or that the client could not take.
    pub dropped: u64,
}

impl Udp {
    /// The interfaces a socket bound to `addr` serves: `lo` for 127.0.0.0/8, both for
    /// 0.0.0.0 and for `net0`'s address (R7: [`crate::tcp::Listener::serves`]).
    pub fn serves(addr: Ipv4) -> &'static [Which] {
        crate::tcp::Listener::serves(addr)
    }

    /// Whether a datagram from `from` is taken (module docs).
    pub fn admits(&self, from: (Ipv4, u16)) -> bool {
        match self.connected {
            Some(peer) => peer == from,
            None => self.senders == Senders::Any || self.peers.admits(from.0, from.1),
        }
    }

    /// Its smoltcp socket in `which`, if it has one.
    pub fn on(&self, which: Which) -> Option<SocketHandle> {
        self.smol.iter().find(|(w, _)| *w == which).map(|&(_, h)| h)
    }
}
