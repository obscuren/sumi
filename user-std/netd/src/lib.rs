//! `netd`, the network service (phase 11 networking spec §5.2–§5.4): the parts with no system
//! calls, tested on the host. The program (`main.rs`, `program.rs`) runs them on Sumi.
//!
//! - [`conf`]: `/etc/net.conf`, how each interface gets its address.
//! - [`limits`]: the per-app share of sockets and buffer memory (NET6).
//! - [`ports`]: ephemeral ports, 49152–65535 from a random start.
//! - [`peers`]: the addresses a UDP socket without a listen grant takes datagrams from (NET4).
//! - [`access`]: who may bind where (NET4, NET5): loopback is free, the outside needs a grant.
//! - [`ends`]: the stream ends a client hands over for a TCP socket, checked before they are
//!   kept (NET6).
//! - [`device`]: the frame protocol to `/dev/net0` and smoltcp's device over it (NET3,
//!   NET7: a fresh pool after every driver restart).
//! - [`iface`]: the interfaces `lo` and `net0`, DHCP, the static fallback, and the status.
//! - [`serve`]: what a plain `/svc/net` connection answers, and the rule that only a request
//!   is ever answered (so `netd` never answers its own replies read back).
//! - [`sockets`]: the sockets, each a control channel the client made (NET4–NET6, NET8), and
//!   the turn that polls the interfaces and pumps them; [`tcp`], [`udp`] and [`echo`] are
//!   each kind's part.
//! - [`sys`]: the seam every module that touches a handle goes through, so the host tests run
//!   them against [`sys::Fake`].

pub mod access;
pub mod conf;
pub mod device;
pub mod echo;
pub mod ends;
pub mod iface;
pub mod limits;
pub mod peers;
pub mod ports;
pub mod serve;
pub mod sockets;
pub mod sys;
pub mod tcp;
pub mod udp;

/// An IPv4 address, as the socket protocol carries it.
pub type Ipv4 = [u8; 4];

#[cfg(test)]
mod tests;
