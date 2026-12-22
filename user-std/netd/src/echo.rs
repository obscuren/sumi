//! ICMP echo in `netd` (phase 11 spec §5.3; invariant NET8): the only ICMP a client can send,
//! and only replies to its own requests reach it.
//!
//! - **The identifier on the wire is `netd`'s.** Each echo socket gets an identifier no other
//!   open echo socket has (`crate::sockets` hands them out), and its smoltcp ICMP sockets are
//!   bound to it, so smoltcp gives a socket only packets with that identifier. The client's
//!   own `id` in `Echo` is its label: kept with the request and put back in the reply. So two
//!   programs that both pick id 1 never see each other's replies (plan conflict settled in
//!   Task 7: the protocol carries the client's id, `netd` chooses the wire's).
//! - **Only replies to a request still waiting** reach the client: an echo *request* with the
//!   socket's identifier (someone pinging with it, or the socket's own request coming back on
//!   `lo`), a reply to a sequence number never sent or already answered, or anything else, is
//!   dropped. At most [`PENDING_MAX`] requests wait per socket; the oldest is forgotten
//!   first.
//! - **Replies** go to the client as `EchoReply` events with the round trip in microseconds.
//!   One the control channel cannot take now is dropped and counted, as a lost ping is.
//!   Nothing about echo is ever an `Error` event: no echo condition ends the socket.
//!
//! smoltcp is built with `auto-icmp-echo-reply` (R3): `netd` answers an echo request addressed
//! to the machine, on `net0` and on `lo`, unless `answer_ping = no` in `/etc/net.conf`, and
//! never one sent to a broadcast address. A request that must go unanswered is dropped before
//! smoltcp sees it ([`drops_echo_request`]); an echo *reply* is never dropped, so the replies
//! to a client's own requests still reach its sockets.
//!
//! **A request whose next hop answers no ARP** waits in the socket until it is answered or the
//! socket closes, and so does everything sent after it, whatever its destination. At most
//! [`ECHO_PACKETS`] wait; past that an `Echo` is `BUSY`. (It also holds up the new neighbours
//! of other sockets: invariant NET6.)

use std::collections::VecDeque;

use smoltcp::iface::SocketHandle;
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::socket::icmp;
use smoltcp::wire::{Icmpv4Packet, Icmpv4Repr, Ipv4Address, Ipv4Cidr};

use crate::Ipv4;
use crate::iface::Which;

/// Echo requests a socket keeps waiting for their replies.
pub const PENDING_MAX: usize = 64;
/// Packets an ICMP buffer holds, each way.
pub const ECHO_PACKETS: usize = 8;
/// The bytes of one packet's room: the largest echo payload and its ICMP header.
const ECHO_PACKET: usize = sumi_proto::net::MAX_ECHO_PAYLOAD + 8;
/// What one smoltcp ICMP socket costs.
pub const ECHO_CHARGE: usize = 2 * ECHO_PACKETS * (ECHO_PACKET + 64);

/// The addresses a ping to which is never answered on an interface at `addr` (an address and
/// its prefix length, if it has one): 255.255.255.255 and its network's broadcast address,
/// which a /31 or a /32 has none of.
pub fn broadcasts(addr: Option<(Ipv4, u8)>) -> Vec<Ipv4> {
    let own = addr.and_then(|(a, prefix)| Ipv4Cidr::new(Ipv4Address::from(a), prefix).broadcast());
    let own = own.filter(|b| *b != Ipv4Address::BROADCAST);
    let all = [Some(Ipv4Address::BROADCAST), own];
    all.into_iter().flatten().map(|b| b.octets()).collect()
}

/// Whether `frame` is an IPv4 ICMP echo request that must go unanswered: `netd` answers pings
/// only through smoltcp's `auto-icmp-echo-reply`, a compile-time feature with no runtime switch
/// (R3, invariant NET8), so the requests it must not answer are dropped before smoltcp sees
/// them, on `net0`'s receive path and on `lo`'s queue.
///
/// True for an echo request (IPv4, ICMP type 8) when `answer` is false, whatever its
/// destination, and, whatever `answer` says, when its destination is one of `broadcasts`
/// ([`broadcasts`]): as Linux does by default (`icmp_echo_ignore_broadcasts`), since smoltcp
/// would otherwise answer a broadcast request. Anything else, a reply, another ICMP type or
/// protocol, another EtherType, or a frame too short to tell, is not dropped.
pub fn drops_echo_request(frame: &[u8], answer: bool, broadcasts: &[Ipv4]) -> bool {
    const ETHERTYPE_IPV4: [u8; 2] = [0x08, 0x00];
    const ICMP: u8 = 1;
    const ECHO_REQUEST: u8 = 8;
    const IP: usize = 14;
    if frame.len() < IP + 20 || frame[12..14] != ETHERTYPE_IPV4 || frame[IP] >> 4 != 4 {
        return false;
    }
    let header = usize::from(frame[IP] & 0x0f) * 4;
    if header < 20 || frame.len() <= IP + header || frame[IP + 9] != ICMP {
        return false;
    }
    if frame[IP + header] != ECHO_REQUEST {
        return false;
    }
    let dst: Ipv4 = [
        frame[IP + 16],
        frame[IP + 17],
        frame[IP + 18],
        frame[IP + 19],
    ];
    !answer || broadcasts.contains(&dst)
}

