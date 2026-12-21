//! Who may bind where (phase 11 spec §5.4; invariants NET4 and NET5). `netd` decides by the
//! grant a `Bind` shows, never by uid: a `Bind` may carry one handle, and it is a listen grant
//! only if [`ListenGrants::shown`] recognises it (the kernel's `handle_info`: a channel end
//! whose peer is the server end of a listen grant `netd` serves, made for the socket's app).
//! Anything else counts as no grant. `netd` hands the handle back in the reply either way.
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
//!   (which [`crate::conf`] refuses and the DHCP client drops, but which must never open a way
//!   in) still needs a grant.
//! - Any other address in 127.0.0.0/8: free, any port, either protocol; the socket takes any
//!   sender, since only the machine's own programs reach loopback.
//! - Any other address is not the machine's: `INVALID`, grant or not.

use std::collections::BTreeMap;

use sumi_abi::{Error, HANDLE_KIND_CHANNEL, HandleInfo};
use sumi_proto::net::{MAX_GRANTS, Proto};
use sumi_proto::{Status, from_error};

use crate::Ipv4;

/// What a listen grant allows: listening, or binding a fixed UDP port, on `proto` and `port`
/// at every address of the machine. A grant for port 0 allows nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListenGrant {
    pub proto: Proto,
    pub port: u16,
}

/// The listen grants `netd` serves, by the id of its own (server) end of each grant channel
/// (`handle_info` at the moment the grant is served, invariant H9): the app the grant was made
/// for and what it allows. An entry goes when its grant channel closes; a socket bound with it
/// keeps what it allowed (NET4).
#[derive(Debug, Default)]
pub struct ListenGrants {
    by_end: BTreeMap<u64, (u64, ListenGrant)>,
}

impl ListenGrants {
    pub fn new() -> ListenGrants {
        ListenGrants::default()
    }

    /// A listen grant for `app` allowing `grant` is served on the end whose id is `end` (never
    /// 0: a channel end always has an id).
    pub fn served(&mut self, end: u64, app: u64, grant: ListenGrant) {
        self.by_end.insert(end, (app, grant));
    }

    /// The grant served on the end `end` closed.
    pub fn gone(&mut self, end: u64) {
        self.by_end.remove(&end);
    }

    /// How many listen grants are served.
    pub fn len(&self) -> usize {
        self.by_end.len()
    }

    /// Whether none is.
    pub fn is_empty(&self) -> bool {
        self.by_end.is_empty()
    }

    /// What `app`'s live listen grants allow (`Grants`, plan decision 13): each protocol and
    /// port once, in order, at most [`MAX_GRANTS`] (past that the rest are left out). Another
    /// app's are never listed.
    pub fn of_app(&self, app: u64) -> Vec<(Proto, u16)> {
        let distinct: BTreeMap<(u8, u16), (Proto, u16)> = self
            .by_end
            .values()
            .filter(|(owner, _)| *owner == app)
            .map(|(_, g)| ((g.proto as u8, g.port), (g.proto, g.port)))
            .collect();
        distinct.into_values().take(MAX_GRANTS).collect()
    }

    /// The listen grant a handle shown in a `Bind` on a socket of `app` is, from what
    /// `handle_info` said of it (`info`): only a channel end whose `peer` is the id of a grant
    /// end served here, made for `app`. Anything else (another kind, a channel that is no grant
    /// of `netd`'s, a grant of another app, a handle `handle_info` refused) is `None`, no
    /// grant: a grant is "good only for the named app" (spec §5.4), so one handed on to another
    /// app opens nothing for it.
    pub fn shown(&self, info: Result<HandleInfo, Error>, app: u64) -> Option<ListenGrant> {
        let info = info.ok()?;
        if info.kind != HANDLE_KIND_CHANNEL || info.peer == 0 {
            return None;
        }
        match self.by_end.get(&info.peer) {
            Some(&(owner, grant)) if owner == app => Some(grant),
            _ => None,
        }
    }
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
/// and the listen grant the `Bind` showed, if any ([`ListenGrants::shown`]), and whom it then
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
