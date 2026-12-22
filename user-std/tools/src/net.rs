//! What `net` and `ifconfig` share (phase 11 spec §5.6), a file for each part:
//!
//! - `parse`: reading what the person typed, into a [`Change`] or an [`Ifconfig`].
//! - `show`: `netd`'s answers as text (`show_…`).
//! - `change`: making a change ([`make_change`]; [`run_ifconfig`] for `ifconfig`) over
//!   [`NetOps`], and how both tools end ([`finish`]).
//! - `client`: [`Client`], the [`NetOps`] that talks to `privd` and `netd`, on Sumi only.
//! - `refusal`: the client's words for a request that was refused or not answered.
//!
//! A change lasts until reboot; `net save` keeps it (ruling R2). `privd` gives the grant
//! (`net.configure IFACE`, after the policy and the admin box); nothing here looks at who runs
//! the tool.

mod change;
#[cfg(target_os = "sumi")]
mod client;
#[cfg(test)]
mod fixtures;
mod parse;
#[cfg(any(test, target_os = "sumi"))]
mod refusal;
mod show;

pub use change::{Awaited, NetOps, finish, make_change, run_ifconfig};
#[cfg(target_os = "sumi")]
pub use client::Client;
pub use parse::{
    Change, Ifconfig, parse_addr, parse_change, parse_cidr, parse_ifconfig, parse_netmask,
};
#[cfg(any(test, target_os = "sumi"))]
pub(crate) use refusal::PRIVD_UNAVAILABLE;
pub use show::{
    show_dns, show_every_socket, show_grants, show_ifconfig, show_interfaces, show_route,
    show_sockets, show_summary,
};

/// The loopback interface: always up, its settings fixed.
const LO: &str = "lo";
