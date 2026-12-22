//! What smoltcp knows of next hops: nothing but its own addresses (invariant NET11).
//!
//! Left to itself smoltcp finds the Ethernet address of every next hop, with one ARP request a
//! second for the whole interface, so one machine that does not answer can hold up all the
//! others. `netd` finds them instead ([`crate::neigh`]), and shows smoltcp a network without
//! neighbours: each of an interface's addresses is a `/32`, and everything else is behind the
//! first of them ([`place`]). So the only next hops smoltcp knows are the interface's own
//! addresses. [`OneHop`] tells it where they are, in ARP replies `netd` makes itself. smoltcp
//! reads frames before it sends any, and those replies are the first it reads when they are due,
//! so its entries are always there: it never asks, and no socket waits for an address.
//!
//! What anyone is told of the interface comes from `netd`'s own settings, never from smoltcp's
//! `/32`.

use smoltcp::iface::Interface;
use smoltcp::wire::{IpCidr, Ipv4Address, Ipv4Cidr};

use crate::Ipv4;
use crate::frames::{Arp, EVERYONE, Mac};

/// The next hop's address on `net0`: made up, locally administered, never on the wire.
/// [`crate::device`] replaces it in every frame.
pub const HOP_MAC: Mac = [0x02, 0, 0, 0, 0, 0xfe];
/// How long smoltcp's entries, good for 60 s, stand before they are given again.
const RENEW_NS: u64 = 30_000_000_000;

/// The addresses of one interface, and when smoltcp was last told where they are.
#[derive(Debug, Default)]
pub struct OneHop {
    addrs: Vec<Ipv4>,
    /// How many of `addrs` smoltcp is still to be told about.
    left: usize,
    told: u64,
}

impl OneHop {
    /// The interface's addresses are `addrs` now ([`place`]), and smoltcp's entries are gone.
    pub fn set(&mut self, addrs: Vec<Ipv4>) {
        self.addrs = addrs;
        self.renew();
    }

    /// smoltcp has to be told again.
    pub fn renew(&mut self) {
        self.left = self.addrs.len();
    }

    /// The next ARP reply smoltcp must read before anything else at `now`, if one is due: an
    /// address of the interface is at `mac`.
    pub fn next(&mut self, mac: Mac, now: u64) -> Option<Vec<u8>> {
        if now >= self.told.saturating_add(RENEW_NS) {
            self.renew();
        }
        self.left = self.left.checked_sub(1)?;
        self.told = now;
        let addr = self.addrs[self.left];
        let reply = Arp {
            request: false,
            mac,
            from: addr,
            to: addr,
        };
        Some(reply.frame(EVERYONE))
    }
}

/// Puts `addrs` on `iface`, each alone on its network, with every other address behind the
/// first. smoltcp forgets its entries, so [`OneHop::set`] must follow.
pub fn place(iface: &mut Interface, addrs: &[Ipv4]) {
    iface.update_ip_addrs(|list| {
        list.clear();
        for &a in addrs {
            // smoltcp's default of two addresses per interface fits `lo`'s two.
            let pushed = list.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::from(a), 32)));
            debug_assert!(pushed.is_ok(), "no room for an address");
        }
    });
    let routes = iface.routes_mut();
    routes.remove_default_ipv4_route();
    if let Some(&first) = addrs.first() {
        // The default route replaces the one just removed: always fits.
        let _ = routes.add_default_ipv4_route(Ipv4Address::from(first));
    }
}
