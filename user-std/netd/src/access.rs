//! Who may bind where (phase 11 spec §5.4; invariants NET4 and NET5). `netd` decides by the
//! connection a request arrives on, never by uid: a socket's listen grant, if any, is the one
//! whose connection the socket was made on (`Socket` on a listen grant, [`crate::conns`]);
//! `Bind` itself carries no handle.
//!
//! In this order:
//! - An interface's address, or 0.0.0.0: only with a listen grant for exactly that protocol and
//!   port, and the socket then takes any sender. Refused `ACCESS_DENIED` otherwise, never
//!   quietly narrowed to loopback (ruling: the program learns at once why outsiders cannot
//!   reach it). One exception: a UDP socket on an ephemeral port (port 0) needs no grant and
//!   takes datagrams only from peers it has sent to ([`crate::peers`]), as a client does. A TCP
//!   bind is always a listener's, so port 0 there is still refused without a grant: an
//!   ephemeral listener is as reachable as a fixed one. A grant for port 0 is no grant.
//!   Interface addresses come first so that an interface holding an address in 127.0.0.0/8
//!   (which [`crate::conf`] refuses and the DHCP client must drop, but which must never open a
//!   way in) still needs a grant.
//! - Any other address in 127.0.0.0/8: free, any port, either protocol; the socket takes any
//!   sender, since only the machine's own programs reach loopback.
//! - Any other address is not the machine's: `INVALID`, grant or not.

use sumi_abi::Error;
use sumi_proto::net::Proto;
use sumi_proto::{Status, from_error};

use crate::Ipv4;

/// What a listen grant allows: listening, or binding a fixed UDP port, on `proto` and `port`
/// at every address of the machine. A grant for port 0 allows nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListenGrant {
    pub proto: Proto,
    pub port: u16,
}

/// Whom a bound socket takes datagrams (or connections) from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Senders {
    /// Anyone who can reach its address: a loopback socket, or one bound with a grant.
    Any,
    /// Only the peers it has sent to (a UDP socket on an ephemeral port, without a grant).
    PeersOnly,
}

/// Whether a socket of `proto` may bind `addr:port`, given the frame-device interfaces'
/// addresses now (`net0`'s and the like: never `lo`'s 127.0.0.1, which would then need a grant)
/// and the listen grant of the connection the socket was made on, if any, and whom it then
/// takes. See the module docs.
pub fn may_bind(
    addr: Ipv4,
    port: u16,
    proto: Proto,
    iface_addrs: &[Ipv4],
    grant: Option<&ListenGrant>,
) -> Result<Senders, Status> {
    if addr == [0, 0, 0, 0] || iface_addrs.contains(&addr) {
        return match grant {
            Some(g) if g.port != 0 && g.proto == proto && g.port == port => Ok(Senders::Any),
            _ if proto == Proto::Udp && port == 0 => Ok(Senders::PeersOnly),
            _ => Err(from_error(Error::AccessDenied)),
        };
    }
    if addr[0] == 127 {
        return Ok(Senders::Any);
    }
    Err(from_error(Error::Invalid))
}