/// A fresh smoltcp ICMP socket bound to `ident`.
pub fn socket(ident: u16) -> icmp::Socket<'static> {
    let buffer = || {
        icmp::PacketBuffer::new(
            vec![icmp::PacketMetadata::EMPTY; ECHO_PACKETS],
            vec![0u8; ECHO_PACKETS * ECHO_PACKET],
        )
    };
    let mut s = icmp::Socket::new(buffer(), buffer());
    // A fresh socket and a nonzero identifier: binding cannot fail.
    let _ = s.bind(icmp::Endpoint::Ident(ident));
    s
}

/// A request waiting for its reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    seq: u16,
    /// The client's id, put back in the reply.
    id: u16,
    sent_at: u64,
}

/// An echo socket (module docs).
#[derive(Debug)]
pub struct EchoSock {
    /// The identifier on the wire.
    pub ident: u16,
    /// Its smoltcp sockets, made at the first request by each interface.
    pub smol: Vec<(Which, SocketHandle)>,
    pending: VecDeque<Pending>,
    pub ttl: Option<u8>,
    /// Replies dropped: the client could not take them.
    pub dropped: u64,
}

/// A reply matched to its request: the client's id, the sequence number, the payload and
/// the round trip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matched {
    pub from: Ipv4,
    pub id: u16,
    pub seq: u16,
    pub payload: Vec<u8>,
    pub rtt_us: u32,
}

impl EchoSock {
    pub fn new(ident: u16) -> EchoSock {
        EchoSock {
            ident,
            smol: Vec::new(),
            pending: VecDeque::new(),
            ttl: None,
            dropped: 0,
        }
    }

    /// Its smoltcp socket in `which`, if it has one.
    pub fn on(&self, which: Which) -> Option<SocketHandle> {
        self.smol.iter().find(|(w, _)| *w == which).map(|&(_, h)| h)
    }

    /// The bytes of an echo request with the wire identifier, `seq` and `payload`.
    pub fn request(&self, seq: u16, payload: &[u8]) -> Vec<u8> {
        let repr = Icmpv4Repr::EchoRequest {
            ident: self.ident,
            seq_no: seq,
            data: payload,
        };
        let mut bytes = vec![0u8; repr.buffer_len()];
        repr.emit(
            &mut Icmpv4Packet::new_unchecked(&mut bytes[..]),
            &ChecksumCapabilities::default(),
        );
        bytes
    }

    /// A request with the client's `id` and `seq` went out at `now`. A request with the same
    /// `seq` still waiting is replaced.
    pub fn sent(&mut self, id: u16, seq: u16, now: u64) {
        self.pending.retain(|p| p.seq != seq);
        self.pending.push_back(Pending {
            seq,
            id,
            sent_at: now,
        });
        if self.pending.len() > PENDING_MAX {
            self.pending.pop_front();
        }
    }

    /// An ICMP packet from `from` that smoltcp gave this socket: the reply it answers, if it
    /// is an echo reply with the wire identifier to a request still waiting (module docs).
    pub fn received(&mut self, from: Ipv4, packet: &[u8], now: u64) -> Option<Matched> {
        let p = Icmpv4Packet::new_checked(packet).ok()?;
        let Icmpv4Repr::EchoReply {
            ident,
            seq_no,
            data,
        } = Icmpv4Repr::parse(&p, &ChecksumCapabilities::default()).ok()?
        else {
            return None;
        };
        if ident != self.ident {
            return None;
        }
        let at = self.pending.iter().position(|q| q.seq == seq_no)?;
        let q = self.pending.remove(at)?;
        let mut payload = data.to_vec();
        payload.truncate(sumi_proto::net::MAX_ECHO_PAYLOAD);
        Some(Matched {
            from,
            id: q.id,
            seq: seq_no,
            payload,
            rtt_us: u32::try_from(now.saturating_sub(q.sent_at) / 1000).unwrap_or(u32::MAX),
        })
    }
}
