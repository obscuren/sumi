//! `netd`, the network service (phase 11 networking spec §5.2–§5.4): the parts with no system
//! calls, tested on the host. The program (`main.rs`, `program.rs`) runs them on Sumi.
//!
//! - [`conf`]: `/etc/net.conf`, how each interface gets its address.
//! - [`limits`]: the per-app share of sockets and buffer memory (NET6).
//! - [`ports`]: ephemeral ports, 49152–65535, each drawn at random.
//! - [`peers`]: the addresses a UDP socket without a listen grant takes datagrams from (NET4).
//! - [`access`]: who may bind where (NET4, NET5): loopback is free, the outside needs a grant.
//! - [`conns`]: who may do what by the connection a request arrives on (NET5): a plain
//!   `/svc/net` connection, `/admin/net`, a listen grant or a configure grant; the grants
//!   counted per app.
//! - [`configure`]: what `Configure`, `Save` and `Renew` change: the running settings, kept
//!   beside what `/etc/net.conf` held at the start; only `Save` writes the file (R2).
//! - [`ends`]: the stream ends a client hands over for a TCP socket, checked before they are
//!   kept (NET6).
//! - [`device`]: the frame protocol to `/dev/net0` and smoltcp's device over it (NET3,
//!   NET7: a fresh pool after every driver restart).
//! - [`neigh`]: the next hops of `net0`: who is asked for, how long, and what waits (NET11);
//!   [`frames`] reads and writes the frames for it, and [`onehop`] keeps smoltcp out of it.
//! - [`iface`]: the interfaces `lo` and `net0`, DHCP, the static fallback, and the status.
//! - [`serve`]: the rule that only a request is ever answered (so `netd` never answers its own
//!   replies read back), and the status reply.
//! - [`sockets`]: the sockets, each a control channel the client made (NET4–NET6, NET8), and
//!   the turn that polls the interfaces and pumps them; [`tcp`], [`udp`] and [`echo`] are
//!   each kind's part.
//! - [`sys`]: the seam every module that touches a handle goes through, so the host tests run
//!   them against [`sys::Fake`].

// `OpenOptionsExt::mode` for `/etc/net.conf` (`conf::save`).
#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

pub mod access;
pub mod conf;
pub mod configure;
pub mod conns;
pub mod device;
pub mod echo;
pub mod ends;
pub mod frames;
pub mod iface;
pub mod limits;
pub mod neigh;
pub mod onehop;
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
